use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

use tuiai_core::backend::{ChatRequest, Provider, StreamEvent};

async fn mock_server(responses: Vec<String>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for resp in responses {
            let (mut sock, _) = listener.accept().await.expect("accept");
            let mut buf = vec![0u8; 4096];
            let _ = tokio::time::timeout(Duration::from_secs(2), sock.read(&mut buf)).await;
            sock.write_all(resp.as_bytes()).await.unwrap();
            let _ = tokio::time::timeout(Duration::from_millis(200), sock.read(&mut buf)).await;
            sock.shutdown().await.ok();
        }
    });
    format!("http://{}", addr)
}

fn sse_response(body: &str) -> String {
    format!("HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n{body}")
}

fn chunked(lines: &[&str]) -> String {
    let mut out = String::new();
    for line in lines {
        let payload = format!("{}\n", line);
        out.push_str(&format!("{:x}\r\n{}\r\n", payload.len(), payload));
    }
    out.push_str("0\r\n\r\n");
    out
}

fn openai_provider(base: String) -> Provider {
    let cfg = test_config(base);
    Provider::from_config(&cfg)
}

#[allow(clippy::field_reassign_with_default)]
fn test_config(base: String) -> tuiai_core::config::Config {
    std::env::set_var(
        "TUIAI_CONFIG_DIR",
        format!("/tmp/tuiai-test-{}", std::process::id()),
    );
    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "test-model".into(),
            api_key: "sk-test".into(),
            kind: Some("openai".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 2;
    cfg.retry_delay_ms = 10;
    cfg
}

async fn collect(
    mut rx: tuiai_core::backend::EventRx,
) -> Vec<Result<StreamEvent, tuiai_core::backend::BError>> {
    let mut out = vec![];
    while let Some(evt) = rx.recv().await {
        out.push(evt);
    }
    out
}

#[tokio::test]
async fn openai_stream_text_tools_usage_finish() {
    let body = chunked(&[
        r#"data: {"choices":[{"delta":{"content":"Hel"},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"content":"lo"},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"pa"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"th\":\"a.py\"}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}]}"#,
        r#"data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}"#,
        "data: [DONE]",
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = openai_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let texts: String = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, "Hello");
    assert!(events
        .iter()
        .any(|e| matches!(e, Ok(StreamEvent::ToolCallStart { name, .. }) if name == "read_file")));
    assert!(events.iter().any(
        |e| matches!(e, Ok(StreamEvent::ToolCallDelta { json, .. }) if json.contains("a.py"))
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Usage {
            input: 10,
            output: 5
        })
    )));
    assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::Finish(f)) if f == &tuiai_core::backend::FinishReason::ToolUse)));
}

#[tokio::test]
async fn midstream_error_event_is_surfaced_not_swallowed() {
    let body =
        chunked(&[r#"data: {"error":{"message":"overloaded_error","type":"overloaded_error"}}"#]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = openai_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let saw_error = events.iter().any(|e| match e {
        Err(err) => err.message.contains("overloaded"),
        _ => false,
    });
    assert!(
        saw_error,
        "stream error must surface as Err, got: {events:?}"
    );
    let saw_text = events.iter().any(|e| matches!(e, Ok(StreamEvent::Text(_))));
    assert!(!saw_text);
}

#[tokio::test]
async fn clean_but_empty_stream_is_transient_error() {
    let body = chunked(&[
        r#"data: {"choices":[{"delta":{"role":"assistant"}}]}"#,
        r#"data: {"choices":[],"usage":{"prompt_tokens":3,"completion_tokens":0}}"#,
        "data: [DONE]",
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = openai_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let empty_err = events.iter().any(|e| match e {
        Err(err) => err.transient && err.message.contains("empty response"),
        _ => false,
    });
    assert!(
        empty_err,
        "usage-only stream must trigger empty-response error, got: {events:?}"
    );
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default)]
async fn anthropic_message_start_only_is_transient_error() {
    let body = chunked(&[
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":25}}}"#,
        r#"data: {"type":"ping"}"#,
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    std::env::set_var(
        "TUIAI_CONFIG_DIR",
        format!("/tmp/tuiai-test-{}", std::process::id()),
    );
    let mut cfg = tuiai_core::config::Config::default();
    cfg.backend = "mock".into();
    cfg.backends.insert(
        "mock".into(),
        tuiai_core::config::BackendProfile {
            base_url: base,
            model: "claude-3-5-sonnet".into(),
            api_key: "sk-ant-test".into(),
            kind: Some("anthropic".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    cfg.retries = 2;
    cfg.retry_delay_ms = 10;
    let provider = Provider::from_config(&cfg);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let empty_err = events.iter().any(|e| match e {
        Err(err) => err.transient,
        _ => false,
    });
    assert!(
        empty_err,
        "message_start with no content must be transient error, got: {events:?}"
    );
}

#[tokio::test]
async fn retry_after_429_then_success() {
    let body = r#"{"error":"slow"}"#;
    let busy = format!("HTTP/1.1 429 Too Many Requests\r\nRetry-After: 0\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body);
    let ok = sse_response(&chunked(&[
        r#"data: {"choices":[{"delta":{"content":"ok"},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        "data: [DONE]",
    ]));
    let base = mock_server(vec![busy, ok]).await;
    let provider = openai_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::Text(t)) if t == "ok")),
        "second attempt should succeed: {events:?}"
    );
}

#[tokio::test]
async fn stream_options_self_heal_on_400() {
    let body = r#"{"error":{"message":"stream_options is not supported"}}"#;
    let reject = format!(
        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    let ok = sse_response(&chunked(&[
        r#"data: {"choices":[{"delta":{"content":"healed"},"finish_reason":null}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"stop"}]}"#,
        "data: [DONE]",
    ]));
    let base = mock_server(vec![reject, ok]).await;
    let provider = openai_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(
        events
            .iter()
            .any(|e| matches!(e, Ok(StreamEvent::Text(t)) if t == "healed")),
        "self-heal retry should succeed: {events:?}"
    );
}

fn gemini_provider(base: String) -> Provider {
    let mut cfg = test_config(base);
    let prof = cfg.backends.get_mut("mock").unwrap();
    prof.kind = Some("gemini".into());
    prof.base_url = format!("{}/v1beta", prof.base_url);
    Provider::from_config(&cfg)
}

fn json_response(body: &str) -> String {
    format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    )
}

#[tokio::test]
async fn gemini_stream_text_usage_finish() {
    let body = chunked(&[
        r#"data: {"candidates":[{"content":{"parts":[{"text":"Hel"}]}}]}"#,
        r#"data: {"candidates":[{"content":{"parts":[{"text":"lo"}]}}],"finishReason":"STOP","usageMetadata":{"promptTokenCount":7,"candidatesTokenCount":2,"totalTokenCount":9}}"#,
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = gemini_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let texts: String = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, "Hello");
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Usage {
            input: 7,
            output: 2
        })
    )));
    assert!(events.iter().any(
        |e| matches!(e, Ok(StreamEvent::Finish(f)) if f == &tuiai_core::backend::FinishReason::Stop)
    ));
}

#[tokio::test]
async fn gemini_function_call_forces_tool_use() {
    let body = chunked(&[
        r#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"name":"read_file","args":{"path":"a.py"}}}]}}]}"#,
        r#"data: {"candidates":[{"content":{"parts":[]},"finishReason":"STOP"}],"usageMetadata":{"promptTokenCount":3,"candidatesTokenCount":1}}"#,
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = gemini_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(events
        .iter()
        .any(|e| matches!(e, Ok(StreamEvent::ToolCallStart { name, .. }) if name == "read_file")));
    assert!(events.iter().any(
        |e| matches!(e, Ok(StreamEvent::ToolCallDelta { json, .. }) if json.contains("a.py"))
    ));
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Finish(f)) if f == &tuiai_core::backend::FinishReason::ToolUse
    )));
}

#[tokio::test]
async fn gemini_captures_thought_signature_on_function_call() {
    let body = chunked(&[
        r#"data: {"candidates":[{"content":{"parts":[{"functionCall":{"id":"fc_9","name":"read_file","args":{"path":"lib.rs"}},"thoughtSignature":"opaque_sig_99"}]}}]}"#,
        r#"data: {"candidates":[{"content":{"parts":[]},"finishReason":"STOP"}]}"#,
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = gemini_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::ToolCallSignature { index: 0, signature }) if signature == "opaque_sig_99"
    )));
}

#[tokio::test]
async fn gemini_blocked_prompt_is_an_error() {
    let body = chunked(&[r#"data: {"promptFeedback":{"blockReason":"SAFETY"}}"#]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let provider = gemini_provider(base);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(events
        .iter()
        .any(|e| matches!(e, Err(err) if err.message.contains("blocked"))));
}

#[tokio::test]
async fn gemini_list_models_filters_generate_content() {
    let body = r#"{"models":[{"name":"models/gemini-2.5-flash","supportedGenerationMethods":["generateContent","countTokens"]},{"name":"models/text-embedding-004","supportedGenerationMethods":["embedContent"]}]}"#;
    let base = mock_server(vec![json_response(body)]).await;
    let provider = gemini_provider(base);
    let models = provider.list_models().await;
    assert_eq!(models, vec!["gemini-2.5-flash".to_string()]);
}

#[tokio::test]
#[allow(clippy::field_reassign_with_default)]
async fn magnitude_streams_text_and_tool_calls_over_openai_compat() {
    let body = chunked(&[
        r#"data: {"choices":[{"delta":{"content":"Hi "}}]}"#,
        r#"data: {"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call_1","function":{"name":"read_file","arguments":"{\"path\":\"a.rs\"}"}}]}}]}"#,
        r#"data: {"choices":[{"delta":{},"finish_reason":"tool_calls"}],"usage":{"prompt_tokens":5,"completion_tokens":4}}"#,
        "data: [DONE]",
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let mut cfg = tuiai_core::config::Config {
        backend: "magnitude".into(),
        ..Default::default()
    };
    cfg.upsert_backend(
        "magnitude",
        tuiai_core::config::BackendProfile {
            base_url: base, // intentionally omit /inference/v1 to verify normalization
            model: "local-mag-model".into(),
            api_key: String::new(),
            kind: Some("magnitude".into()),
            reasoning_effort: None,
            max_tokens: None,
        },
    );
    let provider = tuiai_core::backend::Provider::from_config(&cfg);
    assert!(provider.is_local());
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    let texts: String = events
        .iter()
        .filter_map(|e| match e {
            Ok(StreamEvent::Text(t)) => Some(t.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, "Hi ");
    assert!(events
        .iter()
        .any(|e| matches!(e, Ok(StreamEvent::ToolCallStart { name, .. }) if name == "read_file")));
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Finish(f)) if f == &tuiai_core::backend::FinishReason::ToolUse
    )));
}

#[tokio::test]
async fn anthropic_content_block_start_emits_tool_call() {
    let body = chunked(&[
        r#"data: {"type":"message_start","message":{"usage":{"input_tokens":10}}}"#,
        r#"data: {"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"toolu_123","name":"read_file"}}"#,
        r#"data: {"type":"content_block_delta","index":0,"delta":{"type":"input_json_delta","partial_json":"{\"path\":\"main.rs\"}"}}"#,
        r#"data: {"type":"message_delta","delta":{"stop_reason":"tool_use"},"usage":{"output_tokens":7}}"#,
        r#"data: {"type":"message_stop"}"#,
    ]);
    let base = mock_server(vec![sse_response(&body)]).await;
    let mut cfg = test_config(base);
    cfg.backends.get_mut("mock").unwrap().kind = Some("anthropic".into());
    let provider = Provider::from_config(&cfg);
    let rx = provider.chat_stream(ChatRequest::default()).await.unwrap();
    let events = collect(rx).await;
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::ToolCallStart { id, name, .. }) if id == "toolu_123" && name == "read_file"
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::ToolCallDelta { json, .. }) if json.contains("main.rs")
    )));
    assert!(events.iter().any(|e| matches!(
        e,
        Ok(StreamEvent::Finish(f)) if f == &tuiai_core::backend::FinishReason::ToolUse
    )));
}
