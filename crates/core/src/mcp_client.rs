use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT, CONTENT_TYPE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{oneshot, Mutex};
use tokio::task::JoinHandle;

use crate::backend::sse::{sse_data, LineBuffer};
use crate::backend::ToolDef;
use crate::config::{expand_env_vars, validate_mcp_url, Config, McpServerConfig, McpTransport};

pub const PROTOCOL_VERSION: &str = "2024-11-05";
pub const MCP_SEARCH_TOOL: &str = "mcp_search";
pub const MCP_CALL_TOOL: &str = "mcp_call";
pub const DEFAULT_LOCAL_MAX_TOOLS: usize = 10;
pub const DEFAULT_CLOUD_MAX_TOOLS: usize = 24;
const MAX_TOOL_NAME_LEN: usize = 64;
const MAX_TOOL_PAGES: usize = 50;
const MIN_ROUTE_SCORE: f64 = 1.5;
const SESSION_EXPIRED_MARKER: &str = "__tuiai_mcp_session_expired__";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct McpToolInfo {
    pub exposed_name: String,
    pub original_name: String,
    pub description: String,
    pub parameters: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct McpCatalog {
    #[serde(default)]
    pub servers: BTreeMap<String, Vec<McpToolInfo>>,
}

impl McpCatalog {
    pub fn path() -> PathBuf {
        crate::config::config_dir().join("mcp-catalog.json")
    }

    pub fn load() -> Self {
        let Ok(text) = std::fs::read_to_string(Self::path()) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self) {
        let path = Self::path();
        crate::config::Config::ensure_dir();
        let Ok(text) = serde_json::to_string(self) else {
            return;
        };
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, text).is_ok() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::rename(&tmp, &path);
        }
    }

    pub fn update_server(name: &str, tools: &[McpToolInfo]) {
        let mut cat = Self::load();
        cat.servers.insert(name.to_string(), tools.to_vec());
        cat.save();
    }

    pub fn remove_server(name: &str) {
        let mut cat = Self::load();
        if cat.servers.remove(name).is_some() {
            cat.save();
        }
    }
}

#[derive(Debug, Clone)]
pub struct McpSearchHit {
    pub server: String,
    pub tool: String,
    pub exposed_name: String,
    pub description: String,
    pub parameters: Value,
    pub score: f64,
}

#[derive(Debug, Clone)]
pub struct McpServerStatus {
    pub name: String,
    pub transport: McpTransport,
    pub enabled: bool,
    pub connected: bool,
    pub target: String,
    pub tool_count: usize,
    pub trusted: bool,
    pub server_info: Option<String>,
    pub last_error: Option<String>,
}

enum TransportInner {
    Stdio(StdioTransport),
    StreamableHttp(StreamableHttpTransport),
    Sse(SseTransport),
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<Result<Value, String>>>>>;

struct StdioTransport {
    stdin: Arc<Mutex<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    pending: PendingMap,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<Vec<String>>>,
    reader_task: JoinHandle<()>,
    stderr_task: JoinHandle<()>,
    timeout: Duration,
}

impl StdioTransport {
    async fn spawn(cfg: &McpServerConfig, timeout: Duration) -> Result<Self, String> {
        let mut cmd = Command::new(&cfg.command);
        cmd.args(&cfg.args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (k, v) in &cfg.env {
            let expanded = expand_env_vars(v)?;
            cmd.env(k, expanded);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn '{}': {e}", cfg.command))?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| "failed to open child stdin".to_string())?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| "failed to open child stdout".to_string())?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| "failed to open child stderr".to_string())?;

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let stderr_tail: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        let stderr_buf = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut buf = stderr_buf.lock().await;
                if buf.len() >= 12 {
                    buf.remove(0);
                }
                buf.push(line);
            }
        });

        let pending_r = pending.clone();
        let closed_r = closed.clone();
        let stderr_r = stderr_tail.clone();
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
                    continue;
                };
                deliver_rpc_message(&pending_r, msg).await;
            }
            closed_r.store(true, Ordering::SeqCst);
            let tail = stderr_r.lock().await.join(" | ");
            let reason = if tail.is_empty() {
                "stdio MCP server closed stdout".to_string()
            } else {
                format!("stdio MCP server closed stdout ({tail})")
            };
            fail_all_pending(&pending_r, &reason).await;
        });

        Ok(StdioTransport {
            stdin: Arc::new(Mutex::new(stdin)),
            child: Arc::new(Mutex::new(child)),
            pending,
            next_id: AtomicU64::new(1),
            closed,
            stderr_tail,
            reader_task,
            stderr_task,
            timeout,
        })
    }

    async fn write_line(&self, msg: &Value) -> Result<(), String> {
        let mut line = serde_json::to_string(msg).map_err(|e| e.to_string())?;
        line.push('\n');
        let mut stdin = self.stdin.lock().await;
        stdin
            .write_all(line.as_bytes())
            .await
            .map_err(|e| self.format_io_err("write", e).to_string())?;
        stdin
            .flush()
            .await
            .map_err(|e| self.format_io_err("flush", e).to_string())
    }

    fn format_io_err(&self, op: &str, e: std::io::Error) -> String {
        format!("stdio {op} failed: {e}")
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        if self.closed.load(Ordering::SeqCst) {
            let tail = self.stderr_tail.lock().await.join(" | ");
            return Err(if tail.is_empty() {
                "stdio MCP server is closed".into()
            } else {
                format!("stdio MCP server is closed ({tail})")
            });
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let msg = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(e) = self.write_line(&msg).await {
            self.pending.lock().await.remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("stdio MCP response channel closed".into()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!(
                    "MCP stdio request '{method}' timed out after {}s",
                    self.timeout.as_secs()
                ))
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("stdio MCP server is closed".into());
        }
        let msg = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_line(&msg).await
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.reader_task.abort();
        self.stderr_task.abort();
        let mut child = self.child.lock().await;
        let _ = child.kill().await;
        fail_all_pending(&self.pending, "stdio MCP client closed").await;
    }
}

struct StreamableHttpTransport {
    url: reqwest::Url,
    headers: HeaderMap,
    client: reqwest::Client,
    session_id: Arc<Mutex<Option<String>>>,
    next_id: AtomicU64,
    timeout: Duration,
}

impl StreamableHttpTransport {
    fn new(cfg: &McpServerConfig, verify_tls: bool, timeout: Duration) -> Result<Self, String> {
        let url = validate_mcp_url(&cfg.url)?;
        let headers = build_headers(&cfg.headers)?;
        let client = build_http_client(verify_tls, timeout)?;
        Ok(StreamableHttpTransport {
            url,
            headers,
            client,
            session_id: Arc::new(Mutex::new(None)),
            next_id: AtomicU64::new(1),
            timeout,
        })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let had_session = {
            let sid = self.session_id.lock().await;
            sid.clone()
        };
        let mut req = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .json(&body);
        if let Some(sid) = &had_session {
            req = req.header("Mcp-Session-Id", sid.as_str());
        }
        let resp = tokio::time::timeout(self.timeout, req.send())
            .await
            .map_err(|_| {
                format!(
                    "MCP HTTP request '{method}' timed out after {}s",
                    self.timeout.as_secs()
                )
            })?
            .map_err(|e| format!("MCP HTTP request '{method}' failed: {e}"))?;

        let status = resp.status();
        if status.as_u16() == 404 && had_session.is_some() {
            *self.session_id.lock().await = None;
            return Err(SESSION_EXPIRED_MARKER.into());
        }
        if let Some(new_sid) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        {
            *self.session_id.lock().await = Some(new_sid);
        }
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "MCP HTTP '{method}' returned {status}: {}",
                truncate_str(&text, 300)
            ));
        }

        let ct = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();

        if ct.contains("text/event-stream") {
            let mut stream = resp.bytes_stream();
            let mut lb = LineBuffer::default();
            let mut event_data: Vec<String> = Vec::new();
            let deadline = tokio::time::Instant::now() + self.timeout;
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(format!(
                        "MCP HTTP SSE response for '{method}' timed out after {}s",
                        self.timeout.as_secs()
                    ));
                }
                match tokio::time::timeout(remaining, stream.next()).await {
                    Ok(Some(Ok(chunk))) => {
                        for line in lb.push(&chunk) {
                            if line.is_empty() {
                                if let Some(res) = extract_sse_rpc_response(&event_data, id) {
                                    return res;
                                }
                                event_data.clear();
                            } else if let Some(d) = sse_data(&line) {
                                event_data.push(d.to_string());
                            }
                        }
                    }
                    Ok(Some(Err(e))) => {
                        return Err(format!("MCP HTTP SSE stream error: {e}"));
                    }
                    Ok(None) => {
                        if let Some(res) = extract_sse_rpc_response(&event_data, id) {
                            return res;
                        }
                        return Err(format!(
                            "MCP HTTP SSE stream ended without response for id {id}"
                        ));
                    }
                    Err(_) => {
                        return Err(format!(
                            "MCP HTTP SSE response for '{method}' timed out after {}s",
                            self.timeout.as_secs()
                        ));
                    }
                }
            }
        } else {
            let val: Value = tokio::time::timeout(self.timeout, resp.json())
                .await
                .map_err(|_| {
                    format!(
                        "MCP HTTP body read for '{method}' timed out after {}s",
                        self.timeout.as_secs()
                    )
                })?
                .map_err(|e| format!("MCP HTTP invalid JSON for '{method}': {e}"))?;
            unwrap_rpc_value(val)
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let sid = self.session_id.lock().await.clone();
        let mut req = self
            .client
            .post(self.url.clone())
            .headers(self.headers.clone())
            .header(ACCEPT, "application/json, text/event-stream")
            .header(CONTENT_TYPE, "application/json")
            .json(&body);
        if let Some(sid) = sid {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = tokio::time::timeout(self.timeout, req.send())
            .await
            .map_err(|_| format!("MCP HTTP notify '{method}' timed out"))?
            .map_err(|e| format!("MCP HTTP notify '{method}' failed: {e}"))?;
        let status = resp.status();
        if status.as_u16() == 404 {
            *self.session_id.lock().await = None;
            return Err(SESSION_EXPIRED_MARKER.into());
        }
        if !status.is_success() {
            return Err(format!("MCP HTTP notify '{method}' returned {status}"));
        }
        Ok(())
    }

    async fn close(&self) {
        let sid = self.session_id.lock().await.take();
        if let Some(sid) = sid {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                self.client
                    .delete(self.url.clone())
                    .headers(self.headers.clone())
                    .header("Mcp-Session-Id", sid)
                    .send(),
            )
            .await;
        }
    }
}

struct SseTransport {
    endpoint: reqwest::Url,
    headers: HeaderMap,
    client: reqwest::Client,
    pending: PendingMap,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    reader_task: JoinHandle<()>,
    timeout: Duration,
}

impl SseTransport {
    async fn connect(
        cfg: &McpServerConfig,
        verify_tls: bool,
        timeout: Duration,
    ) -> Result<Self, String> {
        let base_url = validate_mcp_url(&cfg.url)?;
        let headers = build_headers(&cfg.headers)?;
        let client = build_http_client(verify_tls, timeout)?;

        let resp = tokio::time::timeout(
            timeout,
            client
                .get(base_url.clone())
                .headers(headers.clone())
                .header(ACCEPT, "text/event-stream")
                .send(),
        )
        .await
        .map_err(|_| format!("MCP SSE connect timed out after {}s", timeout.as_secs()))?
        .map_err(|e| format!("MCP SSE connect failed: {e}"))?;

        if !resp.status().is_success() {
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "MCP SSE connect returned {status}: {}",
                truncate_str(&text, 300)
            ));
        }

        let mut stream = resp.bytes_stream();
        let mut lb = LineBuffer::default();
        let mut current_event = String::new();
        let mut event_data: Vec<String> = Vec::new();
        let deadline = tokio::time::Instant::now() + timeout;

        let endpoint_raw = loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "MCP SSE server did not send 'endpoint' event within {}s",
                    timeout.as_secs()
                ));
            }
            match tokio::time::timeout(remaining, stream.next()).await {
                Ok(Some(Ok(chunk))) => {
                    let mut found: Option<String> = None;
                    for line in lb.push(&chunk) {
                        if line.is_empty() {
                            if current_event == "endpoint" && !event_data.is_empty() {
                                found = Some(event_data.join("\n").trim().to_string());
                                break;
                            }
                            current_event.clear();
                            event_data.clear();
                        } else if let Some(ev) = line.strip_prefix("event:") {
                            current_event = ev.trim().to_string();
                        } else if let Some(d) = sse_data(&line) {
                            event_data.push(d.to_string());
                        }
                    }
                    if let Some(ep) = found {
                        break ep;
                    }
                }
                Ok(Some(Err(e))) => return Err(format!("MCP SSE stream error: {e}")),
                Ok(None) => {
                    return Err("MCP SSE stream closed before sending 'endpoint' event".into())
                }
                Err(_) => {
                    return Err(format!(
                        "MCP SSE server did not send 'endpoint' event within {}s",
                        timeout.as_secs()
                    ))
                }
            }
        };

        let endpoint = base_url
            .join(&endpoint_raw)
            .map_err(|e| format!("invalid SSE endpoint '{endpoint_raw}': {e}"))?;
        if !same_origin(&base_url, &endpoint) {
            return Err(format!(
                "MCP SSE endpoint origin mismatch: '{}' vs '{}'",
                endpoint.origin().ascii_serialization(),
                base_url.origin().ascii_serialization()
            ));
        }

        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let closed = Arc::new(AtomicBool::new(false));
        let pending_r = pending.clone();
        let closed_r = closed.clone();

        let reader_task = tokio::spawn(async move {
            let mut cur_ev = String::new();
            let mut data_lines: Vec<String> = Vec::new();
            while let Some(item) = stream.next().await {
                let Ok(chunk) = item else { break };
                for line in lb.push(&chunk) {
                    if line.is_empty() {
                        if (cur_ev.is_empty() || cur_ev == "message") && !data_lines.is_empty() {
                            let joined = data_lines.join("\n");
                            if let Ok(msg) = serde_json::from_str::<Value>(&joined) {
                                deliver_rpc_message(&pending_r, msg).await;
                            }
                        }
                        cur_ev.clear();
                        data_lines.clear();
                    } else if let Some(ev) = line.strip_prefix("event:") {
                        cur_ev = ev.trim().to_string();
                    } else if let Some(d) = sse_data(&line) {
                        data_lines.push(d.to_string());
                    }
                }
            }
            closed_r.store(true, Ordering::SeqCst);
            fail_all_pending(&pending_r, "MCP SSE stream closed").await;
        });

        Ok(SseTransport {
            endpoint,
            headers,
            client,
            pending,
            next_id: AtomicU64::new(1),
            closed,
            reader_task,
            timeout,
        })
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("MCP SSE stream is closed".into());
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);
        let body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        let resp = match tokio::time::timeout(
            self.timeout,
            self.client
                .post(self.endpoint.clone())
                .headers(self.headers.clone())
                .header(CONTENT_TYPE, "application/json")
                .json(&body)
                .send(),
        )
        .await
        {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                self.pending.lock().await.remove(&id);
                return Err(format!("MCP SSE POST '{method}' failed: {e}"));
            }
            Err(_) => {
                self.pending.lock().await.remove(&id);
                return Err(format!(
                    "MCP SSE POST '{method}' timed out after {}s",
                    self.timeout.as_secs()
                ));
            }
        };
        if !resp.status().is_success() {
            self.pending.lock().await.remove(&id);
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            return Err(format!(
                "MCP SSE POST '{method}' returned {status}: {}",
                truncate_str(&text, 300)
            ));
        }
        let ct = resp
            .headers()
            .get(CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_lowercase();
        if ct.contains("application/json") {
            let text = resp.text().await.unwrap_or_default();
            if !text.trim().is_empty() {
                if let Ok(val) = serde_json::from_str::<Value>(&text) {
                    if val.get("result").is_some() || val.get("error").is_some() {
                        self.pending.lock().await.remove(&id);
                        return unwrap_rpc_value(val);
                    }
                }
            }
        }
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("MCP SSE response channel closed".into()),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(format!(
                    "MCP SSE response for '{method}' timed out after {}s",
                    self.timeout.as_secs()
                ))
            }
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        if self.closed.load(Ordering::SeqCst) {
            return Err("MCP SSE stream is closed".into());
        }
        let body = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        let resp = tokio::time::timeout(
            self.timeout,
            self.client
                .post(self.endpoint.clone())
                .headers(self.headers.clone())
                .header(CONTENT_TYPE, "application/json")
                .json(&body)
                .send(),
        )
        .await
        .map_err(|_| format!("MCP SSE notify '{method}' timed out"))?
        .map_err(|e| format!("MCP SSE notify '{method}' failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!(
                "MCP SSE notify '{method}' returned {}",
                resp.status()
            ));
        }
        Ok(())
    }

    async fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.reader_task.abort();
        fail_all_pending(&self.pending, "MCP SSE client closed").await;
    }
}

pub struct McpClient {
    pub name: String,
    pub transport: McpTransport,
    pub server_info: Option<String>,
    pub tools: Vec<McpToolInfo>,
    inner: TransportInner,
}

impl McpClient {
    pub async fn connect(
        name: &str,
        cfg: &McpServerConfig,
        verify_tls: bool,
    ) -> Result<Self, String> {
        cfg.validate(name)?;
        let transport = cfg.effective_transport();
        let timeout = Duration::from_secs(cfg.timeout_secs.max(5));
        let inner = match transport {
            McpTransport::Stdio => {
                TransportInner::Stdio(StdioTransport::spawn(cfg, timeout).await?)
            }
            McpTransport::StreamableHttp => TransportInner::StreamableHttp(
                StreamableHttpTransport::new(cfg, verify_tls, timeout)?,
            ),
            McpTransport::Sse => {
                TransportInner::Sse(SseTransport::connect(cfg, verify_tls, timeout).await?)
            }
        };

        let mut client = McpClient {
            name: name.to_string(),
            transport,
            server_info: None,
            tools: Vec::new(),
            inner,
        };

        let init = match client
            .request(
                "initialize",
                json!({
                    "protocolVersion": PROTOCOL_VERSION,
                    "capabilities": {},
                    "clientInfo": {
                        "name": "tuiai",
                        "version": env!("CARGO_PKG_VERSION"),
                    }
                }),
            )
            .await
        {
            Ok(v) => v,
            Err(e) => {
                client.close().await;
                return Err(e);
            }
        };

        if let Some(info) = init.get("serverInfo") {
            let sname = info
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("unknown");
            let sver = info.get("version").and_then(|v| v.as_str()).unwrap_or("");
            client.server_info = Some(if sver.is_empty() {
                sname.to_string()
            } else {
                format!("{sname} {sver}")
            });
        }

        let _ = client.notify("notifications/initialized", json!({})).await;

        let tools = match client.list_all_tools(cfg).await {
            Ok(t) => t,
            Err(e) => {
                client.close().await;
                return Err(e);
            }
        };
        client.tools = tools;
        Ok(client)
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value, String> {
        match &self.inner {
            TransportInner::Stdio(t) => t.request(method, params).await,
            TransportInner::StreamableHttp(t) => t.request(method, params).await,
            TransportInner::Sse(t) => t.request(method, params).await,
        }
    }

    async fn notify(&self, method: &str, params: Value) -> Result<(), String> {
        match &self.inner {
            TransportInner::Stdio(t) => t.notify(method, params).await,
            TransportInner::StreamableHttp(t) => t.notify(method, params).await,
            TransportInner::Sse(t) => t.notify(method, params).await,
        }
    }

    async fn list_all_tools(&self, cfg: &McpServerConfig) -> Result<Vec<McpToolInfo>, String> {
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_TOOL_PAGES {
            let params = match &cursor {
                Some(c) => json!({ "cursor": c }),
                None => json!({}),
            };
            let res = self.request("tools/list", params).await?;
            if let Some(items) = res.get("tools").and_then(|v| v.as_array()) {
                for item in items {
                    let Some(orig_name) = item.get("name").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    if orig_name.is_empty() || !cfg.is_tool_allowed(orig_name) {
                        continue;
                    }
                    let desc = item
                        .get("description")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let raw_schema = item
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    out.push(McpToolInfo {
                        exposed_name: expose_tool_name(&self.name, orig_name),
                        original_name: orig_name.to_string(),
                        description: if desc.is_empty() {
                            format!("[MCP:{}:{}]", self.name, orig_name)
                        } else {
                            format!("[MCP:{}] {desc}", self.name)
                        },
                        parameters: normalize_tool_schema(raw_schema),
                    });
                }
            }
            match res.get("nextCursor").and_then(|v| v.as_str()) {
                Some(next) if !next.is_empty() => cursor = Some(next.to_string()),
                _ => break,
            }
        }
        Ok(out)
    }

    pub async fn ping(&self) -> Result<(), String> {
        let _ = self.request("ping", json!({})).await?;
        Ok(())
    }

    pub async fn call_tool(
        &self,
        original_name: &str,
        args: &Value,
        max_chars: usize,
    ) -> Result<(bool, String), String> {
        let res = self
            .request(
                "tools/call",
                json!({
                    "name": original_name,
                    "arguments": if args.is_null() { json!({}) } else { args.clone() },
                }),
            )
            .await?;
        Ok(format_tool_result(&res, max_chars))
    }

    pub async fn close(&self) {
        match &self.inner {
            TransportInner::Stdio(t) => t.close().await,
            TransportInner::StreamableHttp(t) => t.close().await,
            TransportInner::Sse(t) => t.close().await,
        }
    }
}

pub struct McpManager {
    configs: BTreeMap<String, McpServerConfig>,
    verify_tls: bool,
    max_tool_result: usize,
    clients: HashMap<String, McpClient>,
    catalog: BTreeMap<String, Vec<McpToolInfo>>,
    tool_map: HashMap<String, (String, String)>,
    last_errors: HashMap<String, String>,
    failed_once: HashSet<String>,
    use_disk_cache: bool,
}

impl McpManager {
    pub fn new(cfg: &Config) -> Self {
        let use_disk_cache = true;
        let mut catalog = McpCatalog::load().servers;
        catalog.retain(|name, _| cfg.mcp_servers.get(name).is_some_and(|c| c.enabled));
        let mut mgr = McpManager {
            configs: cfg.mcp_servers.clone(),
            verify_tls: cfg.verify_tls,
            max_tool_result: cfg.max_tool_result,
            clients: HashMap::new(),
            catalog,
            tool_map: HashMap::new(),
            last_errors: HashMap::new(),
            failed_once: HashSet::new(),
            use_disk_cache,
        };
        mgr.rebuild_tool_map();
        mgr
    }

    pub fn new_in_memory(cfg: &Config) -> Self {
        let mut mgr = McpManager {
            configs: cfg.mcp_servers.clone(),
            verify_tls: cfg.verify_tls,
            max_tool_result: cfg.max_tool_result,
            clients: HashMap::new(),
            catalog: BTreeMap::new(),
            tool_map: HashMap::new(),
            last_errors: HashMap::new(),
            failed_once: HashSet::new(),
            use_disk_cache: false,
        };
        mgr.rebuild_tool_map();
        mgr
    }

    pub fn has_enabled_servers(&self) -> bool {
        self.configs.values().any(|c| c.enabled)
    }

    pub fn effective_max_tools(cfg: &Config, is_local: bool) -> usize {
        if cfg.mcp_max_tools > 0 {
            cfg.mcp_max_tools.clamp(1, 64)
        } else if is_local {
            DEFAULT_LOCAL_MAX_TOOLS
        } else {
            DEFAULT_CLOUD_MAX_TOOLS
        }
    }

    pub fn catalog_counts(&self) -> (usize, usize) {
        let servers = self
            .configs
            .iter()
            .filter(|(_, c)| c.enabled)
            .count();
        let tools: usize = self
            .configs
            .iter()
            .filter(|(_, c)| c.enabled)
            .map(|(n, _)| self.catalog.get(n).map(|v| v.len()).unwrap_or(0))
            .sum();
        (servers, tools)
    }

    pub async fn sync_config(&mut self, cfg: &Config) {
        let old = std::mem::replace(&mut self.configs, cfg.mcp_servers.clone());
        let tls_changed = self.verify_tls != cfg.verify_tls;
        self.verify_tls = cfg.verify_tls;
        self.max_tool_result = cfg.max_tool_result;

        let mut to_drop = Vec::new();
        for name in self.clients.keys() {
            let keep = match (old.get(name), self.configs.get(name)) {
                (Some(a), Some(b)) if b.enabled && !tls_changed => {
                    serde_json::to_value(a).ok() == serde_json::to_value(b).ok()
                }
                _ => false,
            };
            if !keep {
                to_drop.push(name.clone());
            }
        }
        for name in to_drop {
            if let Some(c) = self.clients.remove(&name) {
                c.close().await;
            }
            self.failed_once.remove(&name);
            self.last_errors.remove(&name);
        }
        self.catalog.retain(|name, _| {
            self.configs
                .get(name)
                .is_some_and(|c| c.enabled)
        });
        if self.use_disk_cache {
            let disk = McpCatalog::load().servers;
            for (name, scfg) in &self.configs {
                if scfg.enabled && !self.catalog.contains_key(name) {
                    if let Some(tools) = disk.get(name) {
                        self.catalog.insert(name.clone(), tools.clone());
                    }
                }
            }
        }
        self.rebuild_tool_map();
    }

    /// Ensure enabled servers have a catalog entry (loaded from disk cache first;
    /// only connects to servers missing from the cache).
    pub async fn ensure_catalog(&mut self) -> Vec<String> {
        let mut warnings = Vec::new();
        let names: Vec<String> = self
            .configs
            .iter()
            .filter(|(n, c)| c.enabled && !self.catalog.contains_key(*n))
            .map(|(n, _)| n.clone())
            .collect();

        for name in names {
            if self.failed_once.contains(&name) {
                continue;
            }
            if let Err(e) = self.connect_and_index(&name).await {
                warnings.push(format!("MCP '{name}' unavailable: {e}"));
            }
        }
        self.rebuild_tool_map();
        warnings
    }

    /// Force-reconnect every enabled server and refresh the cached tool catalog.
    pub async fn refresh_catalog(&mut self) -> (usize, Vec<String>) {
        let mut warnings = Vec::new();
        let names: Vec<String> = self
            .configs
            .iter()
            .filter(|(_, c)| c.enabled)
            .map(|(n, _)| n.clone())
            .collect();
        for name in names {
            if let Some(old) = self.clients.remove(&name) {
                old.close().await;
            }
            self.failed_once.remove(&name);
            if let Err(e) = self.connect_and_index(&name).await {
                warnings.push(format!("MCP '{name}' unavailable: {e}"));
            }
        }
        self.rebuild_tool_map();
        let (_, total) = self.catalog_counts();
        (total, warnings)
    }

    async fn connect_and_index(&mut self, name: &str) -> Result<(), String> {
        let scfg = self
            .configs
            .get(name)
            .cloned()
            .ok_or_else(|| format!("unknown MCP server '{name}'"))?;
        match McpClient::connect(name, &scfg, self.verify_tls).await {
            Ok(client) => {
                self.last_errors.remove(name);
                self.failed_once.remove(name);
                self.catalog.insert(name.to_string(), client.tools.clone());
                if self.use_disk_cache {
                    McpCatalog::update_server(name, &client.tools);
                }
                self.clients.insert(name.to_string(), client);
                self.rebuild_tool_map();
                Ok(())
            }
            Err(e) => {
                self.failed_once.insert(name.to_string());
                self.last_errors.insert(name.to_string(), e.clone());
                Err(e)
            }
        }
    }

    /// Smart on-demand routing: returns the 2 tiny meta-tools (`mcp_search`, `mcp_call`)
    /// plus only the top `limit` catalog tools matching `prompt`.
    pub async fn route_tools_for_prompt(
        &mut self,
        prompt: &str,
        limit: usize,
    ) -> (Vec<ToolDef>, Vec<String>) {
        let warnings = self.ensure_catalog().await;
        let mut defs = meta_tool_defs();
        let hits = self.search_catalog(prompt, None, limit.clamp(1, 64), MIN_ROUTE_SCORE);
        for hit in hits {
            defs.push(ToolDef {
                name: hit.exposed_name,
                description: hit.description,
                parameters: hit.parameters,
            });
        }
        (defs, warnings)
    }

    /// Search cached catalog tools across enabled servers using IDF-weighted token matching.
    pub fn search_catalog(
        &self,
        query: &str,
        server_filter: Option<&str>,
        limit: usize,
        min_score: f64,
    ) -> Vec<McpSearchHit> {
        let q_tokens = tokenize_keywords(query);
        if q_tokens.is_empty() && server_filter.is_none() {
            return Vec::new();
        }
        let q_lower = query.trim().to_lowercase();
        let filter_lower = server_filter
            .map(|s| s.trim().to_lowercase())
            .filter(|s| !s.is_empty());

        // Collect allowed catalog entries.
        let mut docs: Vec<(&str, &McpToolInfo, Vec<String>, Vec<String>, Vec<String>)> =
            Vec::new();
        for (srv, scfg) in &self.configs {
            if !scfg.enabled {
                continue;
            }
            if let Some(f) = &filter_lower {
                if srv.to_lowercase() != *f && !srv.to_lowercase().contains(f.as_str()) {
                    continue;
                }
            }
            let Some(tools) = self.catalog.get(srv) else {
                continue;
            };
            for t in tools {
                if !scfg.is_tool_allowed(&t.original_name) {
                    continue;
                }
                let srv_toks = tokenize_keywords(srv);
                let name_toks = tokenize_keywords(&t.original_name);
                let desc_toks = tokenize_keywords(&t.description);
                docs.push((srv.as_str(), t, srv_toks, name_toks, desc_toks));
            }
        }
        if docs.is_empty() {
            return Vec::new();
        }

        // Document frequency per query token for IDF weighting.
        let n_docs = docs.len() as f64;
        let idfs: Vec<f64> = q_tokens
            .iter()
            .map(|qt| {
                let df = docs
                    .iter()
                    .filter(|(_, _, st, nt, dt)| {
                        tok_matches(qt, st) || tok_matches(qt, nt) || tok_matches(qt, dt)
                    })
                    .count() as f64;
                ((n_docs - df + 0.5) / (df + 0.5) + 1.0).ln().max(0.1)
            })
            .collect();

        let mut scored: Vec<McpSearchHit> = Vec::new();
        for (srv, t, srv_toks, name_toks, desc_toks) in docs {
            let mut score = 0.0;
            if !q_lower.is_empty()
                && (t.original_name.to_lowercase() == q_lower
                    || t.exposed_name.to_lowercase() == q_lower)
            {
                score += 50.0;
            }
            if q_tokens.is_empty() && filter_lower.is_some() {
                score = 2.0;
            } else {
                for (qt, idf) in q_tokens.iter().zip(idfs.iter()) {
                    if srv_toks.iter().any(|s| s == qt) {
                        score += 3.0 * idf;
                    } else if srv_toks.iter().any(|s| s.starts_with(qt.as_str())) {
                        score += 1.5 * idf;
                    }
                    if name_toks.iter().any(|s| s == qt) {
                        score += 3.5 * idf;
                    } else if qt.len() >= 3 && name_toks.iter().any(|s| s.starts_with(qt.as_str()))
                    {
                        score += 1.8 * idf;
                    }
                    if desc_toks.iter().any(|s| s == qt) {
                        score += 1.2 * idf;
                    } else if qt.len() >= 4 && desc_toks.iter().any(|s| s.starts_with(qt.as_str()))
                    {
                        score += 0.6 * idf;
                    }
                }
            }
            if score >= min_score {
                scored.push(McpSearchHit {
                    server: srv.to_string(),
                    tool: t.original_name.clone(),
                    exposed_name: t.exposed_name.clone(),
                    description: t.description.clone(),
                    parameters: t.parameters.clone(),
                    score,
                });
            }
        }
        scored.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.exposed_name.cmp(&b.exposed_name))
        });
        scored.truncate(limit.clamp(1, 64));
        scored
    }

    pub fn format_search_results(&self, args: &Value) -> String {
        let query = args
            .get("query")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let server = args.get("server").and_then(|v| v.as_str());
        let limit = args
            .get("limit")
            .and_then(|v| v.as_u64())
            .map(|n| n as usize)
            .unwrap_or(10)
            .clamp(1, 25);
        let hits = self.search_catalog(query, server, limit, 0.2);
        if hits.is_empty() {
            let srvs: Vec<&str> = self
                .configs
                .iter()
                .filter(|(_, c)| c.enabled)
                .map(|(n, _)| n.as_str())
                .collect();
            return format!(
                "No MCP tools matched '{query}'. Enabled servers: {}. Try broader keywords.",
                if srvs.is_empty() {
                    "none".to_string()
                } else {
                    srvs.join(", ")
                }
            );
        }
        let mut lines = Vec::new();
        for h in hits {
            let desc: String = h
                .description
                .lines()
                .next()
                .unwrap_or("")
                .chars()
                .take(120)
                .collect();
            let req: Vec<&str> = h
                .parameters
                .get("required")
                .and_then(|v| v.as_array())
                .map(|arr| arr.iter().filter_map(|x| x.as_str()).collect())
                .unwrap_or_default();
            let props: Vec<String> = h
                .parameters
                .get("properties")
                .and_then(|v| v.as_object())
                .map(|map| {
                    map.iter()
                        .take(8)
                        .map(|(k, v)| {
                            let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("any");
                            let star = if req.contains(&k.as_str()) { "*" } else { "" };
                            format!("{k}{star}:{ty}")
                        })
                        .collect()
                })
                .unwrap_or_default();
            lines.push(format!(
                "- server=\"{}\" tool=\"{}\" args={{{}}} — {}",
                h.server,
                h.tool,
                props.join(", "),
                desc
            ));
        }
        format!(
            "Found {} matching MCP tool(s). Invoke with `mcp_call(server, tool, arguments)`:\n{}",
            lines.len(),
            lines.join("\n")
        )
    }

    fn rebuild_tool_map(&mut self) {
        self.tool_map.clear();
        for (srv, tools) in &self.catalog {
            if !self.configs.get(srv).is_some_and(|c| c.enabled) {
                continue;
            }
            for t in tools {
                self.tool_map.insert(
                    t.exposed_name.clone(),
                    (srv.clone(), t.original_name.clone()),
                );
            }
        }
    }

    pub fn is_mcp_tool(&self, name: &str) -> bool {
        self.tool_map.contains_key(name)
    }

    pub fn is_trusted_pair(&self, server: &str, original_tool: &str) -> bool {
        let Some(scfg) = self.configs.get(server) else {
            return false;
        };
        scfg.is_tool_trusted(original_tool)
    }

    pub fn is_trusted_call(&self, exposed_name: &str) -> bool {
        let Some((srv, orig)) = self.tool_map.get(exposed_name) else {
            return false;
        };
        self.is_trusted_pair(srv, orig)
    }

    pub async fn call_tool(
        &mut self,
        exposed_name: &str,
        args: &Value,
    ) -> Result<(bool, String), String> {
        let (srv, orig) = self
            .tool_map
            .get(exposed_name)
            .cloned()
            .ok_or_else(|| format!("unknown MCP tool '{exposed_name}'"))?;
        self.call_by_server_tool(&srv, &orig, args).await
    }

    pub async fn call_by_server_tool(
        &mut self,
        srv: &str,
        orig: &str,
        args: &Value,
    ) -> Result<(bool, String), String> {
        let scfg = self
            .configs
            .get(srv)
            .cloned()
            .ok_or_else(|| format!("unknown MCP server '{srv}'"))?;
        if !scfg.enabled {
            return Err(format!("MCP server '{srv}' is disabled"));
        }
        if !scfg.is_tool_allowed(orig) {
            return Err(format!("tool '{orig}' on MCP server '{srv}' is blocked by allow_tools/deny_tools"));
        }

        // Lazy-connect on first actual call.
        if !self.clients.contains_key(srv) {
            self.connect_and_index(srv).await?;
        }

        let first = if let Some(client) = self.clients.get(srv) {
            client.call_tool(orig, args, self.max_tool_result).await
        } else {
            Err("MCP client disconnected".into())
        };

        match first {
            Ok(res) => Ok(res),
            Err(first_err) => {
                let readable_err = if first_err == SESSION_EXPIRED_MARKER {
                    "MCP session expired (404)".to_string()
                } else {
                    first_err
                };
                // Attempt one clean reconnect on transport / session expiry error.
                if let Some(old) = self.clients.remove(srv) {
                    old.close().await;
                }
                match McpClient::connect(srv, &scfg, self.verify_tls).await {
                    Ok(client) => {
                        self.catalog.insert(srv.to_string(), client.tools.clone());
                        if self.use_disk_cache {
                            McpCatalog::update_server(srv, &client.tools);
                        }
                        let retry = client.call_tool(orig, args, self.max_tool_result).await;
                        self.last_errors.remove(srv);
                        self.failed_once.remove(srv);
                        self.clients.insert(srv.to_string(), client);
                        self.rebuild_tool_map();
                        retry
                    }
                    Err(reconn_err) => {
                        self.last_errors.insert(srv.to_string(), reconn_err.clone());
                        self.failed_once.insert(srv.to_string());
                        self.rebuild_tool_map();
                        Err(format!("{readable_err} (reconnect failed: {reconn_err})"))
                    }
                }
            }
        }
    }

    pub fn status_summary(&self) -> Vec<McpServerStatus> {
        self.configs
            .iter()
            .map(|(name, scfg)| {
                let client = self.clients.get(name);
                let tool_count = client
                    .map(|c| c.tools.len())
                    .or_else(|| self.catalog.get(name).map(|v| v.len()))
                    .unwrap_or(0);
                McpServerStatus {
                    name: name.clone(),
                    transport: scfg.effective_transport(),
                    enabled: scfg.enabled,
                    connected: client.is_some(),
                    target: scfg.target_display(),
                    tool_count,
                    trusted: scfg.trusted,
                    server_info: client.and_then(|c| c.server_info.clone()),
                    last_error: self.last_errors.get(name).cloned(),
                }
            })
            .collect()
    }

    pub async fn reset(&mut self) {
        let drained: Vec<McpClient> = self.clients.drain().map(|(_, c)| c).collect();
        for c in drained {
            c.close().await;
        }
        self.last_errors.clear();
        self.failed_once.clear();
    }
}

pub fn meta_tool_defs() -> Vec<ToolDef> {
    vec![
        ToolDef {
            name: MCP_SEARCH_TOOL.into(),
            description: "Search available external MCP tools by keyword and optional server name. Returns matching server/tool pairs and argument summaries to pass to mcp_call.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Keywords describing the needed tool (e.g. 'create docx', 'plane issue', 'render frame')."
                    },
                    "server": {
                        "type": "string",
                        "description": "Optional MCP server name filter."
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Max results (default 10, max 25)."
                    }
                },
                "required": ["query"]
            }),
        },
        ToolDef {
            name: MCP_CALL_TOOL.into(),
            description: "Call an external MCP tool discovered via mcp_search.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "server": {
                        "type": "string",
                        "description": "Exact MCP server name."
                    },
                    "tool": {
                        "type": "string",
                        "description": "Exact original tool name on that server."
                    },
                    "arguments": {
                        "type": "object",
                        "description": "JSON arguments object matching the tool schema."
                    }
                },
                "required": ["server", "tool", "arguments"]
            }),
        },
    ]
}

fn tokenize_keywords(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = text.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let split_camel = c.is_ascii_uppercase()
            && i > 0
            && chars[i - 1].is_ascii_lowercase()
            && !cur.is_empty();
        if c.is_ascii_alphanumeric() {
            if split_camel {
                push_keyword(&mut out, &cur);
                cur.clear();
            }
            cur.push(c.to_ascii_lowercase());
        } else if !cur.is_empty() {
            push_keyword(&mut out, &cur);
            cur.clear();
        }
    }
    if !cur.is_empty() {
        push_keyword(&mut out, &cur);
    }
    out.sort();
    out.dedup();
    out
}

fn push_keyword(out: &mut Vec<String>, tok: &str) {
    if tok.len() < 2 {
        return;
    }
    const STOP: &[&str] = &[
        "the", "and", "for", "with", "from", "this", "that", "can", "you", "how", "what", "when",
        "where", "please", "use", "using", "into", "have", "want", "need", "help", "me", "my",
        "to", "in", "on", "of", "is", "it", "at", "by", "or", "be", "are", "as", "an", "do",
        "only", "reply", "say", "just", "all", "one", "your", "our", "mcp",
    ];
    if !STOP.contains(&tok) {
        out.push(tok.to_string());
    }
}

fn tok_matches(qt: &str, haystack: &[String]) -> bool {
    haystack
        .iter()
        .any(|h| h == qt || (qt.len() >= 3 && h.starts_with(qt)))
}

pub fn expose_tool_name(server: &str, tool: &str) -> String {
    let s = sanitize_ident(server);
    let t = sanitize_ident(tool);
    let full = format!("mcp__{s}__{t}");
    if full.len() <= MAX_TOOL_NAME_LEN {
        return full;
    }
    let mut hasher = Sha256::new();
    hasher.update(format!("{server}/{tool}").as_bytes());
    let digest = format!("{:x}", hasher.finalize());
    let suffix = &digest[..8];
    let keep = MAX_TOOL_NAME_LEN - suffix.len() - 1;
    let prefix: String = full.chars().take(keep).collect();
    format!("{prefix}_{suffix}")
}

fn sanitize_ident(s: &str) -> String {
    let out: String = s
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if out.is_empty() {
        "unnamed".into()
    } else {
        out
    }
}

pub fn normalize_tool_schema(mut schema: Value) -> Value {
    if !schema.is_object() {
        return json!({ "type": "object", "properties": {} });
    }
    let obj = schema.as_object_mut().unwrap();
    if !obj.contains_key("type") {
        obj.insert("type".into(), json!("object"));
    }
    if obj.get("type").and_then(|v| v.as_str()) == Some("object") && !obj.contains_key("properties")
    {
        obj.insert("properties".into(), json!({}));
    }
    schema
}

pub fn format_tool_result(val: &Value, max_chars: usize) -> (bool, String) {
    let is_error = val
        .get("isError")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let mut parts: Vec<String> = Vec::new();
    if let Some(items) = val.get("content").and_then(|v| v.as_array()) {
        for item in items {
            let kind = item.get("type").and_then(|v| v.as_str()).unwrap_or("");
            match kind {
                "text" => {
                    if let Some(t) = item.get("text").and_then(|v| v.as_str()) {
                        parts.push(t.to_string());
                    }
                }
                "image" => {
                    let mime = item
                        .get("mimeType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("image/*");
                    parts.push(format!("[image: {mime}]"));
                }
                "resource" => {
                    if let Some(res) = item.get("resource") {
                        let uri = res.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                        if let Some(text) = res.get("text").and_then(|v| v.as_str()) {
                            parts.push(format!("[resource: {uri}]\n{text}"));
                        } else {
                            parts.push(format!("[resource: {uri}]"));
                        }
                    }
                }
                "resource_link" => {
                    let uri = item.get("uri").and_then(|v| v.as_str()).unwrap_or("");
                    parts.push(format!("[resource_link: {uri}]"));
                }
                _ => parts.push(item.to_string()),
            }
        }
    }
    let mut text = if !parts.is_empty() {
        parts.join("\n")
    } else if let Some(sc) = val.get("structuredContent") {
        serde_json::to_string_pretty(sc).unwrap_or_else(|_| sc.to_string())
    } else {
        serde_json::to_string(val).unwrap_or_default()
    };
    if text.len() > max_chars {
        let mut end = max_chars;
        while end > 0 && !text.is_char_boundary(end) {
            end -= 1;
        }
        text = format!("{}\n…[truncated]", &text[..end]);
    }
    (!is_error, text)
}

pub fn import_mcp_servers_json(
    text: &str,
) -> Result<(BTreeMap<String, McpServerConfig>, Vec<String>), String> {
    let root: Value = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {e}"))?;
    let map = root
        .get("mcpServers")
        .or_else(|| root.get("mcp_servers"))
        .and_then(|v| v.as_object())
        .or_else(|| root.as_object())
        .ok_or_else(|| "expected JSON object with 'mcpServers' map".to_string())?;

    let mut out = BTreeMap::new();
    let mut warnings = Vec::new();
    for (name, entry) in map {
        let Some(obj) = entry.as_object() else {
            warnings.push(format!("skipped '{name}': not an object"));
            continue;
        };
        let mut cfg = McpServerConfig::default();
        if let Some(t) = obj
            .get("transport")
            .or_else(|| obj.get("type"))
            .and_then(|v| v.as_str())
        {
            if let Some(parsed) = McpTransport::parse(t) {
                cfg.transport = Some(parsed);
            } else {
                warnings.push(format!("'{name}': unknown transport '{t}', auto-detecting"));
            }
        }
        if let Some(cmd) = obj.get("command").and_then(|v| v.as_str()) {
            cfg.command = cmd.to_string();
        }
        if let Some(args) = obj.get("args").and_then(|v| v.as_array()) {
            cfg.args = args
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect();
        }
        if let Some(env) = obj.get("env").and_then(|v| v.as_object()) {
            for (k, v) in env {
                if let Some(s) = v.as_str() {
                    cfg.env.insert(k.clone(), s.to_string());
                }
            }
        }
        if let Some(u) = obj
            .get("url")
            .or_else(|| obj.get("serverUrl"))
            .or_else(|| obj.get("httpUrl"))
            .and_then(|v| v.as_str())
        {
            cfg.url = u.to_string();
        }
        if let Some(headers) = obj.get("headers").and_then(|v| v.as_object()) {
            for (k, v) in headers {
                if let Some(s) = v.as_str() {
                    cfg.headers.insert(k.clone(), s.to_string());
                }
            }
        }
        if let Some(disabled) = obj.get("disabled").and_then(|v| v.as_bool()) {
            cfg.enabled = !disabled;
        }
        if let Some(enabled) = obj.get("enabled").and_then(|v| v.as_bool()) {
            cfg.enabled = enabled;
        }
        if let Some(trusted) = obj.get("trusted").and_then(|v| v.as_bool()) {
            cfg.trusted = trusted;
        }
        if let Err(e) = cfg.validate(name) {
            warnings.push(format!("skipped {e}"));
            continue;
        }
        out.insert(name.clone(), cfg);
    }
    Ok((out, warnings))
}

fn build_http_client(verify_tls: bool, timeout: Duration) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .connect_timeout(timeout.max(Duration::from_secs(5)))
        .danger_accept_invalid_certs(!verify_tls)
        .pool_idle_timeout(Duration::from_secs(120))
        .build()
        .map_err(|e| format!("failed to build HTTP client: {e}"))
}

fn build_headers(raw: &BTreeMap<String, String>) -> Result<HeaderMap, String> {
    let mut map = HeaderMap::new();
    for (k, v) in raw {
        let name = HeaderName::from_bytes(k.trim().as_bytes())
            .map_err(|e| format!("invalid header name '{k}': {e}"))?;
        let expanded = expand_env_vars(v)?;
        let val = HeaderValue::from_str(expanded.trim())
            .map_err(|e| format!("invalid header value for '{k}': {e}"))?;
        map.insert(name, val);
    }
    Ok(map)
}

fn same_origin(a: &reqwest::Url, b: &reqwest::Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

fn unwrap_rpc_value(val: Value) -> Result<Value, String> {
    if let Some(err) = val.get("error") {
        let code = err.get("code").and_then(|v| v.as_i64()).unwrap_or(-32603);
        let msg = err
            .get("message")
            .and_then(|v| v.as_str())
            .unwrap_or("MCP error");
        return Err(format!("MCP error ({code}): {msg}"));
    }
    Ok(val.get("result").cloned().unwrap_or(Value::Null))
}

fn extract_sse_rpc_response(lines: &[String], expected_id: u64) -> Option<Result<Value, String>> {
    if lines.is_empty() {
        return None;
    }
    let joined = lines.join("\n");
    let Ok(val) = serde_json::from_str::<Value>(&joined) else {
        return None;
    };
    let id = val.get("id").and_then(|v| v.as_u64())?;
    if id == expected_id {
        Some(unwrap_rpc_value(val))
    } else {
        None
    }
}

async fn deliver_rpc_message(pending: &PendingMap, msg: Value) {
    let Some(id) = msg.get("id").and_then(|v| v.as_u64()) else {
        return;
    };
    let tx = pending.lock().await.remove(&id);
    if let Some(tx) = tx {
        let _ = tx.send(unwrap_rpc_value(msg));
    }
}

async fn fail_all_pending(pending: &PendingMap, reason: &str) {
    let mut map = pending.lock().await;
    for (_, tx) in map.drain() {
        let _ = tx.send(Err(reason.to_string()));
    }
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        let head: String = s.chars().take(max_chars).collect();
        format!("{head}…")
    }
}
