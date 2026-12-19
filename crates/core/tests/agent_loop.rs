use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use tuiai_core::agent::Agent;
use tuiai_core::protocol::AgentEvent;

static GLOBAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

async fn mock_server(responses: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for resp in responses {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 8192];
            let _ = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await;
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = tokio::time::timeout(Duration::from_millis(300), sock.read(&mut buf)).await;
            sock.shutdown().await.ok();
        }
    });
    format!("http://{}", addr)
}

fn chunked(lines: &[String]) -> String {
    let mut out = String::new();
    for line in lines {
        let payload = format!("{}\n", line);
        out.push_str(&format!("{:x}\r\n{}\r\n", payload.len(), payload));
    }
    out.push_str("0\r\n\r\n");
    out
}

fn sse(lines: &[String]) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{}", chunked(lines))
}

fn delta(content: &str) -> String {
    let v = serde_json::json!({"choices":[{"delta":{"content":content},"finish_reason":null}]});
    format!("data: {v}")
}

fn tool_call_delta(index: u64, id: &str, name: &str, args: &str) -> String {
    let v = serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":index,"id":id,"function":{"name":name,"arguments":args}}]}}]});
    format!("data: {v}")
}

fn tool_args_delta(index: u64, args: &str) -> String {
    let v = serde_json::json!({"choices":[{"delta":{"tool_calls":[{"index":index,"function":{"arguments":args}}]}}]});
    format!("data: {v}")
}

fn finish(reason: &str) -> String {
    let v = serde_json::json!({"choices":[{"delta":{},"finish_reason":reason}]});
    format!("data: {v}")
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn agent_tool_round_trip() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("hello.txt"), "hello from the file").unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let read_args = serde_json::json!({"path": "hello.txt"}).to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "read_file", &read_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[
        delta("The file says: hello from the file"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![round1, round2]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;

    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    let handle = tokio::spawn(async move {
        agent
            .run_turn("read the file", ev_tx, Some(confirm_rx))
            .await
    });

    let mut tool_results = vec![];
    let mut final_reply = String::new();
    let mut saw_turn_end_ok = false;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::ToolResult { ok, result, .. } => tool_results.push((ok, result)),
            AgentEvent::TurnEnd { ok, reply } => {
                saw_turn_end_ok = ok;
                final_reply = reply;
            }
            _ => {}
        }
    }
    handle.await.unwrap().unwrap();

    assert!(saw_turn_end_ok, "turn should end ok");
    assert_eq!(tool_results.len(), 1);
    assert!(tool_results[0].0, "read_file is safe and should succeed");
    assert!(tool_results[0].1.contains("hello from the file"));
    assert!(final_reply.contains("hello from the file"));

    let store = tuiai_core::store::Store::open();
    let conv = store
        .last_conv_in_workspace("")
        .expect("conversation persisted");
    let msgs = store.get_msgs(&conv.id);
    assert!(msgs
        .iter()
        .any(|(r, c)| r == "user" && c.contains("read the file")));
    assert!(msgs
        .iter()
        .any(|(r, c)| r == "assistant" && c.contains("hello from the file")));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn split_tool_args_accumulate() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "AAA").unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let round1 = sse(&[
        tool_call_delta(0, "call_1", "read_file", r#"{"path":"a.tx"#),
        tool_args_delta(0, r#"t"}"#),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[delta("done"), finish("stop"), "data: [DONE]".to_string()]);
    let base = mock_server(vec![round1, round2]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;
    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("go", ev_tx, Some(confirm_rx)).await });

    let mut ok_results = 0;
    while let Some(ev) = ev_rx.recv().await {
        if let AgentEvent::ToolResult { ok, .. } = ev {
            if ok {
                ok_results += 1;
            }
        }
    }
    assert_eq!(ok_results, 1, "split JSON args should assemble and execute");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn todo_write_emits_todos_event() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let todo_args = serde_json::json!({"todos":[
        {"content":"map the codebase","status":"completed"},
        {"content":"write the sidebar","status":"in_progress"},
        {"content":"update docs","status":"pending"}
    ]})
    .to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "todo_write", &todo_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[
        delta("checklist saved"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![round1, round2]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = false;
    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let todos = agent.todos.clone();
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("plan it", ev_tx, Some(confirm_rx)).await });

    let mut todos_events = 0;
    let mut ok_results = 0;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::Todos { items } => {
                todos_events += 1;
                assert_eq!(items.len(), 3);
                assert_eq!(items[0].status, tuiai_core::protocol::TodoStatus::Completed);
                assert_eq!(
                    items[1].status,
                    tuiai_core::protocol::TodoStatus::InProgress
                );
                assert_eq!(items[2].status, tuiai_core::protocol::TodoStatus::Pending);
                assert_eq!(items[1].content, "write the sidebar");
            }
            AgentEvent::ToolResult { ok: true, .. } => {
                ok_results += 1;
            }
            AgentEvent::ToolResult { .. } => {}
            _ => {}
        }
    }
    assert_eq!(
        ok_results, 1,
        "todo_write is safe and should run in plan mode"
    );
    assert_eq!(todos_events, 1);
    assert_eq!(todos.lock().unwrap().len(), 3);
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn stop_flag_aborts_confirm_wait() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let write_args = serde_json::json!({"path": "out.txt", "content": "x"}).to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "write_file", &write_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[delta("gave up"), finish("stop"), "data: [DONE]".to_string()]);
    let base = mock_server(vec![round1, round2]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;
    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let stop = agent.stop_handle();
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("write it", ev_tx, Some(confirm_rx)).await });

    let mut declined = false;
    let mut turn_ended = false;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::ConfirmRequired { .. } => {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
            AgentEvent::ToolResult { ok, result, .. } => {
                if !ok && result.contains("declined") {
                    declined = true;
                }
            }
            AgentEvent::TurnEnd { .. } => turn_ended = true,
            _ => {}
        }
    }
    assert!(declined, "stop during confirm should decline the batch");
    assert!(turn_ended, "turn should end instead of hanging");
    assert!(!dir.join("out.txt").exists(), "nothing should be written");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn parallel_tool_batch_preserves_order() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent5-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "AAA").unwrap();
    std::fs::write(dir.join("b.txt"), "BBB").unwrap();
    std::fs::write(dir.join("c.txt"), "CCC").unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let args = |p: &str| serde_json::json!({"path": p}).to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "read_file", &args("a.txt")),
        tool_call_delta(1, "call_2", "read_file", &args("b.txt")),
        tool_call_delta(2, "call_3", "read_file", &args("c.txt")),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[
        delta("all read"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![round1, round2]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;
    cfg.parallel_tools = 2;
    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("read all", ev_tx, Some(confirm_rx)).await });

    let mut results = vec![];
    while let Some(ev) = ev_rx.recv().await {
        if let AgentEvent::ToolResult { ok, result, .. } = ev {
            results.push((ok, result));
        }
    }
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|(ok, _)| *ok));
    assert!(results[0].1.contains("AAA"));
    assert!(results[1].1.contains("BBB"));
    assert!(results[2].1.contains("CCC"));
    std::fs::remove_dir_all(&dir).ok();
}

#[allow(clippy::field_reassign_with_default)]
fn mock_cfg(base: String) -> tuiai_core::config::Config {
    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-x".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;
    cfg
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn spawn_agent_returns_child_reply_and_tags_session() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent6-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let spawn_args = serde_json::json!({"prompt": "just say pong"}).to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "spawn_agent", &spawn_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let child_round = sse(&[delta("pong"), finish("stop"), "data: [DONE]".to_string()]);
    let round2 = sse(&[
        delta("subagent said pong"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![round1, child_round, round2]).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("delegate", ev_tx, Some(confirm_rx)).await });

    let mut results = vec![];
    while let Some(ev) = ev_rx.recv().await {
        if let AgentEvent::ToolResult { ok, result, .. } = ev {
            results.push((ok, result));
        }
    }
    assert_eq!(results.len(), 1);
    assert!(results[0].0, "spawn_agent is safe and should succeed");
    assert!(results[0].1.contains("pong"), "got: {}", results[0].1);

    let store = tuiai_core::store::Store::open();
    let sub = store
        .conv_by_tag("subagent-call_1", "")
        .expect("subagent session tagged and persisted");
    assert!(sub.title.contains("just say pong"));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn subagents_cannot_spawn_subagents() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent7-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let spawn_args = serde_json::json!({"prompt": "try nesting"}).to_string();
    let round1 = sse(&[
        tool_call_delta(0, "call_1", "spawn_agent", &spawn_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let child_tool = sse(&[
        tool_call_delta(0, "call_1", "spawn_agent", &spawn_args),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let child_final = sse(&[
        delta("nested spawn blocked"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let round2 = sse(&[delta("done"), finish("stop"), "data: [DONE]".to_string()]);
    let base = mock_server(vec![round1, child_tool, child_final, round2]).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("delegate", ev_tx, Some(confirm_rx)).await });

    let mut results = vec![];
    let mut turn_ok = false;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::ToolResult { ok, result, .. } => results.push((ok, result)),
            AgentEvent::TurnEnd { ok, .. } => turn_ok = ok,
            _ => {}
        }
    }
    assert_eq!(results.len(), 1);
    assert!(results[0].0);
    assert!(results[0].1.contains("blocked"), "got: {}", results[0].1);
    assert!(turn_ok);

    let store = tuiai_core::store::Store::open();
    assert!(store.conv_by_tag("subagent-call_1", "").is_some());
    assert!(
        store.conv_by_tag("subagent-call_1-call_1", "").is_none(),
        "grandchild must never be created"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn subagent_concurrency_cap_enforced() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent8-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let mut round1_lines = vec![];
    for i in 0..5u64 {
        let args = serde_json::json!({"prompt": format!("task {i}")}).to_string();
        round1_lines.push(tool_call_delta(
            i,
            &format!("call_{}", i + 1),
            "spawn_agent",
            &args,
        ));
    }
    round1_lines.push(finish("tool_calls"));
    round1_lines.push("data: [DONE]".to_string());
    let round1 = sse(&round1_lines);
    let mut responses = vec![round1];
    for i in 0..4 {
        responses.push(sse(&[
            delta(&format!("report {i}")),
            finish("stop"),
            "data: [DONE]".to_string(),
        ]));
    }
    responses.push(sse(&[
        delta("collected"),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]));
    let base = mock_server(responses).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(256);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("fan out", ev_tx, Some(confirm_rx)).await });

    let mut ok_count = 0;
    let mut capped = 0;
    while let Some(ev) = ev_rx.recv().await {
        if let AgentEvent::ToolResult { ok, result, .. } = ev {
            if result.contains("too many concurrent subagents") {
                capped += 1;
            } else if ok {
                ok_count += 1;
            }
        }
    }
    assert_eq!(ok_count, 4, "four children should complete");
    assert_eq!(capped, 1, "the fifth spawn should be capped, got {capped}");
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn thinking_only_reply_is_displayed() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent9-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let ndjson = [
        r#"{"model":"m","created_at":"t","message":{"role":"assistant","thinking":"the direct answer is 42"},"done":false}"#.to_string(),
        r#"{"model":"m","created_at":"t","message":{"role":"assistant","content":""},"done":true,"done_reason":"stop","prompt_eval_count":5,"eval_count":7}"#.to_string(),
    ];
    let resp = sse(&ndjson);
    let show = sse(&[r#"{"capabilities":[]}"#.to_string()]);
    let base = mock_server(vec![show, resp]).await;

    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "m".into(),
            api_key: String::new(),
            kind: Some("ollama".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 1;
    cfg.tools_enabled = true;
    let mut agent = Agent::new(cfg);
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move {
        agent
            .run_turn("meaning of life", ev_tx, Some(confirm_rx))
            .await
    });

    let mut text_deltas = vec![];
    let mut turn_ok = false;
    let mut fatal = false;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::TextDelta { text } => text_deltas.push(text),
            AgentEvent::TurnEnd { ok, .. } => turn_ok = ok,
            AgentEvent::Fatal { .. } => fatal = true,
            _ => {}
        }
    }
    assert!(!fatal, "thinking-only streams must not error");
    assert!(turn_ok, "turn should end ok");
    let joined: String = text_deltas.concat();
    assert!(
        joined.contains("the direct answer is 42"),
        "thinking text should surface as the reply, got: {joined}"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn stop_interrupts_silent_stream() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent10-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut sock, _) = listener.accept().await.unwrap();
        let mut buf = vec![0u8; 8192];
        let _ = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await;
        tokio::time::sleep(Duration::from_secs(30)).await;
        let _ = sock.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await;
    });
    let base = format!("http://{addr}");

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    std::env::set_current_dir(&dir).unwrap();

    let stop = agent.stop_handle();
    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move { agent.run_turn("hello", ev_tx, Some(confirm_rx)).await });

    tokio::time::sleep(Duration::from_millis(600)).await;
    stop.store(true, std::sync::atomic::Ordering::SeqCst);

    let started = std::time::Instant::now();
    let mut turn_ended = false;
    while let Some(ev) = ev_rx.recv().await {
        if matches!(ev, AgentEvent::TurnEnd { .. }) {
            turn_ended = true;
            break;
        }
    }
    assert!(turn_ended, "turn should end after stop");
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "stop must not wait for the 240s idle timeout, took {:?}",
        started.elapsed()
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn stateless_tools_off_ignores_tool_calls_and_skips_store() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent-stateless-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let round = sse(&[
        tool_call_delta(0, "call_1", "read_file", r#"{"path":"hello.txt"}"#),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![round]).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    agent.set_stateless(true);
    agent.set_tools_enabled(false);
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move {
        agent
            .run_turn("do not touch files", ev_tx, Some(confirm_rx))
            .await
    });

    let mut saw_tool_result = false;
    let mut turn_ok = false;
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::ToolResult { .. } => saw_tool_result = true,
            AgentEvent::TurnEnd { ok, .. } => turn_ok = true && ok,
            _ => {}
        }
    }

    assert!(
        !saw_tool_result,
        "tools=false must never execute tool calls"
    );
    assert!(turn_ok, "turn should still finish successfully");
    let store = tuiai_core::store::Store::open();
    assert!(
        store.last_conv_in_workspace("").is_none(),
        "stateless turns must not create a conversation"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn declined_batch_sends_declined_system_message() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent-declined-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let r1 = sse(&[
        tool_call_delta(
            0,
            "c1",
            "write_file",
            r#"{"path":"a.txt","content":"hi"}"#,
        ),
        finish("tool_calls"),
        "data: [DONE]".to_string(),
    ]);
    let r2 = sse(&[
        r#"data: {"choices":[{"delta":{"content":"Understood, skipped."}}]}"#.to_string(),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![r1, r2]).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    agent.set_stateless(true);
    agent.build_mode = true;
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (confirm_tx, confirm_rx) = mpsc::channel(4);
    let handle = tokio::spawn(async move {
        let _ = agent.run_turn("write a.txt", ev_tx, Some(confirm_rx)).await;
        agent
    });
    while let Some(ev) = ev_rx.recv().await {
        if let AgentEvent::ConfirmRequired { id, .. } = ev {
            let _ = confirm_tx
                .send(tuiai_core::protocol::ConfirmDecision {
                    id,
                    approved: false,
                    always: false,
                })
                .await;
        }
    }
    let agent = handle.await.unwrap();
    assert!(!dir.join("a.txt").exists());
    assert!(agent
        .messages
        .iter()
        .any(|m| m.content.contains("DECLINED this batch")));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default, clippy::await_holding_lock)]
async fn truncated_length_triggers_continuation() {
    let _g = GLOBAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = std::env::temp_dir().join(format!("tuiai-agent-length-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let r1 = sse(&[
        r#"data: {"choices":[{"delta":{"content":"part 1 "}}]}"#.to_string(),
        finish("length"),
        "data: [DONE]".to_string(),
    ]);
    let r2 = sse(&[
        r#"data: {"choices":[{"delta":{"content":"part 2"}}]}"#.to_string(),
        finish("stop"),
        "data: [DONE]".to_string(),
    ]);
    let base = mock_server(vec![r1, r2]).await;

    let mut agent = Agent::new(mock_cfg(base));
    agent.workspace = None;
    agent.set_stateless(true);
    std::env::set_current_dir(&dir).unwrap();

    let (ev_tx, mut ev_rx) = mpsc::channel(128);
    let (_confirm_tx, confirm_rx) = mpsc::channel(4);
    tokio::spawn(async move {
        agent
            .run_turn("write long doc", ev_tx, Some(confirm_rx))
            .await
    });

    let mut saw_warn = false;
    let mut text = String::new();
    while let Some(ev) = ev_rx.recv().await {
        match ev {
            AgentEvent::Notice { message, .. } if message.contains("token limit") => {
                saw_warn = true
            }
            AgentEvent::TextDelta { text: t } => text.push_str(&t),
            _ => {}
        }
    }
    assert!(saw_warn, "expected token limit continuation notice");
    assert!(text.contains("part 1") && text.contains("part 2"));
    std::fs::remove_dir_all(&dir).ok();
}
