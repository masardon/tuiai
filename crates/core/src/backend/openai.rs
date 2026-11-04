use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::sse::{sse_data, LineBuffer};
use super::*;

pub struct OpenAi {
    pub profile: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub reasoning_effort: Option<String>,
    pub max_tokens: Option<u64>,
    pub client: reqwest::Client,
    pub cfg_retries: u32,
    pub cfg_retry_delay_ms: u64,
    pub idle_timeout: u64,
    pub stream: bool,
    pub temperature: f64,
    pub global_max_tokens: u64,
}

impl OpenAi {
    fn url(&self, path: &str) -> String {
        let base =
            crate::config::normalize_base_url(crate::config::ProfileKind::OpenAi, &self.base_url);
        format!("{base}{path}")
    }

    fn build_body(&self, req: &ChatRequest, stream: bool) -> Value {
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
                            json!({
                                "id": c.id,
                                "type": "function",
                                "function": {"name": c.name, "arguments": c.arguments}
                            })
                        })
                        .collect();
                    let mut e = json!({"role": "assistant", "content": m.content});
                    if !calls.is_empty() {
                        e["tool_calls"] = Value::Array(calls);
                    }
                    e
                }
                Role::Tool => {
                    json!({"role": "tool", "tool_call_id": m.tool_call_id.clone().unwrap_or_default(), "content": m.content})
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
            "temperature": req.temperature.unwrap_or(self.temperature),
            "max_tokens": req.max_tokens.unwrap_or(self.max_tokens.unwrap_or(self.global_max_tokens)),
            "stream": stream,
        });
        if stream {
            body["stream_options"] = json!({"include_usage": true});
        }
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
        if let Some(effort) = &self.reasoning_effort {
            body["reasoning_effort"] = Value::String(effort.clone());
        }
        body
    }

    fn make_request(&self, body: &Value) -> reqwest::RequestBuilder {
        let mut rb = self.client.post(self.url("/chat/completions")).json(body);
        if !self.api_key.is_empty() {
            rb = rb.bearer_auth(&self.api_key);
        }
        rb
    }

    pub async fn chat_stream(&self, req: ChatRequest) -> Result<EventRx, BError> {
        if !self.stream {
            return self.chat_nonstream_channel(req).await;
        }
        let body = self.build_body(&req, true);
        let resp = send_with_retry(
            |b| self.make_request(b),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &["stream_options", "reasoning_effort"],
        )
        .await?;
        let (tx, rx) = mpsc::channel(64);
        let idle = Duration::from_secs(self.idle_timeout.max(5));
        tokio::spawn(async move {
            if let Err(e) = pump_openai(resp, tx.clone(), idle).await {
                let _ = tx.send(Err(e)).await;
            }
        });
        Ok(rx)
    }

    async fn chat_nonstream_channel(&self, req: ChatRequest) -> Result<EventRx, BError> {
        let body = self.build_body(&req, false);
        let resp = send_with_retry(
            |b| self.make_request(b),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &["reasoning_effort"],
        )
        .await?;
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            match resp.json::<Value>().await {
                Ok(v) => {
                    if let Some(err) = v.get("error") {
                        let _ = tx.send(Err(BError::msg(err.to_string()))).await;
                        return;
                    }
                    let content = v
                        .pointer("/choices/0/message/content")
                        .and_then(|c| c.as_str())
                        .unwrap_or("")
                        .to_string();
                    if !content.is_empty() {
                        let _ = tx.send(Ok(StreamEvent::Text(content))).await;
                    }
                    if let Some(u) = v.get("usage") {
                        let _ = tx
                            .send(Ok(StreamEvent::Usage {
                                input: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                                output: u
                                    .get("completion_tokens")
                                    .and_then(|x| x.as_u64())
                                    .unwrap_or(0),
                            }))
                            .await;
                    }
                    let finish = v
                        .pointer("/choices/0/finish_reason")
                        .and_then(|f| f.as_str())
                        .map(map_finish)
                        .unwrap_or(FinishReason::Stop);
                    let _ = tx.send(Ok(StreamEvent::Finish(finish))).await;
                }
                Err(e) => {
                    let _ = tx
                        .send(Err(BError::transient(format!("read failed: {e}"))))
                        .await;
                }
            }
        });
        Ok(rx)
    }

    pub async fn chat_once(&self, req: ChatRequest) -> Result<String, BError> {
        let body = self.build_body(&req, false);
        let resp = send_with_retry(
            |b| self.make_request(b),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &["reasoning_effort"],
        )
        .await?;
        let v: Value = resp
            .json()
            .await
            .map_err(|e| BError::transient(e.to_string()))?;
        if let Some(err) = v.get("error") {
            return Err(BError::msg(err.to_string()));
        }
        Ok(v.pointer("/choices/0/message/content")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string())
    }

    pub async fn list_models(&self) -> Vec<String> {
        let mut rb = self.client.get(self.url("/models"));
        if !self.api_key.is_empty() {
            rb = rb.bearer_auth(&self.api_key);
        }
        match rb.timeout(Duration::from_secs(8)).send().await {
            Ok(resp) if resp.status().is_success() => match resp.json::<Value>().await {
                Ok(v) => v
                    .get("data")
                    .and_then(|d| d.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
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

pub fn map_finish(r: &str) -> FinishReason {
    match r {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolUse,
        other => FinishReason::Other(other.to_string()),
    }
}

async fn pump_openai(
    resp: reqwest::Response,
    tx: mpsc::Sender<Result<StreamEvent, BError>>,
    idle: Duration,
) -> Result<(), BError> {
    let mut lb = LineBuffer::default();
    let mut stream = resp.bytes_stream();
    let mut saw_content = false;
    let mut pending_finish: Option<FinishReason> = None;
    loop {
        let chunk = tokio::time::timeout(idle, stream.next()).await;
        let chunk = match chunk {
            Err(_) => {
                return Err(BError::transient(format!(
                    "stream idle for more than {:?} (stream_idle_timeout)",
                    idle
                )));
            }
            Ok(c) => c,
        };
        let bytes = match chunk {
            None => break,
            Some(Err(e)) => return Err(BError::transient(format!("stream dropped: {e}"))),
            Some(Ok(b)) => b,
        };
        for line in lb.push(&bytes) {
            let data = match sse_data(&line) {
                Some(d) => d,
                None => continue,
            };
            if data.trim() == "[DONE]" {
                return finish_stream(&tx, saw_content, pending_finish).await;
            }
            let Ok(evt) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            if let Some(err) = evt.get("error") {
                let msg = err
                    .get("message")
                    .and_then(|m| m.as_str())
                    .unwrap_or(&err.to_string())
                    .to_string();
                return Err(BError {
                    message: format!("backend error: {msg}"),
                    transient: false,
                    retry_after: None,
                });
            }
            if let Some(u) = evt.get("usage").filter(|u| !u.is_null()) {
                let _ = tx
                    .send(Ok(StreamEvent::Usage {
                        input: u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
                        output: u
                            .get("completion_tokens")
                            .and_then(|x| x.as_u64())
                            .unwrap_or(0),
                    }))
                    .await;
            }
            let choices = evt.get("choices").and_then(|c| c.as_array());
            let Some(choice) = choices.and_then(|c| c.first()) else {
                continue;
            };
            let delta = choice.get("delta").cloned().unwrap_or(Value::Null);
            if let Some(text) = delta.get("content").and_then(|c| c.as_str()) {
                if !text.is_empty() {
                    saw_content = true;
                    let _ = tx.send(Ok(StreamEvent::Text(text.to_string()))).await;
                }
            }
            if let Some(reason) = delta.get("reasoning_content").and_then(|c| c.as_str()) {
                if !reason.is_empty() {
                    let _ = tx.send(Ok(StreamEvent::Thinking(reason.to_string()))).await;
                }
            }
            if let Some(reason) = delta.get("reasoning").and_then(|c| c.as_str()) {
                if !reason.is_empty() {
                    let _ = tx.send(Ok(StreamEvent::Thinking(reason.to_string()))).await;
                }
            }
            if let Some(calls) = delta.get("tool_calls").and_then(|c| c.as_array()) {
                for call in calls {
                    let index = call.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                    let func = call.get("function").cloned().unwrap_or(Value::Null);
                    let id = call.get("id").and_then(|i| i.as_str()).unwrap_or("");
                    let name = func.get("name").and_then(|n| n.as_str()).unwrap_or("");
                    if !id.is_empty() || !name.is_empty() {
                        saw_content = true;
                        let _ = tx
                            .send(Ok(StreamEvent::ToolCallStart {
                                index,
                                id: id.to_string(),
                                name: name.to_string(),
                            }))
                            .await;
                    }
                    if let Some(args) = func.get("arguments").and_then(|a| a.as_str()) {
                        if !args.is_empty() {
                            let _ = tx
                                .send(Ok(StreamEvent::ToolCallDelta {
                                    index,
                                    json: args.to_string(),
                                }))
                                .await;
                        }
                    }
                }
            }
            if let Some(fr) = choice.get("finish_reason").and_then(|f| f.as_str()) {
                pending_finish = Some(map_finish(fr));
            }
        }
    }
    finish_stream(&tx, saw_content, pending_finish).await
}

async fn finish_stream(
    tx: &mpsc::Sender<Result<StreamEvent, BError>>,
    saw_content: bool,
    pending: Option<FinishReason>,
) -> Result<(), BError> {
    if saw_content {
        let _ = tx
            .send(Ok(StreamEvent::Finish(
                pending.unwrap_or(FinishReason::Stop),
            )))
            .await;
        Ok(())
    } else {
        Err(BError::transient(
            "empty response from backend (no content before stream end)",
        ))
    }
}
