use std::io::Read;

use tokio::sync::mpsc;

use tuiai_core::agent::Agent;
use tuiai_core::config::Config;
use tuiai_core::protocol::{AgentEvent, ConfirmDecision, Level};

pub struct RunArgs {
    pub prompt_args: Vec<String>,
    pub json: bool,
    pub model: Option<String>,
    pub tools: Option<bool>,
    pub mcp: Option<bool>,
    pub yes: bool,
    pub session: Option<String>,
    pub skill: Option<String>,
}

pub async fn run(args: RunArgs) -> i32 {
    let mut cfg = Config::load();
    if let Some(on) = args.tools {
        cfg.tools_enabled = on;
    }
    let mut agent = Agent::new(cfg);
    if let Some(on) = args.tools {
        agent.tools_enabled = on;
        agent.build_mode = on;
    }
    if let Some(on) = args.mcp {
        agent.mcp_active = on;
    }
    if let Some(m) = &args.model {
        if let Err(e) = agent.set_model(m) {
            eprintln!("{e}");
            return 1;
        }
    }
    if let Some(skills) = &args.skill {
        for name in skills.split(',') {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            match crate::skills_cmd::load_skill(name) {
                Ok((n, body)) => {
                    eprintln!("[skill: {n}]");
                    agent.session_skills.push((n, body));
                }
                Err(e) => {
                    eprintln!("[skill '{name}' not found: {e} — continuing without it]");
                }
            }
        }
    }
    let mut prompt = args.prompt_args.join(" ");
    if !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        let mut piped = String::new();
        let _ = std::io::stdin().read_to_string(&mut piped);
        if !piped.trim().is_empty() {
            if prompt.is_empty() {
                prompt = piped.trim().to_string();
            } else {
                prompt = format!("{prompt}\n\n--- piped input ---\n{piped}");
            }
        }
    }
    if prompt.trim().is_empty() {
        eprintln!("Error: no prompt provided.");
        return 1;
    }
    let _ = agent.ensure_session(args.session.as_deref());

    let interactive = std::io::IsTerminal::is_terminal(&std::io::stdin()) && !args.json;
    let auto_yes = args.yes;

    let (ev_tx, mut ev_rx) = mpsc::channel(256);
    let (confirm_tx, confirm_rx) = mpsc::channel(8);
    let stop = agent.stop.clone();
    let handle =
        tokio::spawn(async move { agent.run_turn(&prompt, ev_tx, Some(confirm_rx)).await });

    tokio::spawn(async move {
        let _ = tokio::signal::ctrl_c().await;
        stop.store(true, std::sync::atomic::Ordering::SeqCst);
        eprintln!("[cancelling…]");
    });

    let mut exit_ok = true;
    let mut saw_error = false;
    while let Some(ev) = ev_rx.recv().await {
        if args.json {
            println!("{}", serde_json::to_string(&ev).unwrap_or_default());
        }
        match &ev {
            AgentEvent::TurnStart => {}
            AgentEvent::TextDelta { text } => {
                if !args.json {
                    print!("{text}");
                    use std::io::Write;
                    let _ = std::io::stdout().flush();
                }
            }
            AgentEvent::ThinkingDelta { .. } => {}
            AgentEvent::ToolStart { name, preview, .. } => {
                if !args.json {
                    eprintln!("⚙ {name} {preview}");
                }
            }
            AgentEvent::ToolResult {
                ok, name, result, ..
            } => {
                if !args.json {
                    let mark = if *ok { "✓" } else { "✗" };
                    let head: String = result
                        .lines()
                        .next()
                        .unwrap_or("")
                        .chars()
                        .take(100)
                        .collect();
                    eprintln!("  {mark} {name} {head}");
                }
            }
            AgentEvent::Notice { level, message } => {
                if !args.json {
                    let pfx = match level {
                        Level::Info => "•",
                        Level::Warn => "⚠",
                        Level::Error => "✖",
                    };
                    eprintln!("{pfx} {message}");
                }
            }
            AgentEvent::ConfirmRequired { id, calls } => {
                if auto_yes {
                    if !args.json {
                        eprintln!("⚙ auto-approving {} action(s)", calls.len());
                    }
                    let _ = confirm_tx
                        .send(ConfirmDecision {
                            id: *id,
                            approved: true,
                            always: false,
                        })
                        .await;
                } else if !interactive {
                    eprintln!(
                        "⚠ declined {} action(s) — non-interactive run requires --yes to approve tool calls",
                        calls.len()
                    );
                    let _ = confirm_tx
                        .send(ConfirmDecision {
                            id: *id,
                            approved: false,
                            always: false,
                        })
                        .await;
                } else {
                    eprintln!("{}", "─".repeat(50));
                    for c in calls {
                        eprintln!("▸ {} — {}", c.name, c.summary);
                        if let Ok(pretty) = serde_json::to_string_pretty(&c.args) {
                            for l in pretty.lines().take(30) {
                                eprintln!("    {l}");
                            }
                        }
                    }
                    eprintln!("{}", "─".repeat(50));
                    eprintln!("Approve? [y] yes · [a] all · [n] no (default)");
                    let mut line = String::new();
                    let _ = std::io::stdin().read_line(&mut line);
                    let answer = line.trim().to_lowercase();
                    let approved = answer == "y" || answer == "yes";
                    let always = answer == "a";
                    let _ = confirm_tx
                        .send(ConfirmDecision {
                            id: *id,
                            approved: approved || always,
                            always,
                        })
                        .await;
                }
            }
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                ..
            } => {
                if !args.json {
                    eprintln!("↑{input_tokens} ↓{output_tokens}");
                }
            }
            AgentEvent::Changed { files } => {
                if !args.json {
                    eprintln!("✏ changed: {}", files.join(", "));
                }
            }
            AgentEvent::Todos { .. } => {}
            AgentEvent::TurnEnd { ok, reply } => {
                if !args.json && !reply.trim().is_empty() {
                    println!();
                }
                if !ok {
                    exit_ok = false;
                }
            }
            AgentEvent::Fatal { message } => {
                saw_error = true;
                if !args.json {
                    eprintln!("✖ {message}");
                }
            }
        }
    }
    let _ = handle.await;
    if !args.json {
        println!();
    }
    if saw_error || !exit_ok {
        return 1;
    }
    0
}
