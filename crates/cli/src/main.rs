mod run_cmd;
mod skills_cmd;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(name = "tuiai", version, about = "TuiAi — AI pair-programmer for your terminal")]
struct Cli {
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
        #[arg(long, help = "Force Build (on) or Plan (off) mode")]
        tools: Option<bool>,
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
    Mcp {},
    Ollama {
        #[command(subcommand)]
        cmd: OllamaCmd,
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
        #[arg(long, help = "Path to termux-ai config.json (default: auto-detect)")]
        from: Option<String>,
    },
    Update {},
    Config {
        #[command(subcommand)]
        cmd: ConfigCmd,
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
enum ConfigCmd {
    Get { key: String },
    Set { key: String, value: String },
    List {},
}

fn main() {
    let cli = Cli::parse();
    let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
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
            yes,
            session,
            skill,
        }) => {
            let code = run_cmd::run(run_cmd::RunArgs {
                prompt_args: prompt,
                json,
                model,
                tools,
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
        Some(Command::Mcp {}) => {
            let code = tuiai_server::mcp::run_stdio().await;
            std::process::exit(code);
        }
        Some(Command::Ollama { cmd }) => {
            let mgr = tuiai_core::backend::ollama::OllamaMgr::default();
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
        Some(Command::Mermaid { .. }) => {
            println!("mermaid: arrives in phase 5");
        }
        Some(Command::Import { .. }) => {
            println!("import: arrives in phase 5");
        }
        Some(Command::Update {}) => {
            println!("update: arrives in phase 5");
        }
        Some(Command::Config { cmd }) => config_cmd(cmd).await,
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
                Some(v) => println!("{}", serde_json::to_string(&v).unwrap()),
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
    v
}
