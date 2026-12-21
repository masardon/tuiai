use std::collections::HashMap;
use std::time::Duration;

use futures::StreamExt;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::sse::{sse_data, LineBuffer};
use super::*;

pub struct GeminiProvider {
    pub profile: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub reasoning_effort: Option<String>,
    pub client: reqwest::Client,
    pub cfg_retries: u32,
    pub cfg_retry_delay_ms: u64,
    pub idle_timeout: u64,
    pub max_tokens: Option<u64>,
    pub global_max_tokens: u64,
    pub temperature: f64,
}

impl GeminiProvider {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        profile: String,
        base_url: String,
        model: String,
        api_key: String,
        reasoning_effort: Option<String>,
        client: reqwest::Client,
        cfg_retries: u32,
        cfg_retry_delay_ms: u64,
        idle_timeout: u64,
        max_tokens: Option<u64>,
        global_max_tokens: u64,
        temperature: f64,
    ) -> Self {
        GeminiProvider {
            profile,
            base_url,
            model,
            api_key,
            reasoning_effort,
            client,
            cfg_retries,
            cfg_retry_delay_ms,
            idle_timeout,
            max_tokens,
            global_max_tokens,
            temperature,
        }
    }

    fn base(&self) -> String {
        crate::config::normalize_base_url(crate::config::ProfileKind::Gemini, &self.base_url)
    }

    fn url(&self, model: &str) -> String {
        format!(
            "{}/v1beta/models/{}:streamGenerateContent?alt=sse",
            self.base(),
            model
        )
    }

    fn build_body(&self, req: &ChatRequest) -> Value {
        let mut system_text = String::new();
        let mut contents: Vec<Value> = Vec::new();
        let mut tool_names: HashMap<String, String> = HashMap::new();

        for msg in &req.messages {
            match msg.role {
                Role::System => {
                    if !system_text.is_empty() {
                        system_text.push_str("\n\n");
                    }
                    system_text.push_str(&msg.content);
                }
                Role::User => {
                    if !msg.content.is_empty() {
                        contents.push(json!({
                            "role": "user",
                            "parts": [{"text": msg.content}]
                        }));
                    }
                }
                Role::Assistant => {
                    let mut parts: Vec<Value> = Vec::new();
                    if !msg.content.is_empty() {
                        parts.push(json!({"text": msg.content}));
                    }
                    for call in &msg.tool_calls {
                        tool_names.insert(call.id.clone(), call.name.clone());
                        let args: Value =
                            serde_json::from_str(&call.arguments).unwrap_or_else(|_| json!({}));
                        let mut part = json!({
                            "functionCall": {
                                "name": call.name,
                                "args": args,
                                "id": call.id
                            }
                        });
                        if let Some(sig) = &call.thought_signature {
                            part["thoughtSignature"] = Value::String(sig.clone());
                        }
                        parts.push(part);
                    }
                    if !parts.is_empty() {
                        contents.push(json!({"role": "model", "parts": parts}));
                    }
                }
                Role::Tool => {
                    let name = msg
                        .tool_call_id
                        .as_deref()
                        .and_then(|id| tool_names.get(id))
                        .cloned()
                        .unwrap_or_else(|| "tool".to_string());
                    let response: Value =
                        serde_json::from_str(&msg.content).unwrap_or_else(|_| json!(msg.content));
                    let mut fr = json!({
                        "name": name,
                        "response": {"result": response}
                    });
                    if let Some(id) = msg.tool_call_id.as_deref().filter(|s| !s.is_empty()) {
                        fr["id"] = Value::String(id.to_string());
                    }
                    let part = json!({ "functionResponse": fr });
                    if let Some(last) = contents.last_mut() {
                        if last.get("role").and_then(|r| r.as_str()) == Some("function") {
                            if let Some(parts) =
                                last.get_mut("parts").and_then(|p| p.as_array_mut())
                            {
                                parts.push(part);
                                continue;
                            }
                        }
                    }
                    contents.push(json!({"role": "function", "parts": [part]}));
                }
            }
        }

        let mut body = json!({"contents": contents});
        if !system_text.is_empty() {
            body["systemInstruction"] = json!({"parts": [{"text": system_text}]});
        }
        let max = req
            .max_tokens
            .or(self.max_tokens)
            .unwrap_or(self.global_max_tokens);
        let mut gen_cfg = json!({
            "temperature": req.temperature.unwrap_or(self.temperature),
            "maxOutputTokens": max
        });
        if let Some(level) = self
            .reasoning_effort
            .as_deref()
            .and_then(map_thinking_level)
        {
            gen_cfg["thinkingConfig"] = json!({ "thinkingLevel": level });
        }
        body["generationConfig"] = gen_cfg;
        if !req.tools.is_empty() {
            let decls: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "parameters": clean_schema(&t.parameters)
                    })
                })
                .collect();
            body["tools"] = json!([{"functionDeclarations": decls}]);
        }
        body
    }

    fn make_request(&self, body: &Value, model: &str) -> reqwest::RequestBuilder {
        self.client
            .post(self.url(model))
            .header("x-goog-api-key", &self.api_key)
            .header("Accept", "text/event-stream")
            .json(body)
    }
}

impl GeminiProvider {
    pub fn model(&self) -> String {
        self.model.clone()
    }

    pub async fn chat_stream(&self, req: ChatRequest) -> Result<EventRx, BError> {
        let model = req
            .model_override
            .clone()
            .unwrap_or_else(|| self.model.clone());
        let body = self.build_body(&req);
        let resp = send_with_retry(
            |b| self.make_request(b, &model),
            body,
            self.cfg_retries,
            self.cfg_retry_delay_ms,
            &[],
        )
        .await?;
        let (tx, rx) = mpsc::channel(64);
        let idle = Duration::from_secs(self.idle_timeout.max(5));
        tokio::spawn(async move {
            if let Err(e) = pump_gemini(resp, tx.clone(), idle).await {
                let _ = tx.send(Err(e)).await;
            }
        });
        Ok(rx)
    }

    pub async fn chat_once(&self, req: ChatRequest) -> Result<String, BError> {
        let mut rx = self.chat_stream(req).await?;
        let mut out = String::new();
        while let Some(evt) = rx.recv().await {
            if let StreamEvent::Text(t) = evt? {
                out.push_str(&t);
            }
        }
        Ok(out)
    }

    pub async fn list_models(&self) -> Vec<String> {
        let url = format!("{}/v1beta/models", self.base());
        let resp = match self
            .client
            .get(url)
            .header("x-goog-api-key", &self.api_key)
            .timeout(Duration::from_secs(8))
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => r,
            _ => return Vec::new(),
        };
        let Ok(v) = resp.json::<Value>().await else {
            return Vec::new();
        };
        let mut models: Vec<String> = v
            .get("models")
            .and_then(|m| m.as_array())
            .map(|arr| {
                arr.iter()
                    .filter(|m| {
                        m.get("supportedGenerationMethods")
                            .and_then(|s| s.as_array())
                            .map(|methods| {
                                methods
                                    .iter()
                                    .any(|x| x.as_str() == Some("generateContent"))
                            })
                            .unwrap_or(false)
                    })
                    .filter_map(|m| m.get("name").and_then(|n| n.as_str()))
                    .map(|n| n.strip_prefix("models/").unwrap_or(n).to_string())
                    .collect()
            })
            .unwrap_or_default();
        models.sort();
        models
    }
}

async fn pump_gemini(
    resp: reqwest::Response,
    tx: mpsc::Sender<Result<StreamEvent, BError>>,
    idle: Duration,
) -> Result<(), BError> {
    let mut lb = LineBuffer::default();
    let mut stream = resp.bytes_stream();
    let mut saw_content = false;
    let mut saw_tool = false;
    let mut pending_finish: Option<FinishReason> = None;
    let mut call_index = 0usize;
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
                Some(d) => d.trim(),
                None => continue,
            };
            if data.is_empty() {
                continue;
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
            if let Some(reason) = evt
                .pointer("/promptFeedback/blockReason")
                .and_then(|r| r.as_str())
            {
                return Err(BError::msg(format!("gemini blocked the prompt: {reason}")));
            }
            if let Some(u) = evt.get("usageMetadata") {
                let input = u
                    .get("promptTokenCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let output = u
                    .get("candidatesTokenCount")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                if input > 0 || output > 0 {
                    let _ = tx.send(Ok(StreamEvent::Usage { input, output })).await;
                }
            }
            let Some(cand) = evt
                .get("candidates")
                .and_then(|c| c.as_array())
                .and_then(|c| c.first())
            else {
                continue;
            };
            if let Some(parts) = cand.pointer("/content/parts").and_then(|p| p.as_array()) {
                for part in parts {
                    if let Some(text) = part.get("text").and_then(|t| t.as_str()) {
                        if !text.is_empty() {
                            saw_content = true;
                            if part
                                .get("thought")
                                .and_then(|t| t.as_bool())
                                .unwrap_or(false)
                            {
                                let _ = tx.send(Ok(StreamEvent::Thinking(text.to_string()))).await;
                            } else {
                                let _ = tx.send(Ok(StreamEvent::Text(text.to_string()))).await;
                            }
                        }
                    }
                    if let Some(fc) = part.get("functionCall") {
                        let name = fc.get("name").and_then(|n| n.as_str()).unwrap_or("");
                        if !name.is_empty() {
                            saw_content = true;
                            saw_tool = true;
                            let id = fc
                                .get("id")
                                .and_then(|i| i.as_str())
                                .filter(|s| !s.is_empty())
                                .map(|s| s.to_string())
                                .unwrap_or_else(|| format!("call_{}", call_index + 1));
                            let index = call_index;
                            call_index += 1;
                            let _ = tx
                                .send(Ok(StreamEvent::ToolCallStart {
                                    index,
                                    id,
                                    name: name.to_string(),
                                }))
                                .await;
                            let args = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                            let _ = tx
                                .send(Ok(StreamEvent::ToolCallDelta {
                                    index,
                                    json: args.to_string(),
                                }))
                                .await;
                            if let Some(sig) = part
                                .get("thoughtSignature")
                                .and_then(|s| s.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                let _ = tx
                                    .send(Ok(StreamEvent::ToolCallSignature {
                                        index,
                                        signature: sig.to_string(),
                                    }))
                                    .await;
                            }
                        }
                    }
                }
            }
            if let Some(fr) = cand.get("finishReason").and_then(|f| f.as_str()) {
                pending_finish = Some(map_finish(fr));
            }
        }
    }
    let finish = if saw_tool {
        match pending_finish {
            Some(FinishReason::Length) => FinishReason::Length,
            _ => FinishReason::ToolUse,
        }
    } else {
        pending_finish.unwrap_or(FinishReason::Stop)
    };
    if saw_content {
        let _ = tx.send(Ok(StreamEvent::Finish(finish))).await;
        Ok(())
    } else {
        Err(BError::transient(
            "empty response from gemini (no content before stream end)",
        ))
    }
}

fn map_thinking_level(effort: &str) -> Option<&'static str> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "low" => Some("LOW"),
        "medium" | "med" => Some("MEDIUM"),
        "high" | "xhigh" | "extra" => Some("HIGH"),
        _ => None,
    }
}

fn map_finish(reason: &str) -> FinishReason {
    match reason {
        "STOP" => FinishReason::Stop,
        "MAX_TOKENS" => FinishReason::Length,
        other => FinishReason::Other(other.to_lowercase()),
    }
}

fn clean_schema(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut out = serde_json::Map::new();
            for (k, v) in map {
                if matches!(k.as_str(), "$schema" | "additionalProperties" | "strict") {
                    continue;
                }
                out.insert(k.clone(), clean_schema(v));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(clean_schema).collect()),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_body_echoes_thought_signature_id_and_thinking_level() {
        let p = GeminiProvider::new(
            "gem".into(),
            "https://generativelanguage.googleapis.com".into(),
            "gemini-3.8-flash".into(),
            "k".into(),
            Some("high".into()),
            build_client(),
            1,
            10,
            30,
            None,
            4096,
            0.5,
        );
        let req = ChatRequest {
            messages: vec![
                ChatMessage::user("hi"),
                ChatMessage::assistant(
                    "",
                    vec![ToolCallReq {
                        id: "fc_1".into(),
                        name: "read_file".into(),
                        arguments: r#"{"path":"a.rs"}"#.into(),
                        thought_signature: Some("sig_abc123".into()),
                    }],
                ),
                ChatMessage::tool("fc_1", r#"{"ok":true}"#),
            ],
            ..Default::default()
        };
        let body = p.build_body(&req);
        assert_eq!(
            body.pointer("/generationConfig/thinkingConfig/thinkingLevel"),
            Some(&json!("HIGH"))
        );
        assert_eq!(
            body.pointer("/contents/1/parts/0/thoughtSignature"),
            Some(&json!("sig_abc123"))
        );
        assert_eq!(
            body.pointer("/contents/2/parts/0/functionResponse/id"),
            Some(&json!("fc_1"))
        );
    }
}
