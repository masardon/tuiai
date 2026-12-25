mod backend_cmd;
mod import_cmd;
mod mcp_cmd;
mod run_cmd;
mod session_cmd;
mod skills_cmd;
mod update_cmd;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "tuiai",
    version,
    about = "TuiAi — AI pair-programmer for your terminal"
)]
struct Cli {
    #[arg(long, global = true, help = "Ignore .tuiai.toml project overrides")]
    no_project_config: bool,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Run {
        prompt: Vec<String>,
        #[arg(short, long, help = "JSON-lines output of agent events")]
        json: bool,
        #[arg(short = 'm', long)]
        model: Option<String>,
        #[arg(
            long,
            help = "Enable Build mode (true) or disable all tools & MCP (false)"
        )]
        tools: Option<bool>,
        #[arg(
            long,
            conflicts_with = "no_mcp",
            help = "Attach external MCP servers for this run"
        )]
        mcp: bool,
        #[arg(long, help = "Skip external MCP servers for this run")]
        no_mcp: bool,
        #[arg(short = 'y', long, help = "Auto-approve tool batches for this run")]
        yes: bool,
        #[arg(short = 'S', long, help = "Named session (create or resume)")]
        session: Option<String>,
        #[arg(short, long, help = "Comma-separated skills to activate")]
        skill: Option<String>,
    },
    Serve {
        #[arg(long, default_value_t = 8787)]
        port: u16,
        #[arg(long)]
        token: Option<String>,
    },
    Mcp {
        #[command(subcommand)]
        cmd: Option<mcp_cmd::McpCmd>,
    },
    Ollama {
        #[command(subcommand)]
        cmd: OllamaCmd,
    },
    Magnitude {
        #[command(subcommand)]
        cmd: MagnitudeCmd,
    },
    Graphify {
        path: String,
        #[arg(default_value = "all")]
        mode: String,
    },
    Mermaid {
        file: String,
        #[arg(long)]
        out: Option<String>,
    },
    Import {
        #[arg(
            long,
            help = "Path to termux-ai config dir (default: ~/.config/termux-ai)"
        )]
        from: Option<String>,
    },
    Update {},
    Skills {
        #[command(subcommand)]
        cmd: Option<SkillsCmd>,
    },
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
    },
    Backend {
        #[command(subcommand)]
        cmd: Option<backend_cmd::BackendCmd>,
    },
    Sessions {
        #[command(subcommand)]
        cmd: Option<session_cmd::SessionsCmd>,
    },
    Backup {},
    Usage {},
}

#[derive(Subcommand)]
enum SkillsCmd {
    List {},
    Seed {
        #[arg(long)]
        force: bool,
    },
    Show {
        name: String,
    },
}

#[derive(Subcommand)]
enum OllamaCmd {
    Start {},
    Stop {},
    Status {},
    Pull { model: String },
}

#[derive(Subcommand)]
enum MagnitudeCmd {
    Start {},
    Stop {},
    Status {},
    List {},
    Recommend {
        #[arg(long, default_value_t = 5)]
        limit: u32,
    },
    Pull {
        model: String,
    },
    Load {
        model: String,
    },
    Unload {
        model: Option<String>,
    },
    Rm {
        model: String,
    },
    Hardware {},
}

#[derive(Subcommand)]
enum ConfigCmd {
    Get { key: String },
    Set { key: String, value: String },
    List {},
}

fn install_crash_log() {
    let path = std::env::var("TUIAI_CRASH_LOG")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| tuiai_core::config::config_dir().join("crash.log"));
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        use std::io::Write;
        tuiai_core::config::Config::ensure_dir();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let location = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_else(|| "unknown".into());
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| info.payload().downcast_ref::<String>().map(|s| s.as_str()))
            .unwrap_or("non-string panic payload");
        let backtrace = std::backtrace::Backtrace::capture();
        let entry = format!(
            "[{}] tuiai {} panic at {location}: {message}\n{backtrace}\n",
            tuiai_core::util::now_ts(),
            env!("CARGO_PKG_VERSION"),
        );
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        if let Ok(mut file) = opts.open(&path) {
            let _ = file.write_all(entry.as_bytes());
        }
        previous(info);
    }));
}

fn main() {
    install_crash_log();
    let cli = Cli::parse();
    if cli.no_project_config {
        std::env::set_var("TUIAI_NO_PROJECT_CONFIG", "1");
    }
    let workers = std::env::var("TUIAI_WORKER_THREADS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|n| *n > 0)
        .unwrap_or_else(|| {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
                .min(4)
        });
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(workers)
        .enable_all()
        .build()
        .expect("tokio runtime");
    rt.block_on(async_main(cli));
}

async fn async_main(cli: Cli) {
    match cli.command {
        None => {
            let cfg = tuiai_core::config::Config::load();
            if let Err(e) = tuiai_tui::run(cfg).await {
                eprintln!("tui error: {e}");
                std::process::exit(1);
            }
        }
        Some(Command::Run {
            prompt,
            json,
            model,
            tools,
            mcp,
            no_mcp,
            yes,
            session,
            skill,
        }) => {
            let mcp_opt = if mcp {
                Some(true)
            } else if no_mcp {
                Some(false)
            } else {
                None
            };
            let code = run_cmd::run(run_cmd::RunArgs {
                prompt_args: prompt,
                json,
                model,
                tools,
                mcp: mcp_opt,
                yes,
                session,
                skill,
            })
            .await;
            std::process::exit(code);
        }
        Some(Command::Serve { port, token }) => {
            let cfg = tuiai_core::config::Config::load();
            if let Err(e) = tuiai_server::http::serve(cfg, port, token).await {
                eprintln!("serve error: {e}");
                std::process::exit(1);
            }
        }
        Some(Command::Mcp { cmd }) => {
            let code = match cmd {
                None => tuiai_server::mcp::run_stdio().await,
                Some(sub) => mcp_cmd::run(sub).await,
            };
            std::process::exit(code);
        }
        Some(Command::Ollama { cmd }) => {
            let cfg = tuiai_core::config::Config::load();
            let (_, prof) = cfg.active_profile();
            let base = if prof.kind() == tuiai_core::config::ProfileKind::Ollama {
                prof.base_url.clone()
            } else {
                "http://localhost:11434".to_string()
            };
            let mgr = tuiai_core::backend::ollama::OllamaMgr::new(base);
            match cmd {
                OllamaCmd::Start {} => match mgr.start().await {
                    Ok(m) => println!("{m}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                OllamaCmd::Stop {} => match mgr.stop().await {
                    Ok(m) => println!("{m}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                OllamaCmd::Status {} => {
                    let running = mgr.status().await;
                    println!("{}", if running { "running" } else { "stopped" });
                    if !running {
                        std::process::exit(1);
                    }
                }
                OllamaCmd::Pull { model } => {
                    let quiet = !std::io::IsTerminal::is_terminal(&std::io::stdout());
                    let show = move |msg: String| {
                        if !quiet {
                            println!("\r{msg}\x1b[K");
                        }
                    };
                    match mgr.pull(&model, show).await {
                        Ok(status) => println!("done: {status}"),
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                    }
                }
            }
        }
        Some(Command::Magnitude { cmd }) => {
            let cfg = tuiai_core::config::Config::load();
            let (_, active) = cfg.active_profile();
            let (base, key) = if active.kind() == tuiai_core::config::ProfileKind::Magnitude {
                (active.base_url.clone(), active.api_key.clone())
            } else if let Some(p) = cfg.backends.get("magnitude") {
                (p.base_url.clone(), p.api_key.clone())
            } else {
                (
                    tuiai_core::backend::magnitude::DEFAULT_BASE_URL.to_string(),
                    String::new(),
                )
            };
            let mgr = tuiai_core::backend::magnitude::MagnitudeMgr::new(base, key);
            match cmd {
                MagnitudeCmd::Start {} => match mgr.start().await {
                    Ok(m) => println!("{m}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Stop {} => match mgr.stop().await {
                    Ok(m) => println!("{m}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Status {} => {
                    let running = mgr.status().await;
                    if running {
                        let count = mgr.list().await.len();
                        println!("running ({count} models, {})", mgr.base_url);
                    } else {
                        println!("stopped");
                        std::process::exit(1);
                    }
                }
                MagnitudeCmd::List {} => {
                    let models = mgr.list().await;
                    if models.is_empty() {
                        println!("no models available (check `tuiai magnitude status`)");
                    } else {
                        for m in models {
                            println!("{m}");
                        }
                    }
                }
                MagnitudeCmd::Recommend { limit } => match mgr.recommend_text(limit).await {
                    Ok(out) => println!("{out}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Pull { model } => {
                    let quiet = !std::io::IsTerminal::is_terminal(&std::io::stdout());
                    let show = move |msg: String| {
                        if !quiet {
                            println!("{msg}");
                        }
                    };
                    match mgr.pull(&model, show).await {
                        Ok(status) => println!("done: {status}"),
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                    }
                }
                MagnitudeCmd::Load { model } => match mgr.load(&model).await {
                    Ok(out) => println!("{out}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Unload { model } => match mgr.unload(model.as_deref()).await {
                    Ok(out) => println!("{out}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Rm { model } => match mgr.delete(&model).await {
                    Ok(out) => println!("{out}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
                MagnitudeCmd::Hardware {} => match mgr.hardware().await {
                    Ok(out) => println!("{out}"),
                    Err(e) => {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                },
            }
        }
        Some(Command::Graphify { path, mode }) => {
            let p = std::path::PathBuf::from(&path);
            match tuiai_core::tools::graphify::graphify(&p, &mode) {
                Ok(out) => println!("{out}"),
                Err(e) => {
                    eprintln!("{}", e.0);
                    std::process::exit(1);
                }
            }
        }
        Some(Command::Mermaid { file, out }) => {
            let md = std::fs::read_to_string(&file).map_err(|e| format!("read {file}: {e}"));
            match md {
                Ok(md) => {
                    let out =
                        out.unwrap_or_else(|| format!("{}.html", file.trim_end_matches(".md")));
                    match tuiai_core::mermaid::export_html(&md, std::path::Path::new(&out)).await {
                        Ok(path) => {
                            println!("diagrams written to {}", path.display());
                            if tuiai_core::util::is_termux() {
                                println!("open: termux-open {}", path.display());
                            } else {
                                println!("open: xdg-open {}", path.display());
                            }
                        }
                        Err(e) => {
                            eprintln!("{e}");
                            std::process::exit(1);
                        }
                    }
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
        Some(Command::Import { from }) => match import_cmd::import_all(from) {
            Ok(report) => {
                println!("{report}");
                println!("next: tuiai skills seed (bundled skills), then run tuiai");
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        Some(Command::Update {}) => match update_cmd::self_update().await {
            Ok(msg) => println!("{msg}"),
            Err(e) => {
                eprintln!("update failed: {e}");
                std::process::exit(1);
            }
        },
        Some(Command::Skills { cmd }) => match cmd.unwrap_or(SkillsCmd::List {}) {
            SkillsCmd::List {} => {
                let skills = skills_cmd::list_skills();
                if skills.is_empty() {
                    println!("no skills installed — run: tuiai skills seed");
                }
                for s in skills {
                    println!(
                        "{:<24} [{:<7}] {}",
                        s.name,
                        s.mode,
                        s.description.chars().take(60).collect::<String>()
                    );
                }
            }
            SkillsCmd::Seed { force } => {
                let (seeded, skipped) = skills_cmd::seed_skills(force);
                println!(
                    "seeded {seeded} skills (skipped {skipped} existing) into {}",
                    tuiai_core::config::skills_dir().display()
                );
            }
            SkillsCmd::Show { name } => match skills_cmd::load_skill(&name) {
                Ok((n, body)) => {
                    println!("# {n}\n\n{body}");
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            },
        },
        Some(Command::Config { cmd }) => config_cmd(cmd).await,
        Some(Command::Backend { cmd }) => {
            backend_cmd::run(cmd.unwrap_or(backend_cmd::BackendCmd::List {})).await
        }
        Some(Command::Sessions { cmd }) => {
            session_cmd::run(cmd.unwrap_or(session_cmd::SessionsCmd::List { limit: 30 }))
        }
        Some(Command::Backup {}) => session_cmd::backup(),
        Some(Command::Usage {}) => session_cmd::usage(),
    }
}

async fn config_cmd(cmd: ConfigCmd) {
    match cmd {
        ConfigCmd::List {} => {
            let cfg = tuiai_core::config::Config::load();
            let masked = mask_config(&cfg);
            println!("{}", serde_json::to_string_pretty(&masked).unwrap());
        }
        ConfigCmd::Get { key } => {
            let cfg = tuiai_core::config::Config::load();
            match cfg.get_path(&key) {
                Some(v) => {
                    let v = if key == "api_key" || key.ends_with(".api_key") {
                        serde_json::json!(tuiai_core::util::mask_key(
                            v.as_str().unwrap_or_default()
                        ))
                    } else if key.starts_with("mcp_servers.")
                        && (key.contains(".headers.") || key.contains(".env."))
                    {
                        serde_json::json!(mcp_cmd::mask_secret_value(
                            v.as_str().unwrap_or_default()
                        ))
                    } else {
                        v
                    };
                    println!("{}", serde_json::to_string(&v).unwrap())
                }
                None => {
                    eprintln!("unknown key: {key}");
                    std::process::exit(1);
                }
            }
        }
        ConfigCmd::Set { key, value } => {
            let mut cfg = tuiai_core::config::Config::load();
            let parsed = parse_value(&value);
            match cfg.set_path(&key, parsed) {
                Ok(()) => {
                    let _ = cfg.save();
                    println!("{} = {}", key, value);
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

fn parse_value(v: &str) -> serde_json::Value {
    let low = v.to_lowercase();
    if low == "true" || low == "on" || low == "yes" {
        return serde_json::json!(true);
    }
    if low == "false" || low == "off" || low == "no" {
        return serde_json::json!(false);
    }
    if let Ok(i) = v.parse::<i64>() {
        return serde_json::json!(i);
    }
    if let Ok(f) = v.parse::<f64>() {
        return serde_json::json!(f);
    }
    let trimmed = if v.len() >= 2 && v.starts_with('"') && v.ends_with('"') {
        &v[1..v.len() - 1]
    } else {
        v
    };
    serde_json::json!(trimmed)
}

fn mask_config(cfg: &tuiai_core::config::Config) -> serde_json::Value {
    let mut v = serde_json::to_value(cfg).unwrap();
    if let Some(backends) = v.get_mut("backends").and_then(|b| b.as_object_mut()) {
        for prof in backends.values_mut() {
            if let Some(k) = prof.get("api_key").and_then(|k| k.as_str()) {
                let masked = tuiai_core::util::mask_key(k);
                prof["api_key"] = serde_json::json!(masked);
            }
        }
    }
    if let Some(servers) = v.get_mut("mcp_servers").and_then(|m| m.as_object_mut()) {
        for scfg in servers.values_mut() {
            if let Some(headers) = scfg.get_mut("headers").and_then(|h| h.as_object_mut()) {
                for val in headers.values_mut() {
                    if let Some(s) = val.as_str() {
                        *val = serde_json::json!(mcp_cmd::mask_secret_value(s));
                    }
                }
            }
            if let Some(env) = scfg.get_mut("env").and_then(|e| e.as_object_mut()) {
                for val in env.values_mut() {
                    if let Some(s) = val.as_str() {
                        *val = serde_json::json!(mcp_cmd::mask_secret_value(s));
                    }
                }
            }
        }
    }
    v
}
