use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use axum::extract::Path;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::routing::{get, post};
use axum::{Json, Router};
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::{oneshot, Mutex};

use tuiai_core::agent::Agent;
use tuiai_core::config::Config;
use tuiai_core::protocol::{AgentEvent, ConfirmCall, ConfirmDecision};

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
}

#[derive(Deserialize)]
pub struct ChatBody {
    pub prompt: String,
    pub session: Option<String>,
    pub build: Option<bool>,
    pub model: Option<String>,
    pub auto_approve: Option<bool>,
    pub resume: Option<bool>,
}

async fn check_auth(state: &AppState, headers: &HeaderMap) -> StatusCode {
    let token = state.cfg.lock().await.token.clone();
    if token.is_empty() {
        return StatusCode::INTERNAL_SERVER_ERROR;
    }
    match headers
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        Some(t) if t == token => StatusCode::OK,
        _ => StatusCode::UNAUTHORIZED,
    }
}

pub async fn serve(mut cfg: Config, port: u16, token_arg: Option<String>) -> Result<(), String> {
    if let Some(t) = token_arg {
        cfg.token = t;
    }
    if cfg.token.is_empty() {
        let t = format!("tuiai-{}", tuiai_core::util::new_id());
        cfg.token = t.clone();
        let _ = cfg.save();
        println!("[tuiai-serve] generated local API token: {t}");
    }
    println!("[tuiai-serve] listening on 127.0.0.1:{port} (auth: Bearer token)");
    let state = AppState {
        cfg: Arc::new(Mutex::new(cfg)),
        confirms: Arc::new(Mutex::new(HashMap::new())),
    };
    let app = Router::new()
        .route("/health", get(health))
        .route("/models", get(models))
        .route("/sessions", get(sessions))
        .route("/mcp/approvals", get(approvals))
        .route("/chat", post(chat))
        .route("/confirm/:id", post(confirm))
        .with_state(state);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| e.to_string())?;
    axum::serve(listener, app)
        .await
        .map_err(|e| e.to_string())?;
    Ok(())
}

async fn health() -> Json<Value> {
    Json(json!({"ok": true, "service": "tuiai"}))
}

async fn models(
    state: axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if check_auth(&state, &headers).await != StatusCode::OK {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let cfg = state.cfg.lock().await.clone();
    let agent = Agent::new(cfg);
    let list = agent.provider.list_models().await;
    Ok(Json(
        json!({"models": list, "active": agent.provider.model()}),
    ))
}

async fn sessions(
    state: axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if check_auth(&state, &headers).await != StatusCode::OK {
        return Err(StatusCode::UNAUTHORIZED);
    }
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

async fn approvals(
    state: axum::extract::State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Value>, StatusCode> {
    if check_auth(&state, &headers).await != StatusCode::OK {
        return Err(StatusCode::UNAUTHORIZED);
    }
    Ok(Json(json!({"approvals": tuiai_core::audit::read(200)})))
}

async fn chat(
    state: axum::extract::State<AppState>,
    headers: HeaderMap,
    body: Json<ChatBody>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    if check_auth(&state, &headers).await != StatusCode::OK {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let cfg = state.cfg.lock().await.clone();
    let mut agent = Agent::new(cfg);
    if let Some(m) = &body.model {
        let _ = agent.set_model(m);
    }
    agent.build_mode = body.build.unwrap_or(agent.build_mode);
    if body.resume != Some(false) {
        let _ = agent.ensure_session(body.session.as_deref());
    } else if let Some(tag) = &body.session {
        agent.new_session(Some(tag), &body.prompt.chars().take(60).collect::<String>());
    }
    let auto_approve = body.auto_approve.unwrap_or(false);
    let build = agent.build_mode;
    let chat_id = CHAT_SEQ.fetch_add(1, Ordering::Relaxed);
    let (ev_tx, ev_rx) = tokio::sync::mpsc::channel::<AgentEvent>(256);
    let (confirm_tx, confirm_rx) = tokio::sync::mpsc::channel::<ConfirmDecision>(8);
    let confirms = state.confirms.clone();
    tokio::spawn(async move {
        let _ = agent.run_turn(&body.prompt, ev_tx, Some(confirm_rx)).await;
    });
    let stream = async_stream(ev_rx, confirm_tx, confirms, auto_approve, build, chat_id);
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

fn async_stream(
    mut ev_rx: tokio::sync::mpsc::Receiver<AgentEvent>,
    confirm_tx: tokio::sync::mpsc::Sender<ConfirmDecision>,
    confirms: Arc<Mutex<HashMap<u64, PendingConfirm>>>,
    auto_approve: bool,
    build: bool,
    chat_id: u64,
) -> impl Stream<Item = Result<Event, Infallible>> {
    async_stream::stream! {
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

#[derive(Deserialize)]
pub struct ConfirmBody {
    pub approved: bool,
}

async fn confirm(
    state: axum::extract::State<AppState>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    body: Json<ConfirmBody>,
) -> Result<Json<Value>, StatusCode> {
    if check_auth(&state, &headers).await != StatusCode::OK {
        return Err(StatusCode::UNAUTHORIZED);
    }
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
        None => Err(StatusCode::NOT_FOUND),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn confirm_keys_are_namespaced_per_chat() {
        assert_ne!(confirm_key(1, 1), confirm_key(2, 1));
        assert_eq!(confirm_key(1, 1), (1 << 32) | 1);
        assert_eq!(confirm_key(3, 7), (3 << 32) | 7);
        assert_eq!(confirm_key(2, 1) & 0xFFFF_FFFF, 1);
    }
}
