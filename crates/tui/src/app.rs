use std::sync::Arc;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use tokio::sync::mpsc;

use tuiai_core::agent::Agent;
use tuiai_core::config::Config;
use tuiai_core::protocol::{AgentEvent, ConfirmDecision, Level};

use crate::markdown;

#[derive(Debug, Clone, PartialEq)]
pub enum Popup {
    None,
    Help,
    Models {
        items: Vec<String>,
        selected: usize,
    },
    Sessions {
        items: Vec<String>,
        ids: Vec<String>,
        selected: usize,
    },
    Confirm {
        id: u64,
        lines: Vec<String>,
        selected: usize,
    },
}

pub struct App {
    pub agent: Arc<tokio::sync::Mutex<Agent>>,
    pub transcript: Vec<Line<'static>>,
    pub input: String,
    pub input_history: Vec<String>,
    pub history_idx: Option<usize>,
    pub scroll: u16,
    pub popup: Popup,
    pub turn_active: bool,
    pub ev_rx: Option<mpsc::Receiver<AgentEvent>>,
    pub confirm_tx: Option<mpsc::Sender<ConfirmDecision>>,
    pub streaming_note: Option<String>,
    pub last_usage: Option<(u64, u64)>,
    pub last_ctrl_c: Option<std::time::Instant>,
    pub spinner: usize,
    pub should_quit: bool,
    pub window: u64,
    pub last_reply: Option<String>,
    pub backend_label: String,
    pub model_label: String,
    pub build_mode: bool,
    pub totals: (u64, u64),
}

const SPINNER: &[char] = &['⠋', '⠙', '⠹', '⠸', '⠼', '⠴', '⠦', '⠧', '⠇', '⠏'];

impl App {
    pub fn new(cfg: Config) -> App {
        let agent = Agent::new(cfg);
        let window = agent.provider.window(&agent.cfg);
        let backend_label = agent.cfg.backend.clone();
        let model_label = agent.provider.model();
        let build_mode = agent.build_mode;
        let mut app = App {
            agent: Arc::new(tokio::sync::Mutex::new(agent)),
            transcript: vec![],
            input: String::new(),
            input_history: vec![],
            history_idx: None,
            scroll: 0,
            popup: Popup::None,
            turn_active: false,
            ev_rx: None,
            confirm_tx: None,
            streaming_note: None,
            last_usage: None,
            last_ctrl_c: None,
            spinner: 0,
            should_quit: false,
            window,
            last_reply: None,
            backend_label,
            model_label,
            build_mode,
            totals: (0, 0),
        };
        app.push_system("TuiAi — /help for commands · Ctrl+T toggles Build/Plan · Ctrl+C cancels a turn (twice to quit)");
        app
    }

    pub fn sync_labels(&mut self) {
        if let Ok(g) = self.agent.try_lock() {
            self.backend_label = g.cfg.backend.clone();
            self.model_label = g.provider.model();
            self.build_mode = g.build_mode;
            self.totals = g.totals;
        }
    }

    pub fn spinner_char(&self) -> char {
        SPINNER[self.spinner % SPINNER.len()]
    }

    pub fn push_system(&mut self, text: &str) {
        self.transcript.push(Line::styled(
            format!(" {text}"),
            Style::default().fg(Color::DarkGray),
        ));
        self.scroll_bottom_hint();
    }

    pub fn push_user(&mut self, text: &str) {
        self.transcript.push(Line::styled(
            "┌ you",
            Style::default()
                .fg(Color::Green)
                .add_modifier(Modifier::BOLD),
        ));
        for l in markdown::render(text) {
            self.transcript.push(l);
        }
        self.transcript.push(Line::styled("", Style::default()));
        self.scroll_bottom_hint();
    }

    fn scroll_bottom_hint(&mut self) {}

    pub fn start_assistant(&mut self) {
        self.transcript.push(Line::styled(
            "┌ assistant",
            Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
        ));
    }

    pub fn append_assistant(&mut self, text: &str) {
        let last_user_split = self
            .transcript
            .iter()
            .rposition(|l| {
                let s = l.to_string();
                s.starts_with("┌ assistant")
            })
            .unwrap_or(0);
        let after: Vec<String> = self.transcript[last_user_split + 1..]
            .iter()
            .map(|l| l.to_string())
            .collect();
        let mut full = after.join("\n");
        full.push_str(text);
        let rendered = markdown::render(&full);
        self.transcript.truncate(last_user_split + 1);
        self.transcript.extend(rendered);
        self.streaming_note = None;
    }

    pub fn finish_assistant(&mut self) {
        self.transcript.push(Line::styled("", Style::default()));
    }

    pub fn push_tool(&mut self, name: &str, preview: &str) {
        self.transcript.push(Line::from(vec![
            Span::styled("⚙ ", Style::default().fg(Color::Cyan)),
            Span::styled(
                name.to_string(),
                Style::default()
                    .fg(Color::Cyan)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(format!(" {preview}"), Style::default().fg(Color::DarkGray)),
        ]));
    }

    pub fn push_tool_result(&mut self, ok: bool, name: &str, result: &str) {
        let (mark, color) = if ok {
            ("✓", Color::Green)
        } else {
            ("✗", Color::Red)
        };
        let preview: String = result
            .lines()
            .next()
            .unwrap_or("")
            .chars()
            .take(120)
            .collect();
        self.transcript.push(Line::from(vec![
            Span::styled(format!("  {mark} "), Style::default().fg(color)),
            Span::styled(name.to_string(), Style::default().fg(Color::DarkGray)),
            Span::styled(format!(" {preview}"), Style::default().fg(Color::DarkGray)),
        ]));
    }

    pub fn push_notice(&mut self, level: Level, msg: &str) {
        let color = match level {
            Level::Info => Color::DarkGray,
            Level::Warn => Color::Yellow,
            Level::Error => Color::Red,
        };
        self.transcript.push(Line::styled(
            format!(" ⚑ {msg}"),
            Style::default().fg(color),
        ));
    }

    pub fn push_changed(&mut self, files: &[String]) {
        let spans = vec![
            Span::styled(
                "✏ changed: ",
                Style::default()
                    .fg(Color::Green)
                    .add_modifier(Modifier::BOLD),
            ),
            Span::styled(files.join(", "), Style::default().fg(Color::Green)),
        ];
        self.transcript.push(Line::from(spans));
    }

    pub async fn start_turn(&mut self, prompt: &str) {
        if self.turn_active {
            self.push_notice(
                Level::Warn,
                "a turn is already running — Ctrl+C to cancel it",
            );
            return;
        }
        let (ev_tx, ev_rx) = mpsc::channel(256);
        let (confirm_tx, confirm_rx) = mpsc::channel(8);
        self.ev_rx = Some(ev_rx);
        self.confirm_tx = Some(confirm_tx);
        self.turn_active = true;
        self.push_user(prompt);
        let agent = self.agent.clone();
        let prompt = prompt.to_string();
        tokio::spawn(async move {
            let mut guard = agent.lock().await;
            let _ = guard.run_turn(&prompt, ev_tx, Some(confirm_rx)).await;
        });
    }

    pub async fn handle_command(&mut self, input: &str) {
        let parts: Vec<&str> = input.trim().splitn(2, ' ').collect();
        let cmd = parts[0];
        let rest = parts.get(1).copied().unwrap_or("");
        match cmd {
            "/help" => self.popup = Popup::Help,
            "/new" => {
                let title = rest.trim_start_matches('#').trim().to_string();
                self.agent.lock().await.new_session(None, &title);
                self.push_system("[new session]");
            }
            "/build" | "/tools" => {
                self.agent.lock().await.build_mode = true;
                self.push_system("[BUILD mode — writes allowed, batch-confirmed]");
            }
            "/plan" => {
                self.agent.lock().await.build_mode = false;
                self.push_system("[PLAN mode — read-only]");
            }
            "/clear" => self.transcript.clear(),
            "/exit" | "/quit" => self.should_quit = true,
            "/tokens" => {
                let (i, o) = self.agent.lock().await.totals;
                self.push_system(&format!(
                    "[session tokens: ↑{i} ↓{o} · window {}k]",
                    self.window / 1000
                ));
            }
            "/sessions" => {
                let g = self.agent.lock().await;
                let ws = g.workspace_str();
                let convs = g
                    .store
                    .list_convs(if ws.is_empty() { None } else { Some(&ws) }, 30);
                let items = convs
                    .iter()
                    .map(|c| {
                        format!(
                            "{}{} {} · {} msgs · {}",
                            if c.tag.is_some() { "#" } else { "" },
                            c.tag.clone().unwrap_or_default(),
                            c.title,
                            c.msg_count,
                            tuiai_core::util::fmt_age(c.updated)
                        )
                    })
                    .collect();
                let ids = convs.iter().map(|c| c.id.clone()).collect();
                self.popup = Popup::Sessions {
                    items,
                    ids,
                    selected: 0,
                };
            }
            "/model" => {
                if rest.is_empty() {
                    let models = self.agent.lock().await.provider.list_models().await;
                    if models.is_empty() {
                        self.push_system("[no models reported — set with /model <name>]");
                    } else {
                        self.popup = Popup::Models {
                            items: models,
                            selected: 0,
                        };
                    }
                } else {
                    let name = rest.trim().to_string();
                    let outcome = {
                        let mut g = self.agent.lock().await;
                        match g.set_model(&name) {
                            Ok(()) => {
                                self.window = g.provider.window(&g.cfg);
                                let _ = g.cfg.save();
                                true
                            }
                            Err(_) => false,
                        }
                    };
                    if outcome {
                        self.push_system(&format!("[model → {name}]"));
                    }
                }
            }
            "/backend" => {
                if rest.is_empty() {
                    let g = self.agent.lock().await;
                    let names: Vec<String> = g.cfg.backends.keys().cloned().collect();
                    let active = g.cfg.backend.clone();
                    drop(g);
                    self.push_system(&format!(
                        "[backends: {} — active: {active}]",
                        names.join(", ")
                    ));
                } else {
                    let outcome = {
                        let mut g = self.agent.lock().await;
                        match g.switch_backend(rest.trim()) {
                            Ok(()) => {
                                self.window = g.provider.window(&g.cfg);
                                let label = format!(
                                    "[backend → {} · model {}]",
                                    g.cfg.backend,
                                    g.provider.model()
                                );
                                let _ = g.cfg.save();
                                label
                            }
                            Err(e) => format!("⚑ {e}"),
                        }
                    };
                    if outcome.starts_with("⚑") {
                        self.push_notice(Level::Error, outcome.trim_start_matches("⚑ "));
                    } else {
                        self.push_system(&outcome);
                    }
                }
            }
            "/graphify" => {
                let mut args = rest.split_whitespace();
                let path = args.next().unwrap_or(".").to_string();
                let mode = args.next().unwrap_or("all").to_string();
                match tuiai_core::tools::graphify::graphify(std::path::Path::new(&path), &mode) {
                    Ok(out) => {
                        self.push_system(&format!("[graphify {path} — full result below]"));
                        let shown: String = out.chars().take(4000).collect();
                        for l in markdown::render(&shown) {
                            self.transcript.push(l);
                        }
                    }
                    Err(e) => self.push_notice(Level::Error, &e.0),
                }
            }
            "/mermaid" => {
                let last = self.last_reply.clone().unwrap_or_default();
                if last.is_empty() {
                    self.push_system("[no reply yet to extract diagrams from]");
                } else {
                    let out = std::path::PathBuf::from("tuiai-diagrams.html");
                    match tuiai_core::mermaid::export_html(&last, &out).await {
                        Ok(p) => self.push_system(&format!(
                            "[diagrams → {} — open it in a browser]",
                            p.display()
                        )),
                        Err(e) => self.push_notice(Level::Error, &e),
                    }
                }
            }
            _ => self.push_notice(Level::Warn, &format!("unknown command {cmd} — /help")),
        }
    }

    pub async fn confirm(&mut self, approved: bool, always: bool) {
        if let Popup::Confirm { id, .. } = &self.popup {
            let id = *id;
            if let Some(tx) = &self.confirm_tx {
                let _ = tx
                    .send(ConfirmDecision {
                        id,
                        approved,
                        always,
                    })
                    .await;
            }
        }
        self.popup = Popup::None;
        if approved {
            self.push_system(if always {
                "[approved — auto for the rest of this turn]"
            } else {
                "[approved]"
            });
        } else {
            self.push_system("[declined]");
        }
    }

    pub fn confirm_lines(&self, calls: &[tuiai_core::protocol::ConfirmCall]) -> Vec<String> {
        let mut out = vec!["Approve these actions?".to_string(), String::new()];
        for c in calls {
            out.push(format!("▸ {} — {}", c.name, c.summary));
            let pretty = serde_json::to_string_pretty(&c.args).unwrap_or_default();
            for l in pretty.lines().take(30) {
                out.push(format!("    {l}"));
            }
            out.push(String::new());
        }
        out.push("[y] approve · [a] approve all this turn · [n] decline (default)".to_string());
        out
    }
}
