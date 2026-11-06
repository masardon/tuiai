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
