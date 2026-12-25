use std::time::Instant;

use clap::{Args, Subcommand};
use serde_json::Value;

use tuiai_core::config::{Config, McpServerConfig, McpTransport};
use tuiai_core::mcp_client::{import_mcp_servers_json, McpCatalog, McpClient, McpManager};

#[derive(Subcommand)]
pub enum McpCmd {
    /// Run TuiAi's inbound MCP stdio server (same as bare `tuiai mcp`)
    Serve {},
    /// List configured external MCP servers
    List {},
    /// Show masked JSON configuration for an MCP server
    Show { name: String },
    /// Add or update an external MCP server (stdio, streamable_http, or sse)
    Add(Box<McpAddArgs>),
    /// Remove an external MCP server
    Remove { name: String },
    /// Enable an external MCP server
    Enable { name: String },
    /// Disable an external MCP server
    Disable { name: String },
    /// Connect, initialize, and verify one or all enabled MCP servers
    Test { name: Option<String> },
    /// List discovered tools from one or all enabled MCP servers
    Tools { name: Option<String> },
    /// Search cached MCP tools using the smart auto-router
    Search {
        query: Vec<String>,
        #[arg(long)]
        server: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    /// Invoke a tool directly on an MCP server
    Call {
        server: String,
        tool: String,
        #[arg(default_value = "{}", help = "JSON object arguments")]
        args: String,
    },
    /// Import servers from standard {"mcpServers": {...}} JSON config
    Import { file: String },
}

#[derive(Args)]
pub struct McpAddArgs {
    name: String,
    #[arg(
        long,
        help = "stdio | streamable_http | sse (auto-inferred if omitted)"
    )]
    transport: Option<String>,
    #[arg(long, help = "Executable for stdio transport")]
    command: Option<String>,
    #[arg(long, value_delimiter = ',', help = "Comma-separated args for stdio")]
    args: Vec<String>,
    #[arg(long = "env", help = "Environment variable KEY=VALUE (repeatable)")]
    envs: Vec<String>,
    #[arg(long, help = "Endpoint URL for streamable_http or sse")]
    url: Option<String>,
    #[arg(long = "header", help = "HTTP header 'Key: Value' (repeatable)")]
    headers: Vec<String>,
    #[arg(
        long,
        help = "Shortcut to set 'Authorization: Bearer ${ENV_VAR}' header"
    )]
    bearer_env: Option<String>,
    #[arg(long, help = "Auto-approve all tool calls from this server")]
    trusted: bool,
    #[arg(
        long = "trust-tool",
        help = "Auto-approve matching tool name/glob (repeatable, e.g. list_*)"
    )]
    trust_tools: Vec<String>,
    #[arg(
        long = "allow-tool",
        help = "Only expose matching tool name/glob (repeatable)"
    )]
    allow_tools: Vec<String>,
    #[arg(long = "deny-tool", help = "Hide matching tool name/glob (repeatable)")]
    deny_tools: Vec<String>,
    #[arg(long, default_value_t = 30, help = "Request timeout in seconds")]
    timeout: u64,
    #[arg(long, help = "Add server in disabled state")]
    disabled: bool,
    #[arg(
        last = true,
        help = "Trailing command and args for stdio: -- <cmd> <arg1> <arg2>"
    )]
    cmd_tail: Vec<String>,
}

pub async fn run(cmd: McpCmd) -> i32 {
    match cmd {
        McpCmd::Serve {} => tuiai_server::mcp::run_stdio().await,
        McpCmd::List {} => {
            list();
            0
        }
        McpCmd::Show { name } => {
            show(&name);
            0
        }
        McpCmd::Add(opts) => add(*opts),
        McpCmd::Remove { name } => remove(&name),
        McpCmd::Enable { name } => set_enabled(&name, true),
        McpCmd::Disable { name } => set_enabled(&name, false),
        McpCmd::Test { name } => test(name.as_deref()).await,
        McpCmd::Tools { name } => tools(name.as_deref()).await,
        McpCmd::Search {
            query,
            server,
            limit,
        } => search(&query.join(" "), server.as_deref(), limit).await,
        McpCmd::Call { server, tool, args } => call(&server, &tool, &args).await,
        McpCmd::Import { file } => import_file(&file),
    }
}

pub fn mask_secret_value(raw: &str) -> String {
    if raw.trim().is_empty() {
        return String::new();
    }
    if raw.contains("${") && !raw.contains(' ') {
        return raw.to_string();
    }
    if let Some(rest) = raw
        .strip_prefix("Bearer ")
        .or_else(|| raw.strip_prefix("bearer "))
    {
        let trimmed = rest.trim();
        if trimmed.starts_with("${") && trimmed.ends_with('}') {
            return raw.to_string();
        }
        return format!("Bearer {}", tuiai_core::util::mask_key(trimmed));
    }
    tuiai_core::util::mask_key(raw)
}

fn list() {
    let cfg = Config::load();
    if cfg.mcp_servers.is_empty() {
        println!("no MCP servers configured");
        println!("hint: tuiai mcp add <name> --url https://...  or  tuiai mcp add <name> -- <cmd> <args...>");
        return;
    }
    println!(
        "{:<2} {:<16} {:<16} {:<7} {:<8} TARGET",
        "", "NAME", "TRANSPORT", "STATE", "TRUST"
    );
    for (name, scfg) in &cfg.mcp_servers {
        let mark = if scfg.enabled { "*" } else { " " };
        let state = if scfg.enabled { "on" } else { "off" };
        let trust = if scfg.trusted {
            "all"
        } else if !scfg.trust_tools.is_empty() {
            "partial"
        } else {
            "prompt"
        };
        println!(
            "{:<2} {:<16} {:<16} {:<7} {:<8} {}",
            mark,
            name,
            scfg.effective_transport().as_str(),
            state,
            trust,
            scfg.target_display()
        );
    }
}

fn show(name: &str) {
    let cfg = Config::load();
    let Some(scfg) = cfg.mcp_servers.get(name) else {
        eprintln!("unknown MCP server '{name}'");
        std::process::exit(1);
    };
    let mut masked = scfg.clone();
    for v in masked.headers.values_mut() {
        *v = mask_secret_value(v);
    }
    for v in masked.env.values_mut() {
        *v = mask_secret_value(v);
    }
    println!("{}", serde_json::to_string_pretty(&masked).unwrap());
}

fn add(opts: McpAddArgs) -> i32 {
    let McpAddArgs {
        name,
        transport,
        command,
        args,
        envs,
        url,
        headers,
        bearer_env,
        trusted,
        trust_tools,
        allow_tools,
        deny_tools,
        timeout,
        disabled,
        cmd_tail,
    } = opts;
    let mut scfg = McpServerConfig {
        enabled: !disabled,
        trusted,
        trust_tools,
        allow_tools,
        deny_tools,
        timeout_secs: timeout.max(5),
        ..Default::default()
    };

    if let Some(t) = transport {
        match McpTransport::parse(&t) {
            Some(parsed) => scfg.transport = Some(parsed),
            None => {
                eprintln!("unknown transport '{t}' (use stdio, streamable_http, or sse)");
                return 1;
            }
        }
    }

    if !cmd_tail.is_empty() {
        scfg.command = cmd_tail[0].clone();
        scfg.args = cmd_tail[1..].to_vec();
    }
    if let Some(cmd) = command {
        scfg.command = cmd;
    }
    if !args.is_empty() {
        scfg.args = args;
    }
    if let Some(u) = url {
        scfg.url = u;
    }

    for entry in envs {
        let Some((k, v)) = entry.split_once('=') else {
            eprintln!("invalid --env '{entry}' (expected KEY=VALUE)");
            return 1;
        };
        scfg.env.insert(k.trim().to_string(), v.to_string());
    }
    for entry in headers {
        let Some((k, v)) = entry.split_once(':') else {
            eprintln!("invalid --header '{entry}' (expected 'Key: Value')");
            return 1;
        };
        scfg.headers
            .insert(k.trim().to_string(), v.trim().to_string());
    }
    if let Some(var) = bearer_env {
        let var = var.trim();
        if var.is_empty() {
            eprintln!("--bearer-env cannot be empty");
            return 1;
        }
        scfg.headers
            .insert("Authorization".into(), format!("Bearer ${{{var}}}"));
    }

    if let Err(e) = scfg.validate(&name) {
        eprintln!("{e}");
        return 1;
    }

    let mut cfg = Config::load();
    let eff = scfg.effective_transport().as_str();
    let target = scfg.target_display();
    cfg.mcp_servers.insert(name.clone(), scfg);
    if let Err(e) = cfg.save() {
        eprintln!("could not save config: {e}");
        return 1;
    }
    println!("saved MCP server '{name}' ({eff}) → {target}");
    0
}

fn remove(name: &str) -> i32 {
    let mut cfg = Config::load();
    if cfg.mcp_servers.remove(name).is_none() {
        eprintln!("unknown MCP server '{name}'");
        return 1;
    }
    if let Err(e) = cfg.save() {
        eprintln!("could not save config: {e}");
        return 1;
    }
    McpCatalog::remove_server(name);
    println!("removed MCP server '{name}'");
    0
}

fn set_enabled(name: &str, enabled: bool) -> i32 {
    let mut cfg = Config::load();
    let Some(scfg) = cfg.mcp_servers.get_mut(name) else {
        eprintln!("unknown MCP server '{name}'");
        return 1;
    };
    scfg.enabled = enabled;
    if let Err(e) = cfg.save() {
        eprintln!("could not save config: {e}");
        return 1;
    }
    println!(
        "MCP server '{name}' {}",
        if enabled { "enabled" } else { "disabled" }
    );
    0
}

async fn test(name: Option<&str>) -> i32 {
    let cfg = Config::load();
    let targets: Vec<(String, McpServerConfig)> = match name {
        Some(n) => match cfg.mcp_servers.get(n) {
            Some(sc) => vec![(n.to_string(), sc.clone())],
            None => {
                eprintln!("unknown MCP server '{n}'");
                return 1;
            }
        },
        None => cfg
            .mcp_servers
            .iter()
            .filter(|(_, sc)| sc.enabled)
            .map(|(n, sc)| (n.clone(), sc.clone()))
            .collect(),
    };
    if targets.is_empty() {
        println!("no enabled MCP servers configured");
        return 0;
    }
    let mut any_fail = false;
    for (srv, scfg) in targets {
        let t0 = Instant::now();
        match McpClient::connect(&srv, &scfg, cfg.verify_tls).await {
            Ok(client) => {
                McpCatalog::update_server(&srv, &client.tools);
                let ping_ok = client.ping().await.is_ok();
                let ms = t0.elapsed().as_millis();
                let info = client
                    .server_info
                    .clone()
                    .unwrap_or_else(|| "unknown".into());
                let sample: Vec<&str> = client
                    .tools
                    .iter()
                    .take(5)
                    .map(|t| t.original_name.as_str())
                    .collect();
                println!(
                    "ok: {srv} ({}, {info}, ping={}, {} tools, {ms}ms){}",
                    client.transport.as_str(),
                    if ping_ok { "ok" } else { "unsupported" },
                    client.tools.len(),
                    if sample.is_empty() {
                        String::new()
                    } else {
                        format!(" [{}]", sample.join(", "))
                    }
                );
                client.close().await;
            }
            Err(e) => {
                any_fail = true;
                eprintln!(
                    "fail: {srv} ({}) — {e}",
                    scfg.effective_transport().as_str()
                );
            }
        }
    }
    if any_fail {
        1
    } else {
        0
    }
}

async fn tools(name: Option<&str>) -> i32 {
    let cfg = Config::load();
    let targets: Vec<(String, McpServerConfig)> = match name {
        Some(n) => match cfg.mcp_servers.get(n) {
            Some(sc) => vec![(n.to_string(), sc.clone())],
            None => {
                eprintln!("unknown MCP server '{n}'");
                return 1;
            }
        },
        None => cfg
            .mcp_servers
            .iter()
            .filter(|(_, sc)| sc.enabled)
            .map(|(n, sc)| (n.clone(), sc.clone()))
            .collect(),
    };
    if targets.is_empty() {
        println!("no enabled MCP servers configured");
        return 0;
    }
    let mut any_fail = false;
    for (srv, scfg) in targets {
        match McpClient::connect(&srv, &scfg, cfg.verify_tls).await {
            Ok(client) => {
                McpCatalog::update_server(&srv, &client.tools);
                println!("== {srv} ({} tools) ==", client.tools.len());
                for t in &client.tools {
                    let first_line = t
                        .description
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(80)
                        .collect::<String>();
                    println!("  {} ({}) — {first_line}", t.exposed_name, t.original_name);
                }
                client.close().await;
            }
            Err(e) => {
                any_fail = true;
                eprintln!("fail: {srv} — {e}");
            }
        }
    }
    if any_fail {
        1
    } else {
        0
    }
}

async fn search(query: &str, server: Option<&str>, limit: usize) -> i32 {
    let cfg = Config::load();
    let mut mgr = McpManager::new(&cfg);
    let warnings = mgr.ensure_catalog().await;
    for w in warnings {
        eprintln!("warning: {w}");
    }
    let hits = mgr.search_catalog(query, server, limit, 0.2);
    if hits.is_empty() {
        println!("no matching MCP tools for '{query}'");
        return 0;
    }
    for h in hits {
        let first_line: String = h
            .description
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(80)
            .collect();
        println!(
            "{:>5.2}  {:<13} {} — {first_line}",
            h.score, h.server, h.tool
        );
    }
    0
}

async fn call(server: &str, tool: &str, args_raw: &str) -> i32 {
    let cfg = Config::load();
    let Some(scfg) = cfg.mcp_servers.get(server) else {
        eprintln!("unknown MCP server '{server}'");
        return 1;
    };
    let args: Value = match serde_json::from_str(args_raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("invalid JSON args: {e}");
            return 1;
        }
    };
    match McpClient::connect(server, scfg, cfg.verify_tls).await {
        Ok(client) => {
            let res = client.call_tool(tool, &args, cfg.max_tool_result).await;
            client.close().await;
            match res {
                Ok((ok, text)) => {
                    if ok {
                        println!("{text}");
                        0
                    } else {
                        eprintln!("{text}");
                        1
                    }
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    1
                }
            }
        }
        Err(e) => {
            eprintln!("connect error: {e}");
            1
        }
    }
}

fn import_file(file: &str) -> i32 {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("failed to read '{file}': {e}");
            return 1;
        }
    };
    let (servers, warnings) = match import_mcp_servers_json(&text) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    for w in warnings {
        eprintln!("warning: {w}");
    }
    if servers.is_empty() {
        eprintln!("no valid MCP servers found in '{file}'");
        return 1;
    }
    let mut cfg = Config::load();
    let count = servers.len();
    for (name, scfg) in servers {
        println!(
            "imported '{name}' ({}) → {}",
            scfg.effective_transport().as_str(),
            scfg.target_display()
        );
        cfg.mcp_servers.insert(name, scfg);
    }
    if let Err(e) = cfg.save() {
        eprintln!("could not save config: {e}");
        return 1;
    }
    println!(
        "saved {count} MCP server(s) to {}",
        Config::config_file().display()
    );
    0
}
