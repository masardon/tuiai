use std::fmt;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::{Stream, StreamExt};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use tuiai_core::protocol::AgentEvent;

pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:8787";

#[derive(Debug)]
pub enum ClientError {
    Http(reqwest::Error),
    Json(serde_json::Error),
    Status { status: u16, body: String },
    MissingToken,
    Protocol(String),
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Http(error) => write!(f, "http error: {error}"),
            Self::Json(error) => write!(f, "json error: {error}"),
            Self::Status { status, body } => write!(f, "http {status}: {body}"),
            Self::MissingToken => write!(
                f,
                "missing TuiAi token; set TUIAI_TOKEN or run `tuiai serve` once"
            ),
            Self::Protocol(message) => write!(f, "protocol error: {message}"),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<reqwest::Error> for ClientError {
    fn from(value: reqwest::Error) -> Self {
        Self::Http(value)
    }
}

impl From<serde_json::Error> for ClientError {
    fn from(value: serde_json::Error) -> Self {
        Self::Json(value)
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct ChatRequest {
    pub prompt: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub build: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_approve: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stateless: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
}

impl ChatRequest {
    pub fn new(prompt: impl Into<String>) -> Self {
        Self {
            prompt: prompt.into(),
            ..Self::default()
        }
    }

    pub fn stateless(mut self) -> Self {
        self.stateless = Some(true);
        self.session = None;
        self.resume = None;
        self
    }

    pub fn without_tools(mut self) -> Self {
        self.tools = Some(false);
        self
    }

    pub fn with_system(mut self, system: impl Into<String>) -> Self {
        self.system = Some(system.into());
        self
    }
}

#[derive(Debug, Deserialize)]
pub struct ChatResult {
    pub ok: bool,
    pub reply: String,
    #[serde(default)]
    pub usage: Option<Usage>,
    #[serde(default)]
    pub changed_files: Vec<String>,
    #[serde(default)]
    pub notices: Vec<Notice>,
    #[serde(default)]
    pub chat_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
pub struct Usage {
    pub prompt_tokens: u64,
    pub completion_tokens: u64,
    pub total_tokens: u64,
    #[serde(default)]
    pub model: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct Notice {
    pub level: String,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct Status {
    pub service: String,
    pub version: String,
    pub api_version: String,
    pub backend: String,
    pub kind: String,
    pub model: String,
    pub locality: String,
    pub context_window: u64,
    pub tools_enabled: bool,
    pub plan_tools_available: bool,
    pub stream: bool,
}

#[derive(Debug, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub object: String,
    pub provider: String,
    pub kind: String,
    pub locality: String,
    pub active: bool,
}

#[derive(Debug, Deserialize)]
pub struct ModelList {
    pub models: Vec<ModelInfo>,
    pub active: String,
}

pub struct ChatStream {
    pub chat_id: Option<u64>,
    inner: Pin<Box<dyn Stream<Item = Result<AgentEvent, ClientError>> + Send>>,
}

impl Stream for ChatStream {
    type Item = Result<AgentEvent, ClientError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.get_mut().inner.as_mut().poll_next(cx)
    }
}

#[derive(Clone)]
pub struct TuiAiClient {
    base_url: String,
    token: String,
    http: reqwest::Client,
}

impl TuiAiClient {
    pub fn new(base_url: impl Into<String>, token: impl Into<String>) -> Result<Self, ClientError> {
        let token = token.into();
        if token.trim().is_empty() {
            return Err(ClientError::MissingToken);
        }
        let base_url = base_url.into().trim_end_matches('/').to_string();
        let http = reqwest::Client::builder()
            .build()
            .map_err(ClientError::Http)?;
        Ok(Self {
            base_url,
            token,
            http,
        })
    }

    pub fn from_env() -> Result<Self, ClientError> {
        let base_url =
            std::env::var("TUIAI_BASE_URL").unwrap_or_else(|_| DEFAULT_BASE_URL.to_string());
        let token = std::env::var("TUIAI_TOKEN")
            .ok()
            .filter(|t| !t.trim().is_empty())
            .or_else(token_from_config)
            .ok_or(ClientError::MissingToken)?;
        Self::new(base_url, token)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        let response = self
            .http
            .get(self.url(path))
            .bearer_auth(&self.token)
            .send()
            .await?;
        self.decode(response).await
    }

    async fn post_json<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T, ClientError> {
        let response = self
            .http
            .post(self.url(path))
            .bearer_auth(&self.token)
            .json(body)
            .send()
            .await?;
        self.decode(response).await
    }

    async fn decode<T: DeserializeOwned>(
        &self,
        response: reqwest::Response,
    ) -> Result<T, ClientError> {
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ClientError::Status {
                status: status.as_u16(),
                body,
            });
        }
        Ok(response.json::<T>().await?)
    }

    pub async fn health(&self) -> Result<Value, ClientError> {
        self.get_json("/health").await
    }

    pub async fn status(&self) -> Result<Status, ClientError> {
        self.get_json("/api/v1/status").await
    }

    pub async fn capabilities(&self) -> Result<Value, ClientError> {
        self.get_json("/api/v1/capabilities").await
    }

    pub async fn models(&self) -> Result<ModelList, ClientError> {
        self.get_json("/api/v1/models").await
    }

    pub async fn openapi(&self) -> Result<Value, ClientError> {
        self.get_json("/openapi.json").await
    }

    pub async fn sessions(&self) -> Result<Value, ClientError> {
        self.get_json("/api/v1/sessions").await
    }

    pub async fn approvals(&self) -> Result<Value, ClientError> {
        self.get_json("/api/v1/approvals").await
    }

    pub async fn delete_session(&self, id: &str) -> Result<Value, ClientError> {
        let response = self
            .http
            .delete(self.url(&format!("/api/v1/sessions/{id}")))
            .bearer_auth(&self.token)
            .send()
            .await?;
        self.decode(response).await
    }

    pub async fn confirm(&self, id: u64, approved: bool) -> Result<Value, ClientError> {
        self.post_json(
            &format!("/api/v1/confirm/{id}"),
            &serde_json::json!({"approved": approved}),
        )
        .await
    }

    pub async fn cancel(&self, chat_id: u64) -> Result<Value, ClientError> {
        self.post_json(&format!("/api/v1/cancel/{chat_id}"), &serde_json::json!({}))
            .await
    }

    pub async fn chat(&self, mut request: ChatRequest) -> Result<ChatStream, ClientError> {
        request.stream = Some(true);
        let response = self
            .http
            .post(self.url("/api/v1/chat"))
            .bearer_auth(&self.token)
            .json(&request)
            .send()
            .await?;
        let status = response.status();
        if !status.is_success() {
            let body = response.text().await.unwrap_or_default();
            return Err(ClientError::Status {
                status: status.as_u16(),
                body,
            });
        }
        let chat_id = response
            .headers()
            .get("x-tuiai-chat-id")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok());
        let mut bytes = response.bytes_stream();
        let stream = async_stream::try_stream! {
            let mut decoder = SseBuffer::default();
            'stream: while let Some(chunk) = bytes.next().await {
                let chunk = chunk?;
                let text = String::from_utf8_lossy(&chunk);
                for data in decoder.push(&text) {
                    if data.trim() == "[DONE]" {
                        break 'stream;
                    }
                    let event = serde_json::from_str::<AgentEvent>(&data)
                        .map_err(|e| ClientError::Protocol(format!("invalid agent event: {e}")))?;
                    yield event;
                }
            }
        };
        Ok(ChatStream {
            chat_id,
            inner: Box::pin(stream),
        })
    }

    pub async fn chat_collect(&self, request: ChatRequest) -> Result<ChatResult, ClientError> {
        let mut stream = self.chat(request).await?;
        let chat_id = stream.chat_id;
        let mut result = ChatResult {
            ok: true,
            reply: String::new(),
            usage: None,
            changed_files: vec![],
            notices: vec![],
            chat_id,
        };
        while let Some(event) = stream.next().await {
            match event? {
                AgentEvent::TextDelta { text } => result.reply.push_str(&text),
                AgentEvent::Usage {
                    input_tokens,
                    output_tokens,
                    model,
                } => {
                    result.usage = Some(Usage {
                        prompt_tokens: input_tokens,
                        completion_tokens: output_tokens,
                        total_tokens: input_tokens + output_tokens,
                        model: Some(model),
                    });
                }
                AgentEvent::Changed { files } => result.changed_files.extend(files),
                AgentEvent::Notice { level, message } => result.notices.push(Notice {
                    level: match level {
                        tuiai_core::protocol::Level::Info => "info".into(),
                        tuiai_core::protocol::Level::Warn => "warn".into(),
                        tuiai_core::protocol::Level::Error => "error".into(),
                    },
                    message,
                }),
                AgentEvent::Fatal { message } => {
                    result.ok = false;
                    result.notices.push(Notice {
                        level: "error".into(),
                        message,
                    });
                }
                AgentEvent::TurnEnd { ok, reply } => {
                    result.ok = ok;
                    if !reply.is_empty() {
                        result.reply = reply;
                    }
                    break;
                }
                _ => {}
            }
        }
        Ok(result)
    }
}

#[derive(Default)]
struct SseBuffer {
    buffer: String,
}

impl SseBuffer {
    fn push(&mut self, chunk: &str) -> Vec<String> {
        self.buffer.push_str(&chunk.replace("\r\n", "\n"));
        let mut output = Vec::new();
        while let Some(end) = self.buffer.find("\n\n") {
            let frame: String = self.buffer.drain(..end + 2).collect();
            let data: Vec<&str> = frame
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|line| line.strip_prefix(' ').unwrap_or(line))
                .collect();
            if !data.is_empty() {
                output.push(data.join("\n"));
            }
        }
        output
    }
}

fn token_from_config() -> Option<String> {
    let path = config_dir()?.join("config.json");
    let text = std::fs::read_to_string(path).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    value
        .get("token")
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|token| !token.trim().is_empty())
}

fn config_dir() -> Option<PathBuf> {
    if let Ok(path) = std::env::var("TUIAI_CONFIG_DIR") {
        return Some(PathBuf::from(path));
    }
    if let Ok(path) = std::env::var("XDG_CONFIG_HOME") {
        return Some(PathBuf::from(path).join("tuiai"));
    }
    std::env::var("HOME")
        .ok()
        .map(|home| PathBuf::from(home).join(".config").join("tuiai"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_sse_frames_across_chunks() {
        let mut buffer = SseBuffer::default();
        assert!(buffer
            .push("event: agent\ndata: {\"type\":\"turn_st")
            .is_empty());
        let events = buffer.push("art\"}\n\n");
        assert_eq!(events, vec!["{\"type\":\"turn_start\"}"]);
        assert_eq!(buffer.push("data: [DONE]\n\n"), vec!["[DONE]".to_string()]);
    }

    #[test]
    fn decodes_multiline_data() {
        let mut buffer = SseBuffer::default();
        let events = buffer.push("data: {\"type\":\ndata: \"turn_start\"}\n\n");
        assert_eq!(events, vec!["{\"type\":\n\"turn_start\"}"]);
    }

    #[test]
    fn chat_request_builder_marks_stateless() {
        let request = ChatRequest::new("hello").stateless().without_tools();
        assert_eq!(request.prompt, "hello");
        assert_eq!(request.stateless, Some(true));
        assert_eq!(request.tools, Some(false));
        assert!(request.session.is_none());
    }
}
