pub mod anthropic;
pub mod catalog;
pub mod gemini;
pub mod magnitude;
pub mod ollama;
pub mod openai;
pub mod sse;

use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::config::{Config, ProfileKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone)]
pub struct ToolCallReq {
    pub id: String,
    pub name: String,
    pub arguments: String,
    pub thought_signature: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: Role,
    pub content: String,
    pub tool_calls: Vec<ToolCallReq>,
    pub tool_call_id: Option<String>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        ChatMessage {
            role: Role::System,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: None,
        }
    }
    pub fn user(content: impl Into<String>) -> Self {
        ChatMessage {
            role: Role::User,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: None,
        }
    }
    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCallReq>) -> Self {
        ChatMessage {
            role: Role::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
        }
    }
    pub fn tool(tool_call_id: impl Into<String>, content: impl Into<String>) -> Self {
        ChatMessage {
            role: Role::Tool,
            content: content.into(),
            tool_calls: vec![],
            tool_call_id: Some(tool_call_id.into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ToolDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub messages: Vec<ChatMessage>,
    pub tools: Vec<ToolDef>,
    pub model_override: Option<String>,
    pub temperature: Option<f64>,
    pub max_tokens: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FinishReason {
    Stop,
    Length,
    ToolUse,
    Other(String),
}

#[derive(Debug, Clone)]
pub enum StreamEvent {
    Text(String),
    Thinking(String),
    ToolCallStart {
        index: usize,
        id: String,
        name: String,
    },
    ToolCallDelta {
        index: usize,
        json: String,
    },
    ToolCallSignature {
        index: usize,
        signature: String,
    },
    Usage {
        input: u64,
        output: u64,
    },
    Finish(FinishReason),
}

#[derive(Debug, Clone)]
pub struct BError {
    pub message: String,
    pub transient: bool,
    pub retry_after: Option<u64>,
}

impl BError {
    pub fn msg(m: impl Into<String>) -> Self {
        BError {
            message: m.into(),
            transient: false,
            retry_after: None,
        }
    }
    pub fn transient(m: impl Into<String>) -> Self {
        BError {
            message: m.into(),
            transient: true,
            retry_after: None,
        }
    }
}

impl std::fmt::Display for BError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for BError {}

pub type EventRx = mpsc::Receiver<Result<StreamEvent, BError>>;

pub fn build_client() -> reqwest::Client {
    reqwest::Client::builder()
        .use_rustls_tls()
        .connect_timeout(std::time::Duration::from_secs(15))
        .pool_idle_timeout(std::time::Duration::from_secs(300))
        .build()
        .expect("reqwest client")
}

pub fn backoff_delay(base_ms: u64, attempt: u32, retry_after: Option<u64>) -> std::time::Duration {
    if let Some(ra) = retry_after {
        return std::time::Duration::from_secs(ra.min(120));
    }
    let ms = base_ms.saturating_mul(
        1u64.checked_shl(attempt.saturating_sub(1))
            .unwrap_or(u64::MAX >> 1),
    );
    std::time::Duration::from_millis(ms.min(30_000))
}

pub fn parse_retry_after(v: Option<&str>) -> Option<u64> {
    let v = v?.trim();
    v.parse::<u64>().ok().or_else(|| {
        chrono::DateTime::parse_from_rfc2822(v)
            .ok()
            .map(|d| (d.timestamp() - chrono::Utc::now().timestamp()).max(0) as u64)
    })
}

pub fn is_transient_status(status: u16) -> bool {
    status == 429 || (500..=504).contains(&status)
}

pub enum Provider {
    OpenAi(openai::OpenAi),
    Ollama(ollama::Ollama),
    Anthropic(anthropic::Anthropic),
    Gemini(gemini::GeminiProvider),
    Magnitude(openai::OpenAi),
}

impl Provider {
    pub fn from_config(cfg: &Config) -> Provider {
        let (name, prof) = cfg.active_profile();
        let client = build_client();
        match prof.kind() {
            ProfileKind::OpenAi => Provider::OpenAi(openai::OpenAi {
                profile: name.to_string(),
                base_url: prof.base_url.clone(),
                model: prof.model.clone(),
                api_key: prof.api_key.clone(),
                reasoning_effort: prof.reasoning_effort.clone(),
                max_tokens: prof.max_tokens,
                client,
                cfg_retries: cfg.retries,
                cfg_retry_delay_ms: cfg.retry_delay_ms,
                idle_timeout: cfg.stream_idle_timeout,
                stream: cfg.stream,
                temperature: cfg.temperature,
                global_max_tokens: cfg.max_tokens,
            }),
            ProfileKind::Ollama => Provider::Ollama(ollama::Ollama {
                profile: name.to_string(),
                base_url: prof.base_url.clone(),
                model: prof.model.clone(),
                client,
                cfg_retries: cfg.retries,
                cfg_retry_delay_ms: cfg.retry_delay_ms,
                idle_timeout: cfg.stream_idle_timeout,
                no_think: cfg.ollama_no_think,
                keep_alive: cfg.ollama_keep_alive.clone(),
                max_tokens: None,
                global_max_tokens: cfg.max_tokens,
                temperature: cfg.temperature,
                cache_thinking: Default::default(),
            }),
            ProfileKind::Anthropic => Provider::Anthropic(anthropic::Anthropic {
                profile: name.to_string(),
                base_url: prof.base_url.clone(),
                model: prof.model.clone(),
                api_key: prof.api_key.clone(),
                client,
                cfg_retries: cfg.retries,
                cfg_retry_delay_ms: cfg.retry_delay_ms,
                idle_timeout: cfg.stream_idle_timeout,
                extended_thinking: cfg.extended_thinking,
                thinking_budget: cfg.thinking_budget,
                max_tokens: prof.max_tokens,
                global_max_tokens: cfg.max_tokens,
                temperature: cfg.temperature,
            }),
            ProfileKind::Gemini => Provider::Gemini(gemini::GeminiProvider::new(
                name.to_string(),
                prof.base_url.clone(),
                prof.model.clone(),
                prof.api_key.clone(),
                prof.reasoning_effort.clone(),
                client,
                cfg.retries,
                cfg.retry_delay_ms,
                cfg.stream_idle_timeout,
                prof.max_tokens,
                cfg.max_tokens,
                cfg.temperature,
            )),
            ProfileKind::Magnitude => Provider::Magnitude(openai::OpenAi {
                profile: name.to_string(),
                base_url: crate::config::normalize_base_url(ProfileKind::Magnitude, &prof.base_url),
                model: prof.model.clone(),
                api_key: prof.api_key.clone(),
                reasoning_effort: prof.reasoning_effort.clone(),
                max_tokens: prof.max_tokens,
                client,
                cfg_retries: cfg.retries,
                cfg_retry_delay_ms: cfg.retry_delay_ms,
                idle_timeout: cfg.stream_idle_timeout,
                stream: cfg.stream,
                temperature: cfg.temperature,
                global_max_tokens: cfg.max_tokens,
            }),
        }
    }

    pub async fn chat_stream(&self, req: ChatRequest) -> Result<EventRx, BError> {
        match self {
            Provider::OpenAi(p) | Provider::Magnitude(p) => p.chat_stream(req).await,
            Provider::Ollama(p) => p.chat_stream(req).await,
            Provider::Anthropic(p) => p.chat_stream(req).await,
            Provider::Gemini(p) => p.chat_stream(req).await,
        }
    }

    pub async fn chat_once(&self, req: ChatRequest) -> Result<String, BError> {
        match self {
            Provider::OpenAi(p) | Provider::Magnitude(p) => p.chat_once(req).await,
            Provider::Ollama(p) => p.chat_once(req).await,
            Provider::Anthropic(p) => p.chat_once(req).await,
            Provider::Gemini(p) => p.chat_once(req).await,
        }
    }

    pub async fn list_models(&self) -> Vec<String> {
        match self {
            Provider::OpenAi(p) | Provider::Magnitude(p) => p.list_models().await,
            Provider::Ollama(p) => p.list_models().await,
            Provider::Anthropic(p) => p.list_models().await,
            Provider::Gemini(p) => p.list_models().await,
        }
    }

    pub fn model(&self) -> String {
        match self {
            Provider::OpenAi(p) | Provider::Magnitude(p) => p.model.clone(),
            Provider::Ollama(p) => p.model.clone(),
            Provider::Anthropic(p) => p.model.clone(),
            Provider::Gemini(p) => p.model(),
        }
    }

    pub fn kind(&self) -> ProfileKind {
        match self {
            Provider::OpenAi(_) => ProfileKind::OpenAi,
            Provider::Magnitude(_) => ProfileKind::Magnitude,
            Provider::Ollama(_) => ProfileKind::Ollama,
            Provider::Anthropic(_) => ProfileKind::Anthropic,
            Provider::Gemini(_) => ProfileKind::Gemini,
        }
    }

    pub fn profile_name(&self) -> String {
        match self {
            Provider::OpenAi(p) | Provider::Magnitude(p) => p.profile.clone(),
            Provider::Ollama(p) => p.profile.clone(),
            Provider::Anthropic(p) => p.profile.clone(),
            Provider::Gemini(p) => p.profile.clone(),
        }
    }

    pub fn is_local(&self) -> bool {
        let local_url =
            |u: &str| u.contains("localhost") || u.contains("127.0.0.1") || u.contains("[::1]");
        match self {
            Provider::Ollama(_) => true,
            Provider::OpenAi(p) | Provider::Magnitude(p) => local_url(&p.base_url),
            Provider::Anthropic(p) => local_url(&p.base_url),
            Provider::Gemini(p) => local_url(&p.base_url),
        }
    }

    pub fn window(&self, cfg: &Config) -> u64 {
        let model = self.model();
        catalog::context_window(&model).unwrap_or(cfg.context_window)
    }
}

pub async fn send_with_retry<F>(
    make_request: F,
    mut body: serde_json::Value,
    retries: u32,
    retry_delay_ms: u64,
    self_heal_fields: &[&str],
) -> Result<reqwest::Response, BError>
where
    F: Fn(&serde_json::Value) -> reqwest::RequestBuilder,
{
    let mut attempt = 1u32;
    loop {
        match make_request(&body).send().await {
            Ok(resp) if resp.status().is_success() => return Ok(resp),
            Ok(resp) => {
                let status = resp.status().as_u16();
                let ra = parse_retry_after(
                    resp.headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                );
                let text = resp.text().await.unwrap_or_default();
                if status == 400 {
                    let mut healed = false;
                    if let Some(obj) = body.as_object_mut() {
                        for field in self_heal_fields {
                            if text.contains(field) && obj.remove(*field).is_some() {
                                healed = true;
                            }
                        }
                    }
                    if healed {
                        continue;
                    }
                }
                if is_transient_status(status) && attempt < retries.max(1) {
                    tokio::time::sleep(backoff_delay(retry_delay_ms, attempt, ra)).await;
                    attempt += 1;
                    continue;
                }
                let snippet: String = text.chars().take(300).collect();
                return Err(BError {
                    message: format!("HTTP {status}: {snippet}"),
                    transient: is_transient_status(status),
                    retry_after: ra,
                });
            }
            Err(e) => {
                if attempt < retries.max(1) {
                    tokio::time::sleep(backoff_delay(retry_delay_ms, attempt, None)).await;
                    attempt += 1;
                    continue;
                }
                return Err(BError::transient(format!("connection failed: {e}")));
            }
        }
    }
}
