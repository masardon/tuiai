use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};

use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, Mutex};

use tuiai_core::agent::Agent;
use tuiai_core::backend::Provider;
use tuiai_core::config::Config;
use tuiai_core::protocol::{AgentEvent, ConfirmCall, ConfirmDecision, Level};

static CHAT_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn confirm_key(chat: u64, id: u64) -> u64 {
    (chat << 32) | (id & 0xFFFF_FFFF)
}

pub struct PendingConfirm {
    pub tx: oneshot::Sender<bool>,
    pub calls: Vec<ConfirmCall>,
    pub build: bool,
    pub orig_id: u64,
}

#[derive(Clone)]
pub struct AppState {
    pub cfg: Arc<Mutex<Config>>,
    pub confirms: Arc<Mutex<HashMap<u64, PendingConfirm>>>,
    pub chats: Arc<StdMutex<HashMap<u64, Arc<AtomicBool>>>>,
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub kind: &'static str,
    pub code: &'static str,
    pub message: String,
}

impl ApiError {
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            kind: "invalid_request_error",
            code: "bad_request",
            message: message.into(),
        }
    }

    pub fn unauthorized() -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            kind: "authentication_error",
            code: "unauthorized",
            message: "missing or invalid bearer token".into(),
        }
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            kind: "invalid_request_error",
            code: "not_found",
            message: message.into(),
        }
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            kind: "server_error",
            code: "internal_error",
            message: message.into(),
        }
    }

    pub fn unavailable(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::SERVICE_UNAVAILABLE,
            kind: "server_error",
            code: "unavailable",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": {
                    "message": self.message,
                    "type": self.kind,
                    "code": self.code,
                }
            })),
        )
            .into_response()
    }
}

#[derive(Deserialize)]
pub struct ChatBody {
    pub prompt: String,
    pub session: Option<String>,
    pub build: Option<bool>,
    pub model: Option<String>,
    pub auto_approve: Option<bool>,
    pub resume: Option<bool>,
    #[serde(default)]
    pub system: Option<String>,
    #[serde(default)]
    pub tools: Option<bool>,
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u64>,
    #[serde(default)]
    pub max_completion_tokens: Option<u64>,
    #[serde(default)]
    pub stateless: Option<bool>,
    #[serde(default)]
    pub stream: Option<bool>,
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

fn generate_api_token() -> String {
    format!("tuiai-{}", tuiai_core::util::new_secret())
}

pub(crate) async fn token_ok(state: &AppState, headers: &HeaderMap) -> bool {
    let token = state.cfg.lock().await.token.clone();
    if token.is_empty() {
        return false;
    }
    headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(|t| ct_eq(t.as_bytes(), token.as_bytes()))
        .unwrap_or(false)
}

async fn require_auth(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let token = state.cfg.lock().await.token.clone();
    if token.is_empty() {
        return Err(ApiError::internal("server token is not configured"));
    }
    if token_ok(state, headers).await {
        Ok(())
    } else {
        Err(ApiError::unauthorized())
    }
}

pub async fn serve(mut cfg: Config, port: u16, token_arg: Option<String>) -> Result<(), String> {
    if let Some(t) = token_arg {
        cfg.token = t;
    }
    if cfg.token.is_empty() {
        let t = generate_api_token();
        cfg.token = t.clone();
        match cfg.save() {
            Ok(()) => {
                println!(
                    "[tuiai-serve] generated local API token and saved to {} (read with: tuiai config get token)",
                    Config::config_file().display()
                );
            }
            Err(e) => {
                eprintln!("[tuiai-serve] warning: failed to save generated token ({e})");
                println!("[tuiai-serve] generated local API token (not persisted): {t}");
            }
        }
    }
    println!("[tuiai-serve] listening on 127.0.0.1:{port} (auth: Bearer token)");
    let state = AppState {
        cfg: Arc::new(Mutex::new(cfg)),
        confirms: Arc::new(Mutex::new(HashMap::new())),
        chats: Arc::new(StdMutex::new(HashMap::new())),
    };
    let app = router(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| e.to_string())?;
    axum::serve(listener, app)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/health", get(health))
        .route("/api/v1/health", get(health))
        .route("/models", get(models))
        .route("/api/v1/models", get(native_models))
        .route("/api/v1/status", get(status))
        .route("/api/v1/capabilities", get(capabilities))
        .route("/sessions", get(sessions))
        .route("/api/v1/sessions", get(sessions))
        .route("/api/v1/sessions/:id", delete(delete_session))
        .route("/mcp/approvals", get(approvals))
        .route("/api/v1/approvals", get(approvals))
        .route("/chat", post(chat))
        .route("/api/v1/chat", post(chat))
        .route("/api/v1/cancel/:id", post(cancel))
        .route("/confirm/:id", post(confirm))
        .route("/api/v1/confirm/:id", post(confirm))
        .route("/v1/models", get(crate::openai::models))
        .route(
            "/v1/chat/completions",
            post(crate::openai::chat_completions),
        )
        .route("/openapi.json", get(openapi_spec))
        .route("/api/v1/openapi.json", get(openapi_spec))
        .with_state(state)
}

async fn health() -> Json<Value> {
    Json(json!({
        "ok": true,
        "service": "tuiai",
        "version": env!("CARGO_PKG_VERSION"),
        "api_versions": ["v1"],
    }))
}

async fn models(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let cfg = state.cfg.lock().await.clone();
    let provider = Provider::from_config(&cfg);
    let list = provider.list_models().await;
    Ok(Json(json!({"models": list, "active": provider.model()})))
}

async fn native_models(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let cfg = state.cfg.lock().await.clone();
    let provider = Provider::from_config(&cfg);
    let (name, profile) = cfg.active_profile();
    let active = provider.model();
    let mut list = provider.list_models().await;
    if list.is_empty() {
        list.push(active.clone());
    } else if !list.iter().any(|m| m == &active) {
        list.insert(0, active.clone());
    }
    let items: Vec<Value> = list
        .iter()
        .map(|model| {
            json!({
                "id": model,
                "object": "model",
                "provider": name,
                "kind": profile.kind().as_str(),
                "locality": if provider.is_local() { "local" } else { "cloud" },
                "active": model == &active,
            })
        })
        .collect();
    Ok(Json(json!({
        "object": "list",
        "models": items,
        "data": items,
        "active": active,
        "provider": name,
        "kind": profile.kind().as_str(),
        "locality": if provider.is_local() { "local" } else { "cloud" },
    })))
}

async fn status(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let cfg = state.cfg.lock().await.clone();
    let provider = Provider::from_config(&cfg);
    let (name, profile) = cfg.active_profile();
    Ok(Json(json!({
        "ok": true,
        "service": "tuiai",
        "version": env!("CARGO_PKG_VERSION"),
        "api_version": "v1",
        "backend": name,
        "kind": profile.kind().as_str(),
        "model": provider.model(),
        "locality": if provider.is_local() { "local" } else { "cloud" },
        "context_window": provider.window(&cfg),
        "tools_enabled": cfg.tools_enabled,
        "plan_tools_available": true,
        "stream": cfg.stream,
    })))
}

async fn capabilities(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    Ok(Json(json!({
        "service": "tuiai",
        "version": env!("CARGO_PKG_VERSION"),
        "api_versions": ["v1"],
        "native": {
            "base_path": "/api/v1",
            "protocol": "tuiai-agent-events",
            "streaming": "sse",
            "stateless_chat": true,
            "cancellation": true,
            "sessions": true,
            "approvals": true,
        },
        "openai_compatible": {
            "base_path": "/v1",
            "chat_completions": true,
            "models": true,
            "streaming": true,
            "tools": true,
            "responses": false,
            "embeddings": false,
        },
        "mcp": {
            "stdio": true,
            "http": false,
        },
        "openapi": "/openapi.json",
        "features": {
            "system_prompt_override": true,
            "tools_toggle": true,
            "temperature_override": true,
            "max_tokens_override": true,
            "request_cancellation": true,
        },
        "unsupported": [
            "multi_token_scopes",
            "rate_limits",
            "cors",
            "sse_resume",
            "webhooks",
            "metrics_endpoint",
            "embeddings",
            "openai_responses_api",
        ],
    })))
}

async fn sessions(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let cfg = state.cfg.lock().await.clone();
    let agent = Agent::new(cfg);
    let ws = agent.workspace_str();
    let convs = agent
        .store
        .list_convs(if ws.is_empty() { None } else { Some(&ws) }, 50);
    let items: Vec<Value> = convs
        .iter()
        .map(|c| {
            json!({
                "id": c.id,
                "title": c.title,
                "tag": c.tag,
                "messages": c.msg_count,
                "updated": tuiai_core::util::fmt_age(c.updated),
            })
        })
        .collect();
    Ok(Json(json!({"sessions": items})))
}

async fn delete_session(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let cfg = state.cfg.lock().await.clone();
    let agent = Agent::new(cfg);
    if agent.store.get_conv(&id).is_none() {
        return Err(ApiError::not_found(format!("session '{id}' not found")));
    }
    agent.store.delete_conv(&id);
    Ok(Json(json!({"ok": true, "deleted": id})))
}

async fn approvals(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    Ok(Json(json!({"approvals": tuiai_core::audit::read(200)})))
}

async fn openapi_spec(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    Ok(Json(crate::openapi::spec()))
}

async fn chat(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Json<ChatBody>,
) -> Result<Response, ApiError> {
    require_auth(&state, &headers).await?;

    let mut cfg = state.cfg.lock().await.clone();
    if let Some(temperature) = body.temperature {
        cfg.temperature = temperature;
    }
    if let Some(max_tokens) = body.max_tokens.or(body.max_completion_tokens) {
        cfg.max_tokens = max_tokens;
    }

    let mut agent = Agent::new(cfg);
    if let Some(model) = body
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && *m != "active")
    {
        agent
            .set_model(model)
            .map_err(|e| ApiError::bad_request(format!("invalid model: {e}")))?;
    }
    agent.build_mode = body.build.unwrap_or(agent.build_mode);
    agent.set_tools_enabled(body.tools.unwrap_or(true));
    agent.set_stateless(body.stateless.unwrap_or(false));
    agent.set_extra_system(body.system.clone());

    if !agent.stateless {
        if body.resume != Some(false) {
            let _ = agent.ensure_session(body.session.as_deref());
        } else if let Some(tag) = &body.session {
            agent.new_session(Some(tag), &body.prompt.chars().take(60).collect::<String>());
        }
    }

    let auto_approve = body.auto_approve.unwrap_or(false);
    let streaming = body.stream.unwrap_or(true);
    if !streaming && agent.tools_enabled && !auto_approve {
        return Err(ApiError::bad_request(
            "non-streaming chat requires auto_approve=true when tools are enabled; set tools=false for plain generation",
        ));
    }

    let build = agent.build_mode;
    let chat_id = CHAT_SEQ.fetch_add(1, Ordering::Relaxed);
    let (ev_tx, ev_rx) = mpsc::channel::<AgentEvent>(256);
    let (confirm_tx, confirm_rx) = mpsc::channel::<ConfirmDecision>(8);

    let stop = agent.stop_handle();
    state.chats.lock().unwrap().insert(chat_id, stop.clone());
    let guard = ChatGuard {
        chats: state.chats.clone(),
        id: chat_id,
        stop,
    };

    tokio::spawn(async move {
        let _ = agent.run_turn(&body.prompt, ev_tx, Some(confirm_rx)).await;
    });

    if streaming {
        let stream = event_stream(
            ev_rx,
            confirm_tx,
            state.confirms.clone(),
            auto_approve,
            build,
            chat_id,
            guard,
        );
        let response = Sse::new(stream)
            .keep_alive(KeepAlive::default())
            .into_response();
        Ok(with_chat_id(response, chat_id))
    } else {
        let result = collect_turn(ev_rx, confirm_tx, auto_approve, build).await;
        drop(guard);
        Ok(with_chat_id(Json(result).into_response(), chat_id))
    }
}

async fn cancel(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let stop = state.chats.lock().unwrap().get(&id).cloned();
    match stop {
        Some(stop) => {
            stop.store(true, Ordering::SeqCst);
            Ok(Json(json!({"ok": true, "cancelled": id})))
        }
        None => Err(ApiError::not_found(format!("chat '{id}' is not running"))),
    }
}

struct ChatGuard {
    chats: Arc<StdMutex<HashMap<u64, Arc<AtomicBool>>>>,
    id: u64,
    stop: Arc<AtomicBool>,
}

impl Drop for ChatGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Ok(mut chats) = self.chats.lock() {
            chats.remove(&self.id);
        }
    }
}

fn with_chat_id(mut response: Response, chat_id: u64) -> Response {
    if let Ok(value) = HeaderValue::from_str(&chat_id.to_string()) {
        response.headers_mut().insert("x-tuiai-chat-id", value);
    }
    response
}

fn event_stream(
    mut ev_rx: mpsc::Receiver<AgentEvent>,
    confirm_tx: mpsc::Sender<ConfirmDecision>,
    confirms: Arc<Mutex<HashMap<u64, PendingConfirm>>>,
    auto_approve: bool,
    build: bool,
    chat_id: u64,
    guard: ChatGuard,
) -> impl Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
        let _guard = guard;
        while let Some(ev) = ev_rx.recv().await {
            if let AgentEvent::ConfirmRequired { id, calls } = &ev {
                if auto_approve {
                    for call in calls {
                        tuiai_core::audit::record(
                            if build { "build" } else { "plan" },
                            &call.name,
                            "auto-approved",
                            &call.args,
                        );
                    }
                    let _ = confirm_tx.send(ConfirmDecision { id: *id, approved: true, always: false }).await;
                    let text = serde_json::to_string(&ev).unwrap_or_default();
                    yield Ok(Event::default().event("agent").data(text));
                    continue;
                }
                let (tx, rx) = oneshot::channel();
                let orig_id = *id;
                let key = confirm_key(chat_id, orig_id);
                confirms.lock().await.insert(key, PendingConfirm { tx, calls: calls.clone(), build, orig_id });
                let confirm_tx = confirm_tx.clone();
                tokio::spawn(async move {
                    if let Ok(approved) = rx.await {
                        let _ = confirm_tx.send(ConfirmDecision { id: orig_id, approved, always: false }).await;
                    }
                });
                let mut fwd = ev.clone();
                if let AgentEvent::ConfirmRequired { id, .. } = &mut fwd {
                    *id = key;
                }
                let text = serde_json::to_string(&fwd).unwrap_or_default();
                yield Ok(Event::default().event("agent").data(text));
                continue;
            }
            let text = serde_json::to_string(&ev).unwrap_or_default();
            yield Ok(Event::default().event("agent").data(text));
            if matches!(ev, AgentEvent::TurnEnd { .. }) {
                break;
            }
        }
    }
}

async fn collect_turn(
    mut ev_rx: mpsc::Receiver<AgentEvent>,
    confirm_tx: mpsc::Sender<ConfirmDecision>,
    auto_approve: bool,
    build: bool,
) -> Value {
    let mut reply = String::new();
    let mut usage: Option<Value> = None;
    let mut changed_files: Vec<String> = vec![];
    let mut notices: Vec<Value> = vec![];
    let mut ok = true;

    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::TextDelta { text } => reply.push_str(&text),
            AgentEvent::ConfirmRequired { id, calls } => {
                if auto_approve {
                    for call in &calls {
                        tuiai_core::audit::record(
                            if build { "build" } else { "plan" },
                            &call.name,
                            "auto-approved",
                            &call.args,
                        );
                    }
                }
                let _ = confirm_tx
                    .send(ConfirmDecision {
                        id,
                        approved: auto_approve,
                        always: false,
                    })
                    .await;
            }
            AgentEvent::Usage {
                input_tokens,
                output_tokens,
                model,
            } => {
                usage = Some(json!({
                    "prompt_tokens": input_tokens,
                    "completion_tokens": output_tokens,
                    "total_tokens": input_tokens + output_tokens,
                    "model": model,
                }));
            }
            AgentEvent::Changed { files } => changed_files.extend(files),
            AgentEvent::Notice { level, message } => {
                notices.push(json!({"level": level_name(level), "message": message}));
            }
            AgentEvent::Fatal { message } => {
                ok = false;
                notices.push(json!({"level": "error", "message": message}));
            }
            AgentEvent::TurnEnd {
                ok: turn_ok,
                reply: final_reply,
            } => {
                ok = turn_ok;
                if !final_reply.is_empty() {
                    reply = final_reply;
                }
                break;
            }
            _ => {}
        }
    }

    changed_files.sort();
    changed_files.dedup();
    json!({
        "ok": ok,
        "reply": reply,
        "usage": usage,
        "changed_files": changed_files,
        "notices": notices,
    })
}

fn level_name(level: Level) -> &'static str {
    match level {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    }
}

#[derive(Deserialize)]
pub struct ConfirmBody {
    pub approved: bool,
}

async fn confirm(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    body: Json<ConfirmBody>,
) -> Result<Json<Value>, ApiError> {
    require_auth(&state, &headers).await?;
    let sender = state.confirms.lock().await.remove(&id);
    match sender {
        Some(pending) => {
            let outcome = if body.approved { "approved" } else { "denied" };
            for call in &pending.calls {
                tuiai_core::audit::record(
                    if pending.build { "build" } else { "plan" },
                    &call.name,
                    outcome,
                    &call.args,
                );
            }
            let _ = pending.tx.send(body.approved);
            Ok(Json(json!({"ok": true})))
        }
        None => Err(ApiError::not_found(format!("approval '{id}' not found"))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn test_state() -> AppState {
        let cfg = Config {
            token: "test-token".into(),
            ..Config::default()
        };
        AppState {
            cfg: Arc::new(Mutex::new(cfg)),
            confirms: Arc::new(Mutex::new(HashMap::new())),
            chats: Arc::new(StdMutex::new(HashMap::new())),
        }
    }

    #[test]
    fn confirm_keys_are_namespaced_per_chat() {
        assert_ne!(confirm_key(1, 1), confirm_key(2, 1));
        assert_eq!(confirm_key(1, 1), (1 << 32) | 1);
        assert_eq!(confirm_key(3, 7), (3 << 32) | 7);
        assert_eq!(confirm_key(2, 1) & 0xFFFF_FFFF, 1);
    }

    #[tokio::test]
    async fn native_capabilities_requires_bearer() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/capabilities")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn native_capabilities_is_public_with_bearer() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/api/v1/capabilities")
                    .header("authorization", "Bearer test-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn openapi_requires_bearer() {
        let response = router(test_state())
            .oneshot(
                Request::builder()
                    .uri("/openapi.json")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    }
}
