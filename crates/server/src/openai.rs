use std::collections::BTreeMap;
use std::convert::Infallible;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::mpsc;

use tuiai_core::backend::{
    BError, ChatMessage, ChatRequest, FinishReason, Provider, Role, StreamEvent, ToolCallReq,
    ToolDef,
};

use crate::http::{token_ok, AppState};

#[derive(Debug)]
pub struct OpenAiError {
    status: StatusCode,
    kind: &'static str,
    code: &'static str,
    message: String,
    param: Option<String>,
}

impl OpenAiError {
    fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            kind: "authentication_error",
            code: "invalid_api_key",
            message: "missing or invalid bearer token".into(),
            param: None,
        }
    }

    fn bad_request(message: impl Into<String>, param: Option<&str>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            kind: "invalid_request_error",
            code: "invalid_request",
            message: message.into(),
            param: param.map(str::to_string),
        }
    }

    fn upstream(error: BError) -> Self {
        Self {
            status: StatusCode::BAD_GATEWAY,
            kind: "upstream_error",
            code: "provider_error",
            message: error.message,
            param: None,
        }
    }
}

impl IntoResponse for OpenAiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": {
                    "message": self.message,
                    "type": self.kind,
                    "code": self.code,
                    "param": self.param,
                }
            })),
        )
            .into_response()
    }
}

pub async fn models(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, OpenAiError> {
    if !token_ok(&state, &headers).await {
        return Err(OpenAiError::unauthorized());
    }
    let cfg = state.cfg.lock().await.clone();
    let provider = Provider::from_config(&cfg);
    let active = provider.model();
    let mut list = provider.list_models().await;
    if list.is_empty() {
        list.push(active.clone());
    } else if !list.iter().any(|m| m == &active) {
        list.insert(0, active.clone());
    }
    let data: Vec<Value> = list
        .iter()
        .map(|model| {
            json!({
                "id": model,
                "object": "model",
                "created": 0,
                "owned_by": provider.profile_name(),
            })
        })
        .collect();
    Ok(Json(json!({"object": "list", "data": data})))
}

#[derive(Deserialize)]
pub struct OaChatRequest {
    #[serde(default)]
    pub model: Option<String>,
    pub messages: Vec<OaMessage>,
    #[serde(default)]
    pub stream: Option<bool>,
    #[serde(default)]
    pub stream_options: Option<OaStreamOptions>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub max_completion_tokens: Option<u64>,
    #[serde(default)]
    pub tools: Option<Vec<OaTool>>,
    #[serde(default)]
    pub tool_choice: Option<Value>,
    #[serde(default)]
    pub response_format: Option<Value>,
    #[serde(default)]
    pub n: Option<u32>,
}

#[derive(Deserialize)]
pub struct OaStreamOptions {
    #[serde(default)]
    pub include_usage: bool,
}

#[derive(Deserialize)]
pub struct OaMessage {
    pub role: String,
    #[serde(default)]
    pub content: Option<Value>,
    #[serde(default)]
    pub tool_calls: Option<Vec<OaToolCall>>,
    #[serde(default)]
    pub tool_call_id: Option<String>,
}

#[derive(Deserialize)]
pub struct OaTool {
    #[serde(rename = "type")]
    pub kind: String,
    pub function: OaFunctionDef,
}

#[derive(Deserialize)]
pub struct OaFunctionDef {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub parameters: Option<Value>,
}

#[derive(Deserialize)]
pub struct OaToolCall {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(rename = "type", default)]
    pub kind: Option<String>,
    pub function: OaFunctionCall,
}

#[derive(Deserialize)]
pub struct OaFunctionCall {
    pub name: String,
    #[serde(default)]
    pub arguments: Option<String>,
}

pub async fn chat_completions(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<OaChatRequest>,
) -> Result<Response, OpenAiError> {
    if !token_ok(&state, &headers).await {
        return Err(OpenAiError::unauthorized());
    }

    let cfg = state.cfg.lock().await.clone();
    let include_usage = body
        .stream_options
        .as_ref()
        .map(|o| o.include_usage)
        .unwrap_or(false);
    let (request, model, streaming) = convert_request(body, &cfg)?;
    let mut provider_cfg = cfg.clone();
    provider_cfg.stream = true;
    let provider = Provider::from_config(&provider_cfg);
    let completion_id = format!("chatcmpl-{}", tuiai_core::util::new_id());
    let created = now_unix();

    if streaming {
        let rx = provider
            .chat_stream(request)
            .await
            .map_err(OpenAiError::upstream)?;
        let stream = openai_stream(rx, completion_id, created, model, include_usage);
        Ok(Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response())
    } else {
        let rx = provider
            .chat_stream(request)
            .await
            .map_err(OpenAiError::upstream)?;
        let response = collect_completion(rx, completion_id, created, model).await?;
        Ok(Json(response).into_response())
    }
}

fn convert_request(
    body: OaChatRequest,
    cfg: &tuiai_core::config::Config,
) -> Result<(ChatRequest, String, bool), OpenAiError> {
    if body.messages.is_empty() {
        return Err(OpenAiError::bad_request(
            "messages must not be empty",
            Some("messages"),
        ));
    }
    if body.n.unwrap_or(1) != 1 {
        return Err(OpenAiError::bad_request("only n=1 is supported", Some("n")));
    }

    let active_model = cfg.active_profile().1.model.clone();
    let requested_model = body
        .model
        .clone()
        .filter(|m| !m.trim().is_empty() && m != "active");
    let response_model = requested_model
        .clone()
        .unwrap_or_else(|| active_model.clone());

    let mut messages = Vec::with_capacity(body.messages.len());
    for message in body.messages {
        let role = message.role.to_lowercase();
        let content = message
            .content
            .as_ref()
            .map(content_text)
            .unwrap_or_default();
        let calls: Vec<ToolCallReq> = message
            .tool_calls
            .unwrap_or_default()
            .into_iter()
            .enumerate()
            .map(|(index, call)| ToolCallReq {
                id: call
                    .id
                    .filter(|id| !id.is_empty())
                    .unwrap_or_else(|| format!("call_{index}")),
                name: call.function.name,
                arguments: call.function.arguments.unwrap_or_else(|| "{}".into()),
                thought_signature: None,
            })
            .collect();

        match role.as_str() {
            "system" | "developer" => messages.push(ChatMessage::system(content)),
            "user" => messages.push(ChatMessage::user(content)),
            "assistant" => messages.push(ChatMessage::assistant(content, calls)),
            "tool" => {
                let id = message.tool_call_id.ok_or_else(|| {
                    OpenAiError::bad_request("tool messages require tool_call_id", Some("messages"))
                })?;
                messages.push(ChatMessage::tool(id, content));
            }
            other => {
                return Err(OpenAiError::bad_request(
                    format!("unsupported message role '{other}'"),
                    Some("messages"),
                ))
            }
        }
    }

    let mut tools = Vec::new();
    if let Some(defs) = body.tools {
        for tool in defs {
            if tool.kind != "function" {
                return Err(OpenAiError::bad_request(
                    format!("unsupported tool type '{}'", tool.kind),
                    Some("tools"),
                ));
            }
            tools.push(ToolDef {
                name: tool.function.name,
                description: tool.function.description.unwrap_or_default(),
                parameters: tool
                    .function
                    .parameters
                    .unwrap_or_else(|| json!({"type": "object", "properties": {}})),
            });
        }
    }

    if let Some(choice) = &body.tool_choice {
        match choice {
            Value::String(mode) if mode == "none" => tools.clear(),
            Value::String(_) => {}
            Value::Object(_) => {
                return Err(OpenAiError::bad_request(
                    "specific function tool_choice is not supported; use 'auto' or 'none'",
                    Some("tool_choice"),
                ))
            }
            _ => {}
        }
    }

    if let Some(format) = &body.response_format {
        match format.get("type").and_then(Value::as_str) {
            Some("json_object") => prepend_system(
                &mut messages,
                "Respond with a single valid JSON object and nothing else.",
            ),
            Some("json_schema") => prepend_system(
                &mut messages,
                "Respond with a single JSON value that matches the requested schema.",
            ),
            Some(other) => {
                return Err(OpenAiError::bad_request(
                    format!("unsupported response_format '{other}'"),
                    Some("response_format"),
                ))
            }
            None => {
                return Err(OpenAiError::bad_request(
                    "response_format requires a type",
                    Some("response_format"),
                ))
            }
        }
    }

    let max_tokens = body.max_completion_tokens.or(body.max_tokens);
    let streaming = body.stream.unwrap_or(false);

    Ok((
        ChatRequest {
            messages,
            tools,
            model_override: requested_model,
            temperature: body.temperature,
            max_tokens,
        },
        response_model,
        streaming,
    ))
}

fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .filter_map(|part| {
                if let Some(text) = part.as_str() {
                    Some(text.to_string())
                } else {
                    part.get("text").and_then(Value::as_str).map(str::to_string)
                }
            })
            .collect::<Vec<_>>()
            .join(""),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

fn prepend_system(messages: &mut Vec<ChatMessage>, instruction: &str) {
    if let Some(first) = messages.first_mut() {
        if first.role == Role::System {
            first.content.push_str("\n\n");
            first.content.push_str(instruction);
            return;
        }
    }
    messages.insert(0, ChatMessage::system(instruction));
}

#[derive(Default)]
struct AccCall {
    id: String,
    name: String,
    arguments: String,
}

async fn collect_completion(
    mut rx: mpsc::Receiver<Result<StreamEvent, BError>>,
    id: String,
    created: u64,
    model: String,
) -> Result<Value, OpenAiError> {
    let mut text = String::new();
    let mut calls: BTreeMap<usize, AccCall> = BTreeMap::new();
    let mut usage = (0_u64, 0_u64);
    let mut finish: Option<FinishReason> = None;

    while let Some(event) = rx.recv().await {
        match event.map_err(OpenAiError::upstream)? {
            StreamEvent::Text(chunk) => text.push_str(&chunk),
            StreamEvent::Thinking(_) => {}
            StreamEvent::ToolCallStart { index, id, name } => {
                let call = calls.entry(index).or_default();
                call.id = id;
                call.name = name;
            }
            StreamEvent::ToolCallDelta { index, json } => {
                calls.entry(index).or_default().arguments.push_str(&json);
            }
            StreamEvent::ToolCallSignature { .. } => {}
            StreamEvent::Usage { input, output } => usage = (input, output),
            StreamEvent::Finish(reason) => {
                finish = Some(reason);
                break;
            }
        }
    }

    let tool_calls: Vec<Value> = calls
        .into_values()
        .filter(|call| !call.name.is_empty())
        .map(|call| {
            json!({
                "id": if call.id.is_empty() { format!("call_{}", tuiai_core::util::new_id()) } else { call.id },
                "type": "function",
                "function": {
                    "name": call.name,
                    "arguments": if call.arguments.is_empty() { "{}".to_string() } else { call.arguments },
                }
            })
        })
        .collect();
    let has_tools = !tool_calls.is_empty();

    let mut message = json!({
        "role": "assistant",
        "content": if text.is_empty() && !tool_calls.is_empty() { Value::Null } else { Value::String(text) },
    });
    if !tool_calls.is_empty() {
        message["tool_calls"] = Value::Array(tool_calls);
    }

    Ok(json!({
        "id": id,
        "object": "chat.completion",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": reason_name(finish.as_ref(), has_tools),
        }],
        "usage": {
            "prompt_tokens": usage.0,
            "completion_tokens": usage.1,
            "total_tokens": usage.0 + usage.1,
        },
    }))
}

fn openai_stream(
    mut rx: mpsc::Receiver<Result<StreamEvent, BError>>,
    id: String,
    created: u64,
    model: String,
    include_usage: bool,
) -> impl Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
        yield Ok(Event::default().data(
            serde_json::to_string(&chunk(
                &id,
                created,
                &model,
                json!({"role": "assistant"}),
                Value::Null,
            ))
            .unwrap_or_default(),
        ));

        let mut usage: Option<(u64, u64)> = None;
        let mut finish: Option<FinishReason> = None;
        let mut saw_tools = false;

        while let Some(event) = rx.recv().await {
            match event {
                Ok(StreamEvent::Text(text)) => {
                    yield Ok(Event::default().data(
                        serde_json::to_string(&chunk(
                            &id,
                            created,
                            &model,
                            json!({"content": text}),
                            Value::Null,
                        ))
                        .unwrap_or_default(),
                    ));
                }
                Ok(StreamEvent::Thinking(_)) => {}
                Ok(StreamEvent::ToolCallStart { index, id: call_id, name }) => {
                    saw_tools = true;
                    yield Ok(Event::default().data(
                        serde_json::to_string(&chunk(
                            &id,
                            created,
                            &model,
                            json!({"tool_calls": [{
                                "index": index,
                                "id": call_id,
                                "type": "function",
                                "function": {"name": name, "arguments": ""},
                            }]}),
                            Value::Null,
                        ))
                        .unwrap_or_default(),
                    ));
                }
                Ok(StreamEvent::ToolCallDelta { index, json: arguments }) => {
                    saw_tools = true;
                    yield Ok(Event::default().data(
                        serde_json::to_string(&chunk(
                            &id,
                            created,
                            &model,
                            json!({"tool_calls": [{
                                "index": index,
                                "function": {"arguments": arguments},
                            }]}),
                            Value::Null,
                        ))
                        .unwrap_or_default(),
                    ));
                }
                Ok(StreamEvent::ToolCallSignature { .. }) => {}
                Ok(StreamEvent::Usage { input, output }) => usage = Some((input, output)),
                Ok(StreamEvent::Finish(reason)) => {
                    finish = Some(reason);
                    break;
                }
                Err(error) => {
                    yield Ok(Event::default().data(
                        json!({"error": {"message": error.message, "type": "upstream_error", "code": "provider_error"}})
                            .to_string(),
                    ));
                    break;
                }
            }
        }

        let finish_reason = reason_name(finish.as_ref(), saw_tools);
        yield Ok(Event::default().data(
            serde_json::to_string(&chunk(
                &id,
                created,
                &model,
                json!({}),
                Value::String(finish_reason.to_string()),
            ))
            .unwrap_or_default(),
        ));

        if include_usage {
            if let Some((input, output)) = usage {
                yield Ok(Event::default().data(
                    json!({
                        "id": id,
                        "object": "chat.completion.chunk",
                        "created": created,
                        "model": model,
                        "choices": [],
                        "usage": {
                            "prompt_tokens": input,
                            "completion_tokens": output,
                            "total_tokens": input + output,
                        },
                    })
                    .to_string(),
                ));
            }
        }

        yield Ok(Event::default().data("[DONE]"));
    }
}

fn chunk(id: &str, created: u64, model: &str, delta: Value, finish_reason: Value) -> Value {
    json!({
        "id": id,
        "object": "chat.completion.chunk",
        "created": created,
        "model": model,
        "choices": [{
            "index": 0,
            "delta": delta,
            "finish_reason": finish_reason,
        }],
    })
}

fn reason_name(reason: Option<&FinishReason>, has_tools: bool) -> &'static str {
    match reason {
        Some(FinishReason::Length) => "length",
        Some(FinishReason::ToolUse) => "tool_calls",
        Some(FinishReason::Stop) => {
            if has_tools {
                "tool_calls"
            } else {
                "stop"
            }
        }
        Some(FinishReason::Other(_)) | None => {
            if has_tools {
                "tool_calls"
            } else {
                "stop"
            }
        }
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_text_parts() {
        let content = json!([
            {"type": "text", "text": "hello"},
            {"type": "text", "text": " world"}
        ]);
        assert_eq!(content_text(&content), "hello world");
        assert_eq!(content_text(&json!("plain")), "plain");
    }

    #[test]
    fn maps_finish_reasons() {
        assert_eq!(reason_name(Some(&FinishReason::Stop), false), "stop");
        assert_eq!(reason_name(Some(&FinishReason::Stop), true), "tool_calls");
        assert_eq!(reason_name(Some(&FinishReason::Length), false), "length");
        assert_eq!(
            reason_name(Some(&FinishReason::ToolUse), false),
            "tool_calls"
        );
    }

    #[test]
    fn converts_openai_tools_and_tool_choice_none() {
        let payload = json!({
            "model": "test-model",
            "messages": [{"role": "user", "content": "hi"}],
            "tools": [{
                "type": "function",
                "function": {
                    "name": "read_file",
                    "description": "read a file",
                    "parameters": {"type": "object"}
                }
            }],
            "tool_choice": "none"
        });
        let request: OaChatRequest = serde_json::from_value(payload).unwrap();
        let (converted, model, stream) =
            convert_request(request, &tuiai_core::config::Config::default()).unwrap();
        assert_eq!(model, "test-model");
        assert!(!stream);
        assert!(converted.tools.is_empty());
        assert_eq!(converted.messages.len(), 1);
        assert_eq!(converted.messages[0].role, Role::User);
    }

    #[test]
    fn rejects_specific_tool_choice() {
        let payload = json!({
            "messages": [{"role": "user", "content": "hi"}],
            "tool_choice": {"type": "function", "function": {"name": "read_file"}}
        });
        let request: OaChatRequest = serde_json::from_value(payload).unwrap();
        assert!(convert_request(request, &tuiai_core::config::Config::default()).is_err());
    }

    #[test]
    fn prepends_json_instruction() {
        let mut messages = vec![ChatMessage::user("hi")];
        prepend_system(&mut messages, "json only");
        assert_eq!(messages[0].role, Role::System);
        assert_eq!(messages[0].content, "json only");
    }
}
