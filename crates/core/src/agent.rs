use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use crate::backend::{
    BError, ChatMessage, ChatRequest, FinishReason, Provider, Role, StreamEvent, ToolCallReq,
};
use crate::config::Config;
use crate::protocol::{AgentEvent, ConfirmCall, ConfirmDecision, Level};
use crate::store::Store;
use crate::tools::{self, ToolCtx};

pub struct Agent {
    pub cfg: Config,
    pub store: Store,
    pub provider: Provider,
    pub workspace: Option<PathBuf>,
    pub conv_id: Option<String>,
    pub messages: Vec<ChatMessage>,
    pub build_mode: bool,
    pub tools_enabled: bool,
    pub stateless: bool,
    pub extra_system: Option<String>,
    pub session_skills: Vec<(String, String)>,
    pub stop: Arc<AtomicBool>,
    pub auto_approve_turn: bool,
    pub confirm_seq: u64,
    pub last_round_failed: bool,
    pub totals: (u64, u64),
    pub todos: Arc<std::sync::Mutex<Vec<crate::protocol::TodoItem>>>,
    pub depth: u8,
    pub active_subagents: Arc<std::sync::atomic::AtomicUsize>,
    pub mcp: Arc<tokio::sync::Mutex<crate::mcp_client::McpManager>>,
    pub mcp_active: bool,
}

const MAX_SUBAGENTS: usize = 4;

struct AccCall {
    index: usize,
    id: String,
    name: String,
    json: String,
    thought_signature: Option<String>,
}

enum BatchOutcome {
    Executed { changed: Vec<String> },
    Declined,
}

type ToolOutcomeTuple = (ToolCallReq, bool, String, Option<String>);

type BoxedSubagent = std::pin::Pin<Box<dyn std::future::Future<Output = ToolOutcomeTuple> + Send>>;

impl Agent {
    pub fn new(cfg: Config) -> Agent {
        let store = Store::open();
        let provider = Provider::from_config(&cfg);
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let workspace = crate::store::workspace_root(&cwd);
        let mcp_active = cfg.mcp_auto_connect;
        let mcp = Arc::new(tokio::sync::Mutex::new(crate::mcp_client::McpManager::new(
            &cfg,
        )));
        Agent {
            build_mode: cfg.tools_enabled,
            cfg,
            store,
            provider,
            workspace,
            conv_id: None,
            messages: vec![],
            tools_enabled: true,
            stateless: false,
            extra_system: None,
            session_skills: vec![],
            stop: Arc::new(AtomicBool::new(false)),
            auto_approve_turn: false,
            confirm_seq: 0,
            last_round_failed: false,
            totals: (0, 0),
            todos: Arc::new(std::sync::Mutex::new(vec![])),
            depth: 0,
            active_subagents: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            mcp,
            mcp_active,
        }
    }

    pub fn workspace_str(&self) -> String {
        self.workspace
            .as_ref()
            .map(|w| w.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    pub fn stop_handle(&self) -> Arc<AtomicBool> {
        self.stop.clone()
    }

    pub fn ensure_session(&mut self, tag: Option<&str>) -> Option<String> {
        if self.conv_id.is_some() {
            return None;
        }
        let ws = self.workspace_str();
        if let Some(tag) = tag {
            if let Some(conv) = self.store.conv_by_tag(tag, &ws) {
                let note = format!(
                    "[Resumed #{}: \"{}\" — {} messages]",
                    tag, conv.title, conv.msg_count
                );
                self.load_conv(&conv.id);
                return Some(note);
            }
            let id = self
                .store
                .create_conv(tag, &ws, &self.provider.model(), Some(tag));
            self.conv_id = Some(id);
            return Some(format!("[New session #{}]", tag));
        }
        if let Some(conv) = self.store.last_conv_in_workspace(&ws) {
            let note = format!(
                "[Resumed: \"{}\" — {} messages]",
                conv.title, conv.msg_count
            );
            self.load_conv(&conv.id);
            return Some(note);
        }
        None
    }

    pub fn new_session(&mut self, tag: Option<&str>, title: &str) {
        let ws = self.workspace_str();
        let id = self
            .store
            .create_conv(title, &ws, &self.provider.model(), tag);
        self.conv_id = Some(id);
        self.messages.clear();
        self.auto_approve_turn = false;
        self.session_skills.clear();
        self.todos.lock().unwrap().clear();
    }

    pub fn load_conv(&mut self, id: &str) {
        let mut loaded: Vec<ChatMessage> = vec![];
        for (role, content) in self.store.get_msgs(id) {
            let m = match role.as_str() {
                "user" => ChatMessage::user(content),
                "assistant" => ChatMessage::assistant(content, vec![]),
                _ => ChatMessage::system(content),
            };
            loaded.push(m);
        }
        let budget = (self.provider.window(&self.cfg) as f64 * 0.6) as u64;
        while Self::est_messages(&loaded) > budget && loaded.len() > 4 {
            loaded.remove(0);
        }
        self.messages = loaded;
        self.conv_id = Some(id.to_string());
    }

    fn est_messages(msgs: &[ChatMessage]) -> u64 {
        msgs.iter()
            .map(|m| {
                crate::util::est_tok(&m.content)
                    + m.tool_calls
                        .iter()
                        .map(|c| crate::util::est_tok(&c.arguments) + 20)
                        .sum::<u64>()
            })
            .sum()
    }

    fn runtime_identity(&self) -> String {
        let os_env = if crate::util::is_termux() {
            "Termux/Android"
        } else if std::env::consts::OS == "macos" {
            "macOS"
        } else {
            "Linux"
        };
        let mode = if !self.tools_enabled {
            "no-tools"
        } else if self.build_mode {
            "BUILD (writes allowed, confirm-gated)"
        } else {
            "PLAN (read-only)"
        };
        let cwd = std::env::current_dir()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| ".".into());
        let backend_name = self.provider.profile_name();
        let backend_kind = self.provider.kind().as_str();
        let model = self.provider.model();
        let tools_summary = if !self.tools_enabled {
            "Tools: disabled for this turn.".to_string()
        } else {
            let builtins: Vec<String> = tools::schemas(self.build_mode)
                .into_iter()
                .map(|t| t.name)
                .collect();
            let mcp_info = if !self.mcp_active {
                if self.cfg.mcp_servers.values().any(|s| s.enabled) {
                    " External MCP: paused (/mcp on to attach).".to_string()
                } else {
                    String::new()
                }
            } else if let Ok(mcp) = self.mcp.try_lock() {
                let (servers, total) = mcp.catalog_counts();
                if servers == 0 {
                    String::new()
                } else {
                    let limit = crate::mcp_client::McpManager::effective_max_tools(
                        &self.cfg,
                        self.provider.is_local(),
                    );
                    if total > 0 {
                        format!(
                            " External MCP: {total} tools across {servers} server(s) (auto-routed top {limit} + mcp_search/mcp_call)."
                        )
                    } else {
                        format!(
                            " External MCP: {servers} server(s) configured (auto-routed top {limit} + mcp_search/mcp_call)."
                        )
                    }
                }
            } else {
                String::new()
            };
            format!("Built-in tools: {}.{}", builtins.join(", "), mcp_info)
        };
        format!(
            "# Runtime identity\n\
             You are running inside **TuiAi v{}** ({os_env}), an open-source terminal AI pair-programmer \
             (surfaces: interactive TUI, `tuiai run`, `tuiai serve` HTTP API, `tuiai mcp` server & client).\n\
             Backend: {backend_name} ({backend_kind}) · Model: {model} · Mode: {mode} · CWD: {cwd}\n\
             Features: workspace sessions (SQLite/FTS), skills, Mermaid diagrams, `graphify` code graph, \
             parallel `spawn_agent` subagents (Plan-only), clipboard copy/paste (`Ctrl+V`/`Ctrl+Y`), \
             and outbound MCP client (`stdio`, `streamable_http`, `sse`).\n\
             {tools_summary}",
            env!("CARGO_PKG_VERSION"),
        )
    }

    fn system_messages(&self) -> Vec<ChatMessage> {
        let mut sys = self.runtime_identity();
        let base = if self.tools_enabled {
            self.cfg.effective_system_prompt()
        } else if !self.cfg.system_instruction.is_empty() {
            self.cfg.system_instruction.clone()
        } else {
            self.cfg.system_prompt.clone()
        };
        if !base.trim().is_empty() {
            sys.push_str("\n\n");
            sys.push_str(&base);
        }
        if let Some(extra) = &self.extra_system {
            if !extra.trim().is_empty() {
                sys.push_str("\n\n# Request-specific instructions\n");
                sys.push_str(extra);
            }
        }
        for (name, body) in &self.session_skills {
            sys.push_str(&format!("\n\n# Active skill: {name}\n{body}"));
        }
        if let Some(ws) = &self.workspace {
            let ctx = ws.join("CONTEXT.md");
            if let Ok(text) = std::fs::read_to_string(&ctx) {
                let bounded: String = text.chars().take(12_000).collect();
                sys.push_str(&format!(
                    "\n\n# Project context (CONTEXT.md — keep current)\n{bounded}"
                ));
            }
        }
        vec![ChatMessage::system(sys)]
    }

    fn attach_files(&self, prompt: &str, ev: &mpsc::Sender<AgentEvent>) -> String {
        let mut out = prompt.to_string();
        let re = regex::Regex::new(r"@([\w./-]+)").unwrap();
        let mut seen = std::collections::HashSet::new();
        for cap in re.captures_iter(prompt) {
            let path = cap[1].to_string();
            if !seen.insert(path.clone()) {
                continue;
            }
            if path.starts_with('@') {
                continue;
            }
            let expanded = crate::tools::graphify::expand_tilde(std::path::Path::new(&path));
            if !expanded.is_file() {
                continue;
            }
            let Ok(meta) = std::fs::metadata(&expanded) else {
                continue;
            };
            if meta.len() > 1_000_000 {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&expanded) else {
                continue;
            };
            if text.contains('\0') {
                continue;
            }
            let bounded: String = text.chars().take(self.cfg.max_file_chars).collect();
            let _ = ev.try_send(AgentEvent::Notice {
                level: Level::Info,
                message: format!("@attached {path} ({} chars)", bounded.len()),
            });
            out.push_str(&format!(
                "\n\n--- Attached file: {path} ---\n{bounded}\n--- end ---"
            ));
        }
        out
    }

    pub async fn run_turn(
        &mut self,
        prompt: &str,
        ev: mpsc::Sender<AgentEvent>,
        mut confirm_rx: Option<mpsc::Receiver<ConfirmDecision>>,
    ) -> Result<(), BError> {
        self.stop.store(false, Ordering::SeqCst);
        self.auto_approve_turn = false;
        let _ = ev.send(AgentEvent::TurnStart).await;
        let conv_id = if self.stateless {
            None
        } else {
            if self.conv_id.is_none() {
                let title: String = prompt.chars().take(60).collect();
                self.new_session(None, &title);
            }
            let id = self.conv_id.clone().unwrap();
            self.store.append_msg(&id, "user", prompt, None);
            Some(id)
        };
        let attached = self.attach_files(prompt, &ev);
        self.messages.push(ChatMessage::user(attached));

        let ctx = {
            let mut tctx = ToolCtx::new(
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
                self.build_mode,
                self.cfg.max_file_chars,
                self.cfg.max_tool_result,
            );
            tctx.todos = self.todos.clone();
            Arc::new(tctx)
        };
        let mut tool_defs = if self.tools_enabled {
            tools::schemas(self.build_mode)
        } else {
            vec![]
        };
        if self.tools_enabled && self.mcp_active {
            let mcp_limit = crate::mcp_client::McpManager::effective_max_tools(
                &self.cfg,
                self.provider.is_local(),
            );
            let (mcp_defs, mcp_warnings) = {
                let mut mcp = self.mcp.lock().await;
                mcp.sync_config(&self.cfg).await;
                if mcp.has_enabled_servers() {
                    mcp.route_tools_for_prompt(prompt, mcp_limit).await
                } else {
                    (vec![], vec![])
                }
            };
            for msg in mcp_warnings {
                let _ = ev
                    .send(AgentEvent::Notice {
                        level: Level::Warn,
                        message: msg,
                    })
                    .await;
            }
            tool_defs.extend(mcp_defs);
        }
        let window = self.provider.window(&self.cfg);
        let compact_budget = (window as f64 * self.cfg.compact_at) as u64;

        let mut iterations: u32 = 0;
        let mut prev_sig: Option<u64> = None;
        let mut repeats: u32 = 0;
        let mut fail_rounds: u32 = 0;
        let mut changed_files: Vec<String> = vec![];
        let mut final_reply = String::new();
        let mut turn_ok = true;

        loop {
            if self.stop.load(Ordering::Relaxed) {
                let _ = ev
                    .send(AgentEvent::Notice {
                        level: Level::Warn,
                        message: "turn cancelled".into(),
                    })
                    .await;
                break;
            }
            if iterations >= self.cfg.max_iterations {
                let _ = ev
                    .send(AgentEvent::Notice {
                        level: Level::Warn,
                        message: format!("iteration limit reached ({})", self.cfg.max_iterations),
                    })
                    .await;
                break;
            }
            if self.cfg.auto_compact && Self::est_messages(&self.messages) > compact_budget {
                self.compact_history(&ev).await;
            }

            let mut request_messages = self.system_messages();
            request_messages.extend(
                self.messages
                    .iter()
                    .filter(|m| m.role != Role::System)
                    .cloned(),
            );
            let req = ChatRequest {
                messages: request_messages,
                tools: tool_defs.clone(),
                model_override: None,
                temperature: None,
                max_tokens: None,
            };

            let (text_out, calls, usage, finish) =
                match Self::stream_once(&self.provider, req, &ev, &self.stop).await {
                    Ok(v) => v,
                    Err(e) => {
                        let _ = ev.send(AgentEvent::Fatal { message: e.message }).await;
                        turn_ok = false;
                        break;
                    }
                };
            if let Some((input, output)) = usage {
                self.totals = (self.totals.0 + input, self.totals.1 + output);
                self.store
                    .log_usage(&self.provider.model(), input, output, conv_id.as_deref());
                let _ = ev
                    .send(AgentEvent::Usage {
                        input_tokens: input,
                        output_tokens: output,
                        model: self.provider.model(),
                    })
                    .await;
            }

            let norm_calls: Vec<ToolCallReq> = calls
                .into_iter()
                .map(|c| ToolCallReq {
                    id: if c.id.is_empty() {
                        format!("call_{}", c.index)
                    } else {
                        c.id
                    },
                    name: c.name,
                    arguments: c.json,
                    thought_signature: c.thought_signature,
                })
                .collect();

            let wants_tools = self.tools_enabled
                && matches!(finish, Some(FinishReason::ToolUse))
                && !norm_calls.is_empty();
            let truncated = matches!(finish, Some(FinishReason::Length));

            if !wants_tools {
                if truncated && iterations + 1 < self.cfg.max_iterations {
                    iterations += 1;
                    if !text_out.is_empty() {
                        self.messages
                            .push(ChatMessage::assistant(text_out.clone(), vec![]));
                    }
                    self.messages.push(ChatMessage::system(
                        "Your output was cut off by the token limit. Continue in SMALLER pieces: use write_file with append=true for the next section instead of one giant call. Do not repeat what you already wrote.",
                    ));
                    let _ = ev
                        .send(AgentEvent::Notice {
                            level: Level::Warn,
                            message:
                                "output hit the token limit — asking the model to split the write"
                                    .into(),
                        })
                        .await;
                    continue;
                }
                final_reply = text_out;
                break;
            }

            iterations += 1;
            let outcome = self
                .execute_batch(&ctx, &norm_calls, &text_out, &ev, confirm_rx.as_mut())
                .await;
            match outcome {
                BatchOutcome::Executed { changed } => {
                    changed_files.extend(changed);
                    if self.last_round_failed {
                        fail_rounds += 1;
                        if fail_rounds >= 3 {
                            let _ = ev
                                .send(AgentEvent::Notice {
                                    level: Level::Error,
                                    message: "3 consecutive all-failed tool rounds — stopping."
                                        .into(),
                                })
                                .await;
                            turn_ok = false;
                            break;
                        }
                    } else {
                        fail_rounds = 0;
                    }
                    let mut hasher = DefaultHasher::new();
                    for c in &norm_calls {
                        c.name.hash(&mut hasher);
                        c.arguments.hash(&mut hasher);
                    }
                    let sig = hasher.finish();
                    if prev_sig == Some(sig) {
                        repeats += 1;
                        if repeats >= self.cfg.repeat_limit {
                            let _ = ev
                                .send(AgentEvent::Notice {
                                    level: Level::Warn,
                                    message: format!(
                                        "stopping: identical tool batch repeated {} times.",
                                        self.cfg.repeat_limit
                                    ),
                                })
                                .await;
                            turn_ok = false;
                            break;
                        }
                    } else {
                        repeats = 0;
                        prev_sig = Some(sig);
                    }
                }
                BatchOutcome::Declined => {
                    self.messages.push(ChatMessage::system(
                        "The user DECLINED this batch of actions. Do not retry them; answer directly or propose a different approach in plain text.",
                    ));
                }
            }
        }

        if !final_reply.trim().is_empty() {
            self.messages
                .push(ChatMessage::assistant(final_reply.clone(), vec![]));
            if let Some(id) = &conv_id {
                self.store.append_msg(id, "assistant", &final_reply, None);
            }
        }
        if !changed_files.is_empty() {
            changed_files.dedup();
            let _ = ev
                .send(AgentEvent::Changed {
                    files: changed_files,
                })
                .await;
        }
        let _ = ev
            .send(AgentEvent::TurnEnd {
                ok: turn_ok,
                reply: final_reply,
            })
            .await;
        Ok(())
    }

    async fn stream_once(
        provider: &Provider,
        req: ChatRequest,
        ev: &mpsc::Sender<AgentEvent>,
        stop: &Arc<AtomicBool>,
    ) -> Result<
        (
            String,
            Vec<AccCall>,
            Option<(u64, u64)>,
            Option<FinishReason>,
        ),
        BError,
    > {
        let mut rx = tokio::select! {
            r = provider.chat_stream(req) => r?,
            _ = until_stopped(stop) => {
                return Ok((String::new(), vec![], None, None));
            }
        };
        let mut text = String::new();
        let mut thinking = String::new();
        let mut calls: Vec<AccCall> = vec![];
        let mut usage = None;
        let mut finish: Option<FinishReason> = None;
        loop {
            let evt = tokio::select! {
                e = rx.recv() => {
                    match e {
                        Some(e) => e,
                        None => break,
                    }
                }
                _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                    if stop.load(Ordering::Relaxed) {
                        return Ok((text, calls, usage, None));
                    }
                    continue;
                }
            };
            if stop.load(Ordering::Relaxed) {
                return Ok((text, calls, usage, None));
            }
            match evt {
                Ok(StreamEvent::Text(t)) => {
                    let _ = ev.try_send(AgentEvent::TextDelta { text: t.clone() });
                    text.push_str(&t);
                }
                Ok(StreamEvent::Thinking(t)) => {
                    thinking.push_str(&t);
                    let _ = ev.try_send(AgentEvent::ThinkingDelta { text: t });
                }
                Ok(StreamEvent::ToolCallStart { index, id, name }) => {
                    if let Some(existing) = calls.iter_mut().find(|c| c.index == index) {
                        if !id.is_empty() {
                            existing.id = id;
                        }
                        if !name.is_empty() && existing.name.is_empty() {
                            existing.name = name;
                        }
                    } else {
                        calls.push(AccCall {
                            index,
                            id,
                            name,
                            json: String::new(),
                            thought_signature: None,
                        });
                    }
                }
                Ok(StreamEvent::ToolCallDelta { index, json }) => {
                    if let Some(existing) = calls.iter_mut().find(|c| c.index == index) {
                        existing.json.push_str(&json);
                    } else {
                        calls.push(AccCall {
                            index,
                            id: String::new(),
                            name: String::new(),
                            json,
                            thought_signature: None,
                        });
                    }
                }
                Ok(StreamEvent::ToolCallSignature { index, signature }) => {
                    if let Some(existing) = calls.iter_mut().find(|c| c.index == index) {
                        existing.thought_signature = Some(signature);
                    } else {
                        calls.push(AccCall {
                            index,
                            id: String::new(),
                            name: String::new(),
                            json: String::new(),
                            thought_signature: Some(signature),
                        });
                    }
                }
                Ok(StreamEvent::Usage { input, output }) => {
                    usage = Some((input, output));
                }
                Ok(StreamEvent::Finish(f)) => {
                    if finish.is_none() {
                        finish = Some(f);
                    }
                }
                Err(e) => return Err(e),
            }
        }
        calls.retain(|c| !c.name.is_empty() || !c.json.is_empty());
        if text.is_empty() && !thinking.is_empty() && finish.is_some() {
            let _ = ev.try_send(AgentEvent::TextDelta {
                text: thinking.clone(),
            });
            text = thinking;
        }
        Ok((text, calls, usage, finish))
    }

    async fn execute_batch(
        &mut self,
        ctx: &Arc<ToolCtx>,
        calls: &[ToolCallReq],
        assistant_text: &str,
        ev: &mpsc::Sender<AgentEvent>,
        confirm_rx: Option<&mut mpsc::Receiver<ConfirmDecision>>,
    ) -> BatchOutcome {
        for (i, c) in calls.iter().enumerate() {
            let _ = ev.try_send(AgentEvent::ToolStart {
                id: i as u64,
                name: c.name.clone(),
                preview: preview_of(c),
            });
        }
        let mut results: Vec<(ToolCallReq, bool, String, Option<String>)> = vec![];
        let mut need_confirm: Vec<ToolCallReq> = vec![];
        let mut safe_calls: Vec<ToolCallReq> = vec![];
        {
            let mcp_guard = self.mcp.lock().await;
            for c in calls {
                let args = serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({}));
                let is_safe = if c.name == crate::mcp_client::MCP_SEARCH_TOOL {
                    true
                } else if c.name == crate::mcp_client::MCP_CALL_TOOL {
                    let srv = args.get("server").and_then(|v| v.as_str()).unwrap_or("");
                    let tool = args.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                    mcp_guard.is_trusted_pair(srv, tool)
                } else if mcp_guard.is_mcp_tool(&c.name) {
                    mcp_guard.is_trusted_call(&c.name)
                } else {
                    tools::is_safe_call(&c.name, &args, ctx.build_mode)
                };
                if is_safe {
                    safe_calls.push(c.clone());
                } else {
                    need_confirm.push(c.clone());
                }
            }
        }
        let par = self.cfg.parallel_tools.max(1);
        let sub_cfg = self.cfg.clone();
        let sub_stop = self.stop.clone();
        let sub_depth = self.depth;
        let sub_active = self.active_subagents.clone();
        let sub_mcp = self.mcp.clone();
        for (ci, chunk) in safe_calls.chunks(par).enumerate() {
            if self.stop.load(Ordering::Relaxed) {
                for c in &safe_calls[ci * par..] {
                    results.push((
                        c.clone(),
                        false,
                        "[cancelled by user — not executed]".into(),
                        None,
                    ));
                }
                break;
            }
            let mut set = tokio::task::JoinSet::new();
            for c in chunk {
                let ctx = (**ctx).clone();
                let c = c.clone();
                let cfg = sub_cfg.clone();
                let stop = sub_stop.clone();
                let active = sub_active.clone();
                let mcp = sub_mcp.clone();
                set.spawn(async move {
                    if c.name == "spawn_agent" {
                        return Agent::run_subagent_boxed(c, cfg, stop, sub_depth, active).await;
                    }
                    let args = serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({}));
                    if c.name == crate::mcp_client::MCP_SEARCH_TOOL {
                        let text = mcp.lock().await.format_search_results(&args);
                        return (c, true, text, None);
                    }
                    if c.name == crate::mcp_client::MCP_CALL_TOOL {
                        let srv = args.get("server").and_then(|v| v.as_str()).unwrap_or("");
                        let tool = args.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                        let inner = args.get("arguments").cloned().unwrap_or(json!({}));
                        let out = mcp
                            .lock()
                            .await
                            .call_by_server_tool(srv, tool, &inner)
                            .await;
                        let mode = if ctx.build_mode {
                            "mcp-build"
                        } else {
                            "mcp-plan"
                        };
                        let audit_name = crate::mcp_client::expose_tool_name(srv, tool);
                        return match out {
                            Ok((ok, text)) => {
                                crate::audit::record(
                                    mode,
                                    &audit_name,
                                    if ok { "ok" } else { "error" },
                                    &inner,
                                );
                                (c, ok, text, None)
                            }
                            Err(e) => {
                                crate::audit::record(mode, &audit_name, "error", &inner);
                                (c, false, e, None)
                            }
                        };
                    }
                    let is_mcp = mcp.lock().await.is_mcp_tool(&c.name);
                    if is_mcp {
                        let out = mcp.lock().await.call_tool(&c.name, &args).await;
                        let mode = if ctx.build_mode {
                            "mcp-build"
                        } else {
                            "mcp-plan"
                        };
                        return match out {
                            Ok((ok, text)) => {
                                crate::audit::record(
                                    mode,
                                    &c.name,
                                    if ok { "ok" } else { "error" },
                                    &args,
                                );
                                (c, ok, text, None)
                            }
                            Err(e) => {
                                crate::audit::record(mode, &c.name, "error", &args);
                                (c, false, e, None)
                            }
                        };
                    }
                    let res = tools::dispatch(&ctx, &c.name, &args).await;
                    match res {
                        Ok(out) => (c, true, out.text, out.changed),
                        Err(e) => (c, false, e.0, None),
                    }
                });
            }
            while let Some(joined) = set.join_next().await {
                if let Ok(tuple) = joined {
                    results.push(tuple);
                }
            }
        }
        let mut declined_everything = false;
        if !need_confirm.is_empty() {
            let confirm_calls: Vec<ConfirmCall> = need_confirm
                .iter()
                .map(|c| ConfirmCall {
                    name: c.name.clone(),
                    args: serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({})),
                    summary: preview_of(c),
                })
                .collect();
            self.confirm_seq += 1;
            let confirm_id = self.confirm_seq;
            let _ = ev
                .send(AgentEvent::ConfirmRequired {
                    id: confirm_id,
                    calls: confirm_calls,
                })
                .await;
            let mut approved = self.auto_approve_turn;
            if !approved {
                if let Some(rx) = confirm_rx {
                    approved = loop {
                        tokio::select! {
                            decision = rx.recv() => {
                                let Some(decision) = decision else {
                                    break false;
                                };
                                if decision.id != confirm_id {
                                    continue;
                                }
                                if decision.always {
                                    self.auto_approve_turn = true;
                                }
                                break decision.approved;
                            }
                            _ = tokio::time::sleep(std::time::Duration::from_millis(200)) => {
                                if self.stop.load(Ordering::Relaxed) {
                                    break false;
                                }
                            }
                        }
                    };
                }
            }
            let _ = approved;
            if approved {
                for c in &need_confirm {
                    let args = serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({}));
                    if c.name == crate::mcp_client::MCP_CALL_TOOL {
                        let srv = args.get("server").and_then(|v| v.as_str()).unwrap_or("");
                        let tool = args.get("tool").and_then(|v| v.as_str()).unwrap_or("");
                        let inner = args.get("arguments").cloned().unwrap_or(json!({}));
                        let out = self
                            .mcp
                            .lock()
                            .await
                            .call_by_server_tool(srv, tool, &inner)
                            .await;
                        let mode = if ctx.build_mode {
                            "mcp-build"
                        } else {
                            "mcp-plan"
                        };
                        let audit_name = crate::mcp_client::expose_tool_name(srv, tool);
                        results.push(match out {
                            Ok((ok, text)) => {
                                crate::audit::record(
                                    mode,
                                    &audit_name,
                                    if ok { "ok" } else { "error" },
                                    &inner,
                                );
                                (c.clone(), ok, text, None)
                            }
                            Err(e) => {
                                crate::audit::record(mode, &audit_name, "error", &inner);
                                (c.clone(), false, e, None)
                            }
                        });
                        continue;
                    }
                    let is_mcp = self.mcp.lock().await.is_mcp_tool(&c.name);
                    if is_mcp {
                        let out = self.mcp.lock().await.call_tool(&c.name, &args).await;
                        let mode = if ctx.build_mode {
                            "mcp-build"
                        } else {
                            "mcp-plan"
                        };
                        results.push(match out {
                            Ok((ok, text)) => {
                                crate::audit::record(
                                    mode,
                                    &c.name,
                                    if ok { "ok" } else { "error" },
                                    &args,
                                );
                                (c.clone(), ok, text, None)
                            }
                            Err(e) => {
                                crate::audit::record(mode, &c.name, "error", &args);
                                (c.clone(), false, e, None)
                            }
                        });
                    } else {
                        let res = tools::dispatch(ctx, &c.name, &args).await;
                        results.push(match res {
                            Ok(out) => (c.clone(), true, out.text, out.changed),
                            Err(e) => (c.clone(), false, e.0, None),
                        });
                    }
                }
            } else {
                if safe_calls.is_empty() {
                    declined_everything = true;
                }
                for c in &need_confirm {
                    results.push((
                        c.clone(),
                        false,
                        "[declined by user — not executed]".into(),
                        None,
                    ));
                }
            }
        }
        let mut ordered: Vec<(ToolCallReq, bool, String, Option<String>)> = vec![];
        for c in calls {
            if let Some(pos) = results
                .iter()
                .position(|r| r.0.id == c.id && r.0.name == c.name)
            {
                ordered.push(results.remove(pos));
            }
        }
        let executed_any = !ordered.is_empty();
        self.messages.push(ChatMessage::assistant(
            assistant_text.to_string(),
            calls.to_vec(),
        ));
        let mut any_failed = false;
        let mut all_failed = executed_any;
        let mut changed = vec![];
        for (i, (c, ok, text, file)) in ordered.iter().enumerate() {
            if !ok {
                any_failed = true;
            } else {
                all_failed = false;
            }
            if let Some(f) = file {
                changed.push(f.clone());
            }
            let bounded: String = if text.len() > ctx.max_tool_result {
                let mut end = ctx.max_tool_result;
                while end > 0 && !text.is_char_boundary(end) {
                    end -= 1;
                }
                format!("{}\n…[truncated]", &text[..end])
            } else {
                text.clone()
            };
            let _ = ev.try_send(AgentEvent::ToolResult {
                id: i as u64,
                ok: *ok,
                name: c.name.clone(),
                result: crate::util::truncate(&bounded, 400),
            });
            self.messages.push(ChatMessage::tool(c.id.clone(), bounded));
        }
        if calls.iter().any(|c| c.name == "todo_write") {
            let items = self.todos.lock().unwrap().clone();
            let _ = ev.try_send(AgentEvent::Todos { items });
        }
        self.last_round_failed = if declined_everything {
            false
        } else {
            all_failed
        };
        if any_failed && !declined_everything {
            let first_fail = ordered
                .iter()
                .find(|r| !r.1)
                .map(|r| (r.0.name.clone(), r.2.clone()));
            if let Some((name, msg)) = first_fail {
                self.messages.push(ChatMessage::system(format!(
                    "Tool '{name}' FAILED or was BLOCKED: {}. Do not retry it as-is — state what you will do differently, then do that.",
                    crate::util::truncate(&msg, 300)
                )));
            }
        }
        if declined_everything {
            return BatchOutcome::Declined;
        }
        BatchOutcome::Executed { changed }
    }

    fn run_subagent_boxed(
        c: ToolCallReq,
        cfg: Config,
        stop: Arc<AtomicBool>,
        depth: u8,
        active: Arc<std::sync::atomic::AtomicUsize>,
    ) -> BoxedSubagent {
        Box::pin(Agent::run_subagent(c, cfg, stop, depth, active))
    }

    async fn run_subagent(
        c: ToolCallReq,
        cfg: Config,
        stop: Arc<AtomicBool>,
        depth: u8,
        active: Arc<std::sync::atomic::AtomicUsize>,
    ) -> (ToolCallReq, bool, String, Option<String>) {
        if depth >= 1 {
            return (c, false, "subagents cannot spawn subagents".into(), None);
        }
        let args: Value = serde_json::from_str(&c.arguments).unwrap_or(json!({}));
        let Some(prompt) = args
            .get("prompt")
            .and_then(|p| p.as_str())
            .map(|p| p.trim().to_string())
            .filter(|p| !p.is_empty())
        else {
            return (
                c,
                false,
                "spawn_agent requires a non-empty 'prompt' argument".into(),
                None,
            );
        };
        if active.fetch_add(1, Ordering::SeqCst) >= MAX_SUBAGENTS {
            active.fetch_sub(1, Ordering::SeqCst);
            return (
                c,
                false,
                format!("too many concurrent subagents (max {MAX_SUBAGENTS})"),
                None,
            );
        }
        let mut child = Agent::new(cfg);
        child.depth = depth + 1;
        child.stop = stop;
        child.build_mode = false;
        if let Some(m) = args.get("model").and_then(|m| m.as_str()) {
            let _ = child.set_model(m);
        }
        if let Some(mi) = args.get("max_iterations").and_then(|m| m.as_u64()) {
            child.cfg.max_iterations = mi.clamp(1, 50) as u32;
        }
        let title: String = prompt.chars().take(60).collect();
        child.new_session(Some(&format!("subagent-{}", c.id)), &title);
        let (tx, mut rx) = mpsc::channel(64);
        let out = Arc::new(std::sync::Mutex::new((false, String::new())));
        let sink = out.clone();
        let drain = tokio::spawn(async move {
            while let Some(ev) = rx.recv().await {
                match ev {
                    AgentEvent::TurnEnd { ok, reply } => *sink.lock().unwrap() = (ok, reply),
                    AgentEvent::Fatal { message } => {
                        let mut g = sink.lock().unwrap();
                        g.0 = false;
                        if g.1.is_empty() {
                            g.1 = message;
                        }
                    }
                    _ => {}
                }
            }
        });
        let _ = child.run_turn(&prompt, tx, None).await;
        let _ = drain.await;
        active.fetch_sub(1, Ordering::SeqCst);
        let (ok, mut reply) = out.lock().unwrap().clone();
        if reply.trim().is_empty() {
            reply = format!("[subagent ended without a reply (ok={ok})]");
        } else if !ok {
            reply = format!("[subagent finished with errors] {reply}");
        }
        (c, true, reply, None)
    }

    async fn compact_history(&mut self, ev: &mpsc::Sender<AgentEvent>) {
        for m in self.messages.iter_mut() {
            if m.role == Role::Tool && m.content.len() > 400 {
                let head: String = m.content.chars().take(250).collect();
                m.content = format!("{head}\n…[compacted tool result]");
            }
        }
        let window = self.provider.window(&self.cfg);
        let budget = (window as f64 * 0.5) as u64;
        while Self::est_messages(&self.messages) > budget && self.messages.len() > 6 {
            self.messages.drain(0..self.messages.len() / 4);
        }
        let _ = ev.try_send(AgentEvent::Notice {
            level: Level::Info,
            message: "context compacted (old tool results → snippets, oldest messages dropped)"
                .into(),
        });
    }

    pub fn set_extra_system(&mut self, system: Option<String>) {
        self.extra_system = system.filter(|s| !s.trim().is_empty());
    }

    pub fn set_tools_enabled(&mut self, enabled: bool) {
        self.tools_enabled = enabled;
    }

    pub fn set_stateless(&mut self, stateless: bool) {
        self.stateless = stateless;
        if stateless {
            self.conv_id = None;
            self.messages.clear();
            self.session_skills.clear();
            self.todos.lock().unwrap().clear();
        }
    }

    pub fn set_model(&mut self, model: &str) -> Result<(), String> {
        let name = self.cfg.backend.clone();
        if let Some(prof) = self.cfg.backends.get_mut(&name) {
            prof.model = model.to_string();
            self.provider = Provider::from_config(&self.cfg);
            Ok(())
        } else {
            Err("no active profile".into())
        }
    }

    pub fn switch_backend(&mut self, name: &str) -> Result<(), String> {
        if !self.cfg.backends.contains_key(name) {
            return Err(format!("unknown backend '{name}'"));
        }
        self.cfg.backend = name.to_string();
        self.provider = Provider::from_config(&self.cfg);
        Ok(())
    }

    pub fn upsert_backend(
        &mut self,
        name: &str,
        profile: crate::config::BackendProfile,
    ) -> Result<(), String> {
        let was_active = self.cfg.backend == name;
        self.cfg.upsert_backend(name, profile);
        if was_active {
            self.switch_backend(name)?;
        }
        self.cfg
            .save()
            .map_err(|e| format!("could not save config: {e}"))
    }

    pub fn remove_backend(&mut self, name: &str) -> Result<(), String> {
        self.cfg.remove_backend(name)?;
        let active = self.cfg.backend.clone();
        self.switch_backend(&active)?;
        self.cfg
            .save()
            .map_err(|e| format!("could not save config: {e}"))
    }
}

async fn until_stopped(stop: &Arc<AtomicBool>) {
    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    }
}

fn preview_of(c: &ToolCallReq) -> String {
    let short: String = c.arguments.chars().take(80).collect();
    format!("{}({})", c.name, short)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_identity_reports_tuiai_version_mode_and_tools() {
        let cfg = Config {
            backend: "ollama".into(),
            ..Default::default()
        };
        let mut agent = Agent::new(cfg);
        agent.tools_enabled = true;
        agent.build_mode = false;
        let id = agent.runtime_identity();
        assert!(id.contains(&format!("TuiAi v{}", env!("CARGO_PKG_VERSION"))));
        assert!(id.contains("PLAN (read-only)"));
        assert!(id.contains("read_file"));
        assert!(id.contains("outbound MCP client"));

        agent.build_mode = true;
        let build_id = agent.runtime_identity();
        assert!(build_id.contains("BUILD (writes allowed, confirm-gated)"));
        assert!(build_id.contains("write_file"));

        agent.tools_enabled = false;
        let sys = agent.system_messages();
        assert_eq!(sys.len(), 1);
        assert!(sys[0].content.contains("Tools: disabled for this turn."));
        assert!(!sys[0].content.contains("WORKING WITH TOOLS"));

        let mut cfg_paused = Config {
            mcp_auto_connect: false,
            ..Default::default()
        };
        cfg_paused
            .mcp_servers
            .insert("s".into(), crate::config::McpServerConfig::default());
        let agent_paused = Agent::new(cfg_paused);
        assert!(!agent_paused.mcp_active);
        assert!(agent_paused
            .runtime_identity()
            .contains("External MCP: paused (/mcp on to attach)."));
    }
}
