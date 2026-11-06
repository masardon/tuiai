use std::path::PathBuf;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::sse::LineBuffer;
use super::*;

pub struct Ollama {
    pub profile: String,
    pub base_url: String,
    pub model: String,
    pub client: reqwest::Client,
    pub cfg_retries: u32,
    pub cfg_retry_delay_ms: u64,
    pub idle_timeout: u64,
    pub no_think: bool,
    pub keep_alive: String,
    pub max_tokens: Option<u64>,
    pub global_max_tokens: u64,
    pub temperature: f64,
    pub cache_thinking: tokio::sync::Mutex<std::collections::HashSet<String>>,
}

impl Ollama {
    fn url(&self, path: &str) -> String {
        let base = self.base_url.trim_end_matches('/');
        format!("{base}{path}")
    }

    async fn is_thinking_model(&self, model: &str) -> bool {
        {
            let cache = self.cache_thinking.lock().await;
            if cache.contains(model) {
                return true;
            }
        }
        let url = self.url("/api/show");
        let body = json!({"name": model});
        let thinking = async {
            let resp = self
                .client
                .post(url)
                .json(&body)
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .ok()?;
            let v: Value = resp.json().await.ok()?;
            let caps = v.get("capabilities").and_then(|c| c.as_array())?;
            let cap_think = caps.iter().any(|c| c.as_str() == Some("thinking"));
            let info_think = v
                .get("model_info")?
                .as_object()?
                .keys()
                .any(|k| k.ends_with("thinking") || k.contains("thinking"));
            Some(cap_think || info_think)
        }
        .await
        .unwrap_or(false);
        if thinking {
            self.cache_thinking.lock().await.insert(model.to_string());
        }
        thinking
    }

    fn build_body(&self, req: &ChatRequest, no_think: bool) -> Value {
        let mut messages = vec![];
        for m in &req.messages {
            let entry = match m.role {
                Role::System => json!({"role": "system", "content": m.content}),
                Role::User => json!({"role": "user", "content": m.content}),
                Role::Assistant => {
                    let calls: Vec<Value> = m
                        .tool_calls
                        .iter()
                        .map(|c| {
                            let args =
                                serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({}));
                            json!({"function": {"name": c.name, "arguments": args}})
                        })
                        .collect();
                    let mut e = json!({"role": "assistant", "content": m.content});
                    if !calls.is_empty() {
                        e["tool_calls"] = Value::Array(calls);
                    }
                    e
                }
                Role::Tool => {
                    json!({"role": "tool", "content": m.content})
                }
            };
            messages.push(entry);
        }
        let model = req
            .model_override
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let mut body = json!({
            "model": model,
            "messages": messages,
            "stream": true,
            "keep_alive": self.keep_alive,
        });
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        json!({
                            "type": "function",
                            "function": {
                                "name": t.name,
                                "description": t.description,
                                "parameters": t.parameters,
                            }
                        })
                    })
                    .collect(),
            );
        }
        if no_think {
            body["think"] = Value::Bool(false);
        }
        if let Some(mt) = req
            .max_tokens
            .or(self.max_tokens)
            .or(Some(self.global_max_tokens))
        {
            if mt > 0 {
                body["options"] = json!({"temperature": req.temperature.unwrap_or(self.temperature), "num_predict": mt});
            }
        }
        body
    }

    pub async fn chat_stream(&self, req: ChatRequest) -> Result<EventRx, BError> {
        let model = req
            .model_override
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let no_think = self.no_think && self.is_thinking_model(&model).await;
        let body = self.build_body(&req, no_think);
        let resp = send_with_retry(
            |b| self.client.post(self.url("/api/chat")).json(b),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &[],
        )
        .await?;
        let (tx, rx) = mpsc::channel(64);
        let idle = Duration::from_secs(self.idle_timeout.max(5));
        tokio::spawn(async move {
            if let Err(e) = pump_ollama(resp, tx.clone(), idle).await {
                let _ = tx.send(Err(e)).await;
            }
        });
        Ok(rx)
    }

    pub async fn chat_once(&self, req: ChatRequest) -> Result<String, BError> {
        let mut rx = self.chat_stream(req).await?;
        let mut out = String::new();
        while let Some(evt) = rx.recv().await {
            match evt {
                Ok(StreamEvent::Text(t)) => out.push_str(&t),
                Ok(StreamEvent::Finish(_)) => break,
                Err(e) => return Err(e),
                _ => {}
            }
        }
        Ok(out)
    }

    pub async fn list_models(&self) -> Vec<String> {
        let url = self.url("/api/tags");
        match self
            .client
            .get(url)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => v
                    .get("models")
                    .and_then(|m| m.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                            .map(String::from)
                            .collect()
                    })
                    .unwrap_or_default(),
                Err(_) => vec![],
            },
            _ => vec![],
        }
    }
}

async fn pump_ollama(
    resp: reqwest::Response,
    tx: mpsc::Sender<Result<StreamEvent, BError>>,
    idle: Duration,
) -> Result<(), BError> {
    let mut lb = LineBuffer::default();
    let mut stream = resp.bytes_stream();
    let mut saw_content = false;
    loop {
        let chunk = tokio::time::timeout(idle, stream.next()).await;
        let chunk = match chunk {
            Err(_) => return Err(BError::transient("stream idle (stream_idle_timeout)")),
            Ok(c) => c,
        };
        let bytes = match chunk {
            None => break,
            Some(Err(e)) => return Err(BError::transient(format!("stream dropped: {e}"))),
            Some(Ok(b)) => b,
        };
        for line in lb.push(&bytes) {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(evt) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            if let Some(err) = evt.get("error") {
                let msg = err.as_str().unwrap_or(&err.to_string()).to_string();
                return Err(BError {
                    message: format!("ollama error: {msg}"),
                    transient: false,
                    retry_after: None,
                });
            }
            let msg = evt.get("message").cloned().unwrap_or(Value::Null);
            if let Some(text) = msg.get("content").and_then(|c| c.as_str()) {
                if !text.is_empty() {
                    saw_content = true;
                    let _ = tx.send(Ok(StreamEvent::Text(text.to_string()))).await;
                }
            }
            if let Some(think) = msg.get("thinking").and_then(|c| c.as_str()) {
                if !think.is_empty() {
                    saw_content = true;
                    let _ = tx.send(Ok(StreamEvent::Thinking(think.to_string()))).await;
                }
            }
            if let Some(calls) = msg.get("tool_calls").and_then(|c| c.as_array()) {
                for (i, call) in calls.iter().enumerate() {
                    let func = call.get("function").cloned().unwrap_or(Value::Null);
                    let name = func
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or("")
                        .to_string();
                    if name.is_empty() {
                        continue;
                    }
                    saw_content = true;
                    let id = format!("call_{i}_{name}");
                    let args = match func.get("arguments") {
                        Some(Value::String(s)) => s.clone(),
                        Some(other) if !other.is_null() => other.to_string(),
                        _ => "{}".to_string(),
                    };
                    let _ = tx
                        .send(Ok(StreamEvent::ToolCallStart {
                            index: i,
                            id: id.clone(),
                            name: name.clone(),
                        }))
                        .await;
                    let _ = tx
                        .send(Ok(StreamEvent::ToolCallDelta {
                            index: i,
                            json: args,
                        }))
                        .await;
                }
            }
            if evt.get("done").and_then(|d| d.as_bool()).unwrap_or(false) {
                let input = evt
                    .get("prompt_eval_count")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let output = evt.get("eval_count").and_then(|x| x.as_u64()).unwrap_or(0);
                if input > 0 || output > 0 {
                    let _ = tx.send(Ok(StreamEvent::Usage { input, output })).await;
                }
                let reason = evt
                    .get("done_reason")
                    .and_then(|r| r.as_str())
                    .unwrap_or("stop");
                let finish = match reason {
                    "stop" | "end_turn" => FinishReason::Stop,
                    "length" => FinishReason::Length,
                    "tools" => FinishReason::ToolUse,
                    other => FinishReason::Other(other.to_string()),
                };
                let _ = tx.send(Ok(StreamEvent::Finish(finish))).await;
                return Ok(());
            }
        }
    }
    if saw_content {
        let _ = tx
            .send(Ok(StreamEvent::Finish(FinishReason::Other(
                "stream ended".into(),
            ))))
            .await;
        Ok(())
    } else {
        Err(BError::transient(
            "empty response from ollama (no content before stream end)",
        ))
    }
}

pub struct OllamaMgr {
    pub base_url: String,
}

impl Default for OllamaMgr {
    fn default() -> Self {
        Self::new("http://localhost:11434")
    }
}

fn response_error(status: reqwest::StatusCode, body: &str) -> String {
    let detail = serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| body.trim().chars().take(300).collect());
    if detail.is_empty() {
        format!("HTTP {status}")
    } else {
        detail
    }
}

fn pid_file() -> PathBuf {
    crate::config::config_dir().join("ollama.pid")
}

impl OllamaMgr {
    pub fn new(base_url: impl Into<String>) -> Self {
        let mut base_url = base_url.into();
        while base_url.ends_with('/') {
            base_url.pop();
        }
        if base_url.is_empty() {
            base_url = "http://localhost:11434".into();
        }
        OllamaMgr { base_url }
    }

    fn endpoint(&self, path: &str) -> String {
        format!("{}{}", self.base_url.trim_end_matches('/'), path)
    }

    pub async fn status(&self) -> bool {
        let url = self.endpoint("/api/version");
        let client = match reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .build()
        {
            Ok(c) => c,
            Err(_) => return false,
        };
        matches!(
            client
                .get(url)
                .send()
                .await
                .map(|r| r.status().is_success()),
            Ok(true)
        )
    }

    pub async fn start(&self) -> Result<String, String> {
        if self.status().await {
            return Ok("already running".into());
        }
        let log_path = crate::config::config_dir().join("ollama.log");
        let log = std::fs::File::create(&log_path).map_err(|e| e.to_string())?;
        let errlog = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = tokio::process::Command::new("ollama");
        cmd.arg("serve").stdout(log).stderr(errlog);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn `ollama serve`: {e} (is ollama installed?)"))?;
        let pid = child.id().unwrap_or(0);
        std::fs::write(pid_file(), pid.to_string()).ok();
        for _ in 0..30 {
            if self.status().await {
                return Ok(format!("started (pid {pid})"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(
            "started but /api/version not reachable after 15s (check `ollama serve` in a shell)"
                .into(),
        )
    }

    pub async fn stop(&self) -> Result<String, String> {
        let text = std::fs::read_to_string(pid_file()).map_err(|_| {
            "no pid file — server not managed by tuiai (stop it yourself: `pkill -f 'ollama serve'`, or `sudo snap stop ollama` for snap service)".to_string()
        })?;
        let pid: i32 = text
            .trim()
            .parse()
            .map_err(|_| "corrupt pid file".to_string())?;
        #[cfg(unix)]
        {
            let cmdline = std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .map(|c| c.replace('\0', " "))
                .unwrap_or_default();
            if !cmdline.contains("ollama") {
                std::fs::remove_file(pid_file()).ok();
                return Err(format!(
                    "pid {pid} is not ollama anymore ({cmdline:?}); refusing to kill"
                ));
            }
            unsafe {
                let pgid = libc::getpgid(pid);
                let target = if pgid > 0 { -pgid } else { pid };
                libc::kill(target, libc::SIGTERM);
            }
            for _ in 0..10 {
                if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
                    std::fs::remove_file(pid_file()).ok();
                    return Ok(format!("stopped (pid {pid})"));
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            unsafe {
                let pgid = libc::getpgid(pid);
                let target = if pgid > 0 { -pgid } else { pid };
                libc::kill(target, libc::SIGKILL);
            }
            std::fs::remove_file(pid_file()).ok();
            Ok(format!("stopped (pid {pid}, SIGKILL after SIGTERM)"))
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            Err("stop is unix-only".into())
        }
    }

    pub async fn list(&self) -> Vec<String> {
        let url = self.endpoint("/api/tags");
        let Ok(resp) = reqwest::get(url).await else {
            return vec![];
        };
        let Ok(body) = resp.text().await else {
            return vec![];
        };
        parse_tags(&body)
    }

    pub async fn delete(&self, model: &str) -> Result<String, String> {
        let url = self.endpoint("/api/delete");
        let client = reqwest::Client::new();
        let resp = client
            .delete(url)
            .json(&json!({"name": model}))
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().is_success() {
            Ok(format!("deleted {model}"))
        } else {
            Err(format!("delete {model}: HTTP {}", resp.status()))
        }
    }

    pub async fn pull<F: Fn(String) + Send + 'static>(
        &self,
        model: &str,
        progress: F,
    ) -> Result<String, String> {
        let url = self.endpoint("/api/pull");
        let client = reqwest::Client::new();
        let body = json!({"name": model, "stream": true});
        let timeout = Duration::from_secs(3600);
        let resp = match client.post(&url).json(&body).timeout(timeout).send().await {
            Ok(resp) => resp,
            Err(e) if e.is_connect() => {
                self.start().await?;
                client
                    .post(&url)
                    .json(&body)
                    .timeout(timeout)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?
            }
            Err(e) => return Err(e.to_string()),
        };
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(response_error(status, &body));
        }
        let mut stream = resp.bytes_stream();
        let mut lb = LineBuffer::default();
        let mut last_status = String::new();
        while let Some(chunk) = stream.next().await {
            let bytes = chunk.map_err(|e| e.to_string())?;
            for line in lb.push(&bytes) {
                if line.trim().is_empty() {
                    continue;
                }
                let Ok(v) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
                    return Err(err.to_string());
                }
                if let Some(status) = v.get("status").and_then(|s| s.as_str()) {
                    last_status = status.to_string();
                    let done_pct = match (
                        v.get("completed").and_then(|c| c.as_u64()),
                        v.get("total").and_then(|t| t.as_u64()),
                    ) {
                        (Some(c), Some(t)) if t > 0 => format!(" ({}%)", c * 100 / t),
                        _ => String::new(),
                    };
                    progress(format!("{status}{done_pct}"));
                }
            }
        }
        Ok(last_status)
    }
}

pub fn parse_tags(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return vec![];
    };
    let mut names: Vec<String> = v
        .get("models")
        .and_then(|m| m.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

pub fn parse_library(html: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("/library/") {
        rest = &rest[i + "/library/".len()..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .collect();
        let name = name.trim_end_matches(['.', '_', '-']).to_string();
        if !name.is_empty() && name.len() <= 64 && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
pub struct LibraryTag {
    pub tag: String,
    pub size: Option<String>,
}

fn is_size(s: &str) -> bool {
    s.split(" - ").all(|part| {
        let p = part.trim();
        match p.strip_suffix("GB").or_else(|| p.strip_suffix("MB")) {
            Some(num) => {
                let num = num.trim();
                !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == '.')
            }
            None => false,
        }
    })
}

fn tag_sizes(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = block;
    while let Some(i) = rest.find("class=\"col-span-2 text-neutral-500 text-[13px]") {
        let after = &rest[i..];
        let Some(gt) = after.find('>') else { break };
        let content = &after[gt + 1..];
        if let Some(lt) = content.find('<') {
            out.push(content[..lt].trim().to_string());
        }
        rest = &after[gt + 1..];
    }
    out
}

pub fn parse_library_tags(html: &str, model: &str) -> Vec<LibraryTag> {
    let needle = format!("/library/{model}:");
    let mut out: Vec<LibraryTag> = Vec::new();
    if html.contains("class=\"group px-4 py-3\"") {
        for block in html.split("class=\"group px-4 py-3\"") {
            let Some(i) = block.find(&needle) else {
                continue;
            };
            let tag: String = block[i + needle.len()..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .collect();
            let tag = tag.trim_end_matches(['.', '_', '-']).to_string();
            if tag.is_empty() || out.iter().any(|t| t.tag == tag) {
                continue;
            }
            let size = tag_sizes(block).into_iter().find(|v| is_size(v));
            out.push(LibraryTag { tag, size });
        }
    }
    if out.is_empty() {
        let mut rest = html;
        while let Some(i) = rest.find(&needle) {
            rest = &rest[i + needle.len()..];
            let tag: String = rest
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .collect();
            let tag = tag.trim_end_matches(['.', '_', '-']).to_string();
            if !tag.is_empty() && !out.iter().any(|t| t.tag == tag) {
                out.push(LibraryTag { tag, size: None });
            }
        }
    }
    out
}

pub async fn library_tags(model: &str) -> Result<Vec<LibraryTag>, String> {
    if model.is_empty()
        || !model
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return Err("invalid model name".to_string());
    }
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(format!("https://ollama.com/library/{model}/tags"))
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let tags = parse_library_tags(&html, model);
    if tags.is_empty() {
        Err("no tags found".to_string())
    } else {
        Ok(tags)
    }
}

pub async fn library_catalog() -> Result<Vec<String>, String> {
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get("https://ollama.com/library")
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status()));
    }
    let html = resp.text().await.map_err(|e| e.to_string())?;
    let models = parse_library(&html);
    if models.is_empty() {
        Err("empty catalog".to_string())
    } else {
        Ok(models)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        parse_library, parse_library_tags, parse_tags, response_error, LibraryTag, OllamaMgr,
    };

    #[test]
    fn parse_library_names_dedup_and_terminators() {
        let html = r#"<a href="/library/qwen3.6">qwen3.6</a>
            <a href="/library/llama3.2">llama3.2</a>
            <a href="/library/qwen3.6">dup</a>
            <a href="/library/gpt-oss">gpt-oss</a>
            <a href="https://ollama.com/library/deepseek-v4.1-flash">x</a>"#;
        assert_eq!(
            parse_library(html),
            vec![
                "qwen3.6".to_string(),
                "llama3.2".to_string(),
                "gpt-oss".to_string(),
                "deepseek-v4.1-flash".to_string(),
            ]
        );
    }

    #[test]
    fn parse_library_ignores_empty() {
        assert_eq!(parse_library(""), Vec::<String>::new());
        assert_eq!(parse_library("/library/ /library/"), Vec::<String>::new());
    }

    fn tag_block(tag: &str, size: &str, ctx: &str) -> String {
        format!(
            r#"<div class="group px-4 py-3">
                <a href="/library/nemotron-3-nano:{tag}">
                  <span>nemotron-3-nano:{tag}</span>
                </a>
                <p class="col-span-2 text-neutral-500 text-[13px]">{size}</p>
                <p class="col-span-2 text-neutral-500 text-[13px]">{ctx}</p>
              </div>"#
        )
    }

    #[test]
    fn parse_library_tags_sizes_and_ranges() {
        let html = format!(
            "{}{}{}{}",
            tag_block("latest", "18GB - 24GB", "1M"),
            tag_block("4b", "2.8GB - 2.9GB", "256K"),
            tag_block("30b-cloud", "", "1M"),
            tag_block("4b", "2.8GB", "256K"),
        );
        assert_eq!(
            parse_library_tags(&html, "nemotron-3-nano"),
            vec![
                LibraryTag {
                    tag: "latest".into(),
                    size: Some("18GB - 24GB".into())
                },
                LibraryTag {
                    tag: "4b".into(),
                    size: Some("2.8GB - 2.9GB".into())
                },
                LibraryTag {
                    tag: "30b-cloud".into(),
                    size: None
                },
            ]
        );
    }

    #[test]
    fn parse_library_tags_falls_back_to_links() {
        let html = r#"<a href="/library/qwen3.6:8b">qwen3.6:8b</a>
            <a href="/library/qwen3.6:2b">qwen3.6:2b</a>
            <a href="/library/qwen3.6:8b">dup</a>"#;
        assert_eq!(
            parse_library_tags(html, "qwen3.6"),
            vec![
                LibraryTag {
                    tag: "8b".into(),
                    size: None
                },
                LibraryTag {
                    tag: "2b".into(),
                    size: None
                },
            ]
        );
    }

    #[test]
    fn parse_tags_names_sorted() {
        let body = r#"{"models":[
            {"name":"qwen2.5:3b","size":123},
            {"name":"llama3.2:1b"},
            {"name":"gemma3:1b"}
        ]}"#;
        assert_eq!(
            parse_tags(body),
            vec![
                "gemma3:1b".to_string(),
                "llama3.2:1b".to_string(),
                "qwen2.5:3b".to_string()
            ]
        );
    }

    #[test]
    fn parse_tags_empty_and_invalid() {
        assert_eq!(parse_tags(r#"{"models":[]}"#), Vec::<String>::new());
        assert_eq!(parse_tags("{}"), Vec::<String>::new());
        assert_eq!(parse_tags("not json"), Vec::<String>::new());
    }

    #[test]
    fn mgr_new_trims_trailing_slashes_and_defaults() {
        let mgr = OllamaMgr::new("http://host:1234///");
        assert_eq!(mgr.base_url, "http://host:1234");
        assert_eq!(mgr.endpoint("/api/tags"), "http://host:1234/api/tags");
        assert_eq!(OllamaMgr::new("").base_url, "http://localhost:11434");
        assert_eq!(OllamaMgr::default().base_url, "http://localhost:11434");
    }

    #[test]
    fn response_error_prefers_json_error_field() {
        let body = r#"{"error":"mkdir /x: permission denied"}"#;
        assert_eq!(
            response_error(reqwest::StatusCode::INTERNAL_SERVER_ERROR, body),
            "mkdir /x: permission denied"
        );
        assert_eq!(
            response_error(reqwest::StatusCode::NOT_FOUND, "not found"),
            "not found"
        );
        assert_eq!(
            response_error(reqwest::StatusCode::BAD_GATEWAY, "  "),
            "HTTP 502 Bad Gateway"
        );
    }
}

#[cfg(test)]
mod delete_tests {
    use super::OllamaMgr;

    #[tokio::test]
    async fn delete_uses_http_delete_method() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = vec![0u8; 8192];
            let n = tokio::time::timeout(std::time::Duration::from_secs(5), sock.read(&mut buf))
                .await
                .unwrap()
                .unwrap();
            let req = String::from_utf8_lossy(&buf[..n]).to_string();
            let head = req.lines().next().unwrap_or_default().to_string();
            let body_start = req.find("\r\n\r\n").map(|i| i + 4).unwrap_or(n);
            let body = req[body_start..].to_string();
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                .await
                .unwrap();
            (head, body)
        });
        let mgr = OllamaMgr::new(format!("http://{addr}"));
        let out = mgr.delete("llama3.2").await.unwrap();
        assert_eq!(out, "deleted llama3.2");
        let (head, body) = server.await.unwrap();
        assert!(head.starts_with("DELETE /api/delete"), "head: {head}");
        assert!(body.contains("\"name\":\"llama3.2\""), "body: {body}");
    }
}
