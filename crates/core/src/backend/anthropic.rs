use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::sse::{sse_data, LineBuffer};
use super::*;

pub struct Anthropic {
    pub profile: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub client: reqwest::Client,
    pub cfg_retries: u32,
    pub cfg_retry_delay_ms: u64,
    pub idle_timeout: u64,
    pub extended_thinking: bool,
    pub thinking_budget: u64,
    pub max_tokens: Option<u64>,
    pub global_max_tokens: u64,
    pub temperature: f64,
}

impl Anthropic {
    fn url(&self) -> String {
        let base = crate::config::normalize_base_url(
            crate::config::ProfileKind::Anthropic,
            &self.base_url,
        );
        format!("{base}/v1/messages")
    }

    fn models_url(&self) -> String {
        let base = crate::config::normalize_base_url(
            crate::config::ProfileKind::Anthropic,
            &self.base_url,
        );
        format!("{base}/v1/models")
    }

    fn build_body(&self, req: &ChatRequest) -> Value {
        let mut system_parts: Vec<String> = vec![];
        let mut messages = vec![];
        for m in &req.messages {
            match m.role {
                Role::System => system_parts.push(m.content.clone()),
                Role::User => messages.push(json!({"role": "user", "content": m.content})),
                Role::Assistant => {
                    let mut blocks = vec![];
                    if !m.content.is_empty() {
                        blocks.push(json!({"type": "text", "text": m.content}));
                    }
                    for c in &m.tool_calls {
                        let input =
                            serde_json::from_str::<Value>(&c.arguments).unwrap_or(json!({}));
                        blocks.push(
                            json!({"type": "tool_use", "id": c.id, "name": c.name, "input": input}),
                        );
                    }
                    messages.push(json!({"role": "assistant", "content": blocks}));
                }
                Role::Tool => {
                    let block = json!({
                        "type": "tool_result",
                        "tool_use_id": m.tool_call_id.clone().unwrap_or_default(),
                        "content": m.content,
                    });
                    if let Some(last) = messages.last_mut() {
                        if last.get("role").and_then(|r| r.as_str()) == Some("user") {
                            if let Some(arr) =
                                last.get_mut("content").and_then(|c| c.as_array_mut())
                            {
                                arr.push(block);
                                continue;
                            }
                        }
                    }
                    messages.push(json!({"role": "user", "content": [block]}));
                }
            }
        }
        let model = req
            .model_override
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let thinking_on = self.extended_thinking;
        let max_tokens = req
            .max_tokens
            .or(self.max_tokens)
            .unwrap_or(self.global_max_tokens)
            .max(if thinking_on {
                self.thinking_budget + 1024
            } else {
                0
            });
        let mut body = json!({
            "model": model,
            "max_tokens": max_tokens,
            "messages": messages,
            "stream": true,
        });
        if !system_parts.is_empty() {
            body["system"] = Value::String(system_parts.join("\n\n"));
        }
        if thinking_on {
            body["thinking"] =
                json!({"type": "enabled", "budget_tokens": self.thinking_budget.max(1024)});
            body["temperature"] = json!(1);
        } else {
            body["temperature"] = json!(req.temperature.unwrap_or(self.temperature));
        }
        if !req.tools.is_empty() {
            body["tools"] = Value::Array(
                req.tools
                    .iter()
                    .map(|t| {
                        json!({
                            "name": t.name,
                            "description": t.description,
                            "input_schema": t.parameters,
                        })
                    })
                    .collect(),
            );
        }
        body
    }

    fn make_request(&self, body: &Value) -> reqwest::RequestBuilder {
        self.client
            .post(self.url())
            .json(body)
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
    }

    pub async fn chat_stream(&self, req: ChatRequest) -> Result<EventRx, BError> {
        let body = self.build_body(&req);
        let resp = send_with_retry(
            |b| self.make_request(b),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &[],
        )
        .await?;
        let (tx, rx) = mpsc::channel(64);
        let idle = Duration::from_secs(self.idle_timeout.max(5));
        tokio::spawn(async move {
            if let Err(e) = pump_anthropic(resp, tx.clone(), idle).await {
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
        match self
            .client
            .get(self.models_url())
            .header("x-api-key", &self.api_key)
            .header("anthropic-version", "2023-06-01")
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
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

async fn pump_anthropic(
    resp: reqwest::Response,
    tx: mpsc::Sender<Result<StreamEvent, BError>>,
    idle: Duration,
) -> Result<(), BError> {
    let mut lb = LineBuffer::default();
    let mut stream = resp.bytes_stream();
    let mut input_tokens: u64 = 0;
    let mut output_tokens: u64 = 0;
    let mut saw_content = false;
    let mut finished = false;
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
            let data = match sse_data(&line) {
                Some(d) => d,
                None => continue,
            };
            let Ok(evt) = serde_json::from_str::<Value>(data) else {
                continue;
            };
            let etype = evt.get("type").and_then(|t| t.as_str()).unwrap_or("");
            match etype {
                "error" => {
                    let msg = evt
                        .pointer("/error/message")
                        .and_then(|m| m.as_str())
                        .unwrap_or("unknown stream error")
                        .to_string();
                    return Err(BError {
                        message: format!("anthropic error: {msg}"),
                        transient: false,
                        retry_after: None,
                    });
                }
                "message_start" => {
                    input_tokens = evt
                        .pointer("/message/usage/input_tokens")
                        .and_then(|x| x.as_u64())
                        .unwrap_or(0);
                }
                "content_block_start" => {
                    let block = evt.get("content_block").cloned().unwrap_or(Value::Null);
                    let btype = block.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    let index = evt.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                    if btype == "tool_use" {
                        saw_content = true;
                        let id = block
                            .get("id")
                            .and_then(|i| i.as_str())
                            .unwrap_or("")
                            .to_string();
                        let name = block
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or("")
                            .to_string();
                        let _ = tx
                            .send(Ok(StreamEvent::ToolCallStart { index, id, name }))
                            .await;
                    }
                }
                "content_block_delta" => {
                    let delta = evt.get("delta").cloned().unwrap_or(Value::Null);
                    let index = evt.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
                    match delta.get("type").and_then(|t| t.as_str()).unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(|t| t.as_str()) {
                                saw_content = true;
                                let _ = tx.send(Ok(StreamEvent::Text(t.to_string()))).await;
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(|t| t.as_str()) {
                                let _ = tx.send(Ok(StreamEvent::Thinking(t.to_string()))).await;
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta.get("partial_json").and_then(|t| t.as_str()) {
                                if !pj.is_empty() {
                                    let _ = tx
                                        .send(Ok(StreamEvent::ToolCallDelta {
                                            index,
                                            json: pj.to_string(),
                                        }))
                                        .await;
                                }
                            }
                        }
                        _ => {}
                    }
                }
                "message_delta" => {
                    if let Some(u) = evt.pointer("/usage/output_tokens").and_then(|x| x.as_u64()) {
                        output_tokens = u;
                    }
                    if let Some(sr) = evt
                        .get("delta")
                        .and_then(|d| d.get("stop_reason"))
                        .and_then(|s| s.as_str())
                    {
                        let finish = match sr {
                            "end_turn" | "stop_sequence" => FinishReason::Stop,
                            "max_tokens" => FinishReason::Length,
                            "tool_use" => FinishReason::ToolUse,
                            other => FinishReason::Other(other.to_string()),
                        };
                        if input_tokens > 0 || output_tokens > 0 {
                            let _ = tx
                                .send(Ok(StreamEvent::Usage {
                                    input: input_tokens,
                                    output: output_tokens,
                                }))
                                .await;
                        }
                        let _ = tx.send(Ok(StreamEvent::Finish(finish))).await;
                        finished = true;
                    }
                }
                _ => {}
            }
        }
        if finished {
            return Ok(());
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
            "empty response from anthropic (no content before stream end)",
        ))
    }
}
