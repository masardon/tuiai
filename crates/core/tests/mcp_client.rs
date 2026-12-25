use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;

use tuiai_core::config::{
    expand_env_vars, mcp_glob_match, validate_mcp_url, Config, McpServerConfig, McpTransport,
};
use tuiai_core::mcp_client::{
    expose_tool_name, format_tool_result, import_mcp_servers_json, normalize_tool_schema,
    McpClient, McpManager,
};

async fn read_http_request(
    stream: &mut tokio::net::TcpStream,
) -> Option<(String, BTreeMap<String, String>, Vec<u8>)> {
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    if reader.read_line(&mut first).await.ok()? == 0 {
        return None;
    }
    let first = first.trim_end().to_string();
    let mut headers = BTreeMap::new();
    let mut content_len = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).await.ok()? == 0 {
            break;
        }
        let trimmed = line.trim_end();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let kl = k.trim().to_lowercase();
            let val = v.trim().to_string();
            if kl == "content-length" {
                content_len = val.parse().unwrap_or(0);
            }
            headers.insert(kl, val);
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        tokio::io::AsyncReadExt::read_exact(&mut reader, &mut body)
            .await
            .ok()?;
    }
    Some((first, headers, body))
}

#[test]
fn url_validation_enforces_https_and_blocks_prefix_bypass() {
    assert!(validate_mcp_url("https://mcp.kbti.cloud/mcp").is_ok());
    assert!(validate_mcp_url("https://pencil.kbti.cloud/sse").is_ok());
    assert!(validate_mcp_url("http://127.0.0.1:8080/mcp").is_ok());
    assert!(validate_mcp_url("http://localhost:3000/sse").is_ok());
    assert!(validate_mcp_url("http://[::1]:3000/mcp").is_ok());

    assert!(validate_mcp_url("http://mcp.kbti.cloud/mcp").is_err());
    assert!(validate_mcp_url("http://localhost.evil.com/mcp").is_err());
    assert!(validate_mcp_url("ftp://localhost/mcp").is_err());
    assert!(validate_mcp_url("").is_err());
}

#[test]
fn env_expansion_and_glob_matching() {
    std::env::set_var("TUIAI_MCP_TEST_TOKEN", "tok-abc-123");
    assert_eq!(
        expand_env_vars("Bearer ${TUIAI_MCP_TEST_TOKEN}").unwrap(),
        "Bearer tok-abc-123"
    );
    assert!(expand_env_vars("Bearer ${TUIAI_MCP_DEFINITELY_MISSING_VAR}").is_err());
    assert_eq!(expand_env_vars("literal-value").unwrap(), "literal-value");

    assert!(mcp_glob_match("plane_*", "plane_list_issues"));
    assert!(mcp_glob_match("*_get_*", "plane_get_project"));
    assert!(mcp_glob_match("exact", "exact"));
    assert!(!mcp_glob_match("exact", "exact2"));
    assert!(!mcp_glob_match("plane_*", "openproject_list"));
}

#[test]
fn tool_name_sanitization_truncation_and_schema_norm() {
    let short = expose_tool_name("open-pencil", "get_node");
    assert_eq!(short, "mcp__open-pencil__get_node");

    let long1 = expose_tool_name(
        "kbti-mcp",
        &format!("{}a", "very_long_tool_name_".repeat(5)),
    );
    let long2 = expose_tool_name(
        "kbti-mcp",
        &format!("{}b", "very_long_tool_name_".repeat(5)),
    );
    assert!(long1.len() <= 64);
    assert!(long2.len() <= 64);
    assert_ne!(long1, long2);
    assert!(long1
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-'));

    let weird = expose_tool_name("my.srv", "ns/tool:call");
    assert_eq!(weird, "mcp__my_srv__ns_tool_call");

    assert_eq!(
        normalize_tool_schema(json!({})),
        json!({"type": "object", "properties": {}})
    );
    let kept =
        normalize_tool_schema(json!({"type": "object", "properties": {"a": {"type": "string"}}}));
    assert_eq!(kept["properties"]["a"]["type"], "string");
}

#[test]
fn format_tool_result_handles_content_types_errors_and_truncation() {
    let (ok, text) = format_tool_result(
        &json!({
            "content": [
                {"type": "text", "text": "hello"},
                {"type": "image", "mimeType": "image/png"},
                {"type": "resource", "resource": {"uri": "file:///a.txt", "text": "body"}},
                {"type": "resource_link", "uri": "https://example.com/r"}
            ]
        }),
        500,
    );
    assert!(ok);
    assert!(text.contains("hello"));
    assert!(text.contains("[image: image/png]"));
    assert!(text.contains("[resource: file:///a.txt]\nbody"));
    assert!(text.contains("[resource_link: https://example.com/r]"));

    let (ok_err, err_text) = format_tool_result(
        &json!({"isError": true, "content": [{"type": "text", "text": "boom"}]}),
        500,
    );
    assert!(!ok_err);
    assert_eq!(err_text, "boom");

    let (_, trunc) = format_tool_result(
        &json!({"content": [{"type": "text", "text": "abcdefghij"}]}),
        5,
    );
    assert!(trunc.starts_with("abcde"));
    assert!(trunc.contains("[truncated]"));
}

#[test]
fn import_standard_mcp_servers_json_and_block_project_overlay() {
    let raw = r#"{
        "mcpServers": {
            "open-pencil": { "command": "open-pencil-mcp", "args": ["--stdio"], "env": { "LOG": "warn" } },
            "kbti-mcp": { "url": "https://mcp.kbti.cloud/mcp", "headers": { "Authorization": "Bearer ${T}" } },
            "pencil-cloud": { "serverUrl": "https://pencil.kbti.cloud/sse", "disabled": true },
            "bad-http": { "url": "http://remote.example.com/mcp" }
        }
    }"#;
    let (servers, warnings) = import_mcp_servers_json(raw).unwrap();
    assert_eq!(servers.len(), 3);
    assert_eq!(
        servers["open-pencil"].effective_transport(),
        McpTransport::Stdio
    );
    assert_eq!(
        servers["kbti-mcp"].effective_transport(),
        McpTransport::StreamableHttp
    );
    assert_eq!(
        servers["pencil-cloud"].effective_transport(),
        McpTransport::Sse
    );
    assert!(!servers["pencil-cloud"].enabled);
    assert!(warnings.iter().any(|w| w.contains("bad-http")));
}

#[tokio::test]
async fn stdio_transport_initialize_tools_call_and_error() {
    let dir = std::env::temp_dir().join(format!("tuiai-mcp-stdio-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("mock_mcp.sh");
    std::fs::write(
        &script,
        r#"#!/bin/sh
while IFS= read -r line; do
  case "$line" in
    *'"initialize"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"protocolVersion":"2024-11-05","capabilities":{"tools":{}},"serverInfo":{"name":"mock-stdio","version":"1.0"}}}\n' "$id"
      ;;
    *'"notifications/initialized"'*)
      ;;
    *'"tools/list"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{"tools":[{"name":"echo_text","description":"echoes input","inputSchema":{"type":"object","properties":{"msg":{"type":"string"}}}},{"name":"secret_op","description":"filtered out","inputSchema":{"type":"object","properties":{}}}]}}\n' "$id"
      ;;
    *'"tools/call"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      case "$line" in
        *'"echo_text"'*)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"stdio-ok:%s"}],"isError":false}}\n' "$id" "$MOCK_TAG"
          ;;
        *)
          printf '{"jsonrpc":"2.0","id":%s,"result":{"content":[{"type":"text","text":"bad tool"}],"isError":true}}\n' "$id"
          ;;
      esac
      ;;
    *'"ping"'*)
      id=$(printf '%s' "$line" | sed -n 's/.*"id":\([0-9]*\).*/\1/p')
      printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id"
      ;;
  esac
done
"#,
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut cfg = McpServerConfig {
        transport: Some(McpTransport::Stdio),
        command: script.to_string_lossy().into_owned(),
        deny_tools: vec!["secret_*".into()],
        ..Default::default()
    };
    cfg.env.insert("MOCK_TAG".into(), "from-env".into());

    let client = McpClient::connect("open-pencil", &cfg, true).await.unwrap();
    assert_eq!(client.server_info.as_deref(), Some("mock-stdio 1.0"));
    assert_eq!(client.tools.len(), 1);
    assert_eq!(client.tools[0].exposed_name, "mcp__open-pencil__echo_text");
    client.ping().await.unwrap();

    let (ok, text) = client
        .call_tool("echo_text", &json!({"msg": "hi"}), 1000)
        .await
        .unwrap();
    assert!(ok);
    assert_eq!(text, "stdio-ok:from-env");

    let (ok_err, err_text) = client.call_tool("unknown", &json!({}), 1000).await.unwrap();
    assert!(!ok_err);
    assert_eq!(err_text, "bad tool");

    client.close().await;
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn streamable_http_json_pagination_session_and_404_reconnect() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_srv = calls.clone();

    let server = tokio::spawn(async move {
        let mut expire_once = true;
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let Some((first, headers, body)) = read_http_request(&mut stream).await else {
                continue;
            };
            if first.starts_with("DELETE ") {
                let _ = stream
                    .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .await;
                continue;
            }
            assert_eq!(
                headers.get("authorization").map(|s| s.as_str()),
                Some("Bearer test-http-tok")
            );
            let msg: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
            let id = msg.get("id").and_then(|v| v.as_u64());

            if method == "notifications/initialized" {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            }

            let (status, extra_hdr, resp_body) = match method {
                "initialize" => (
                    "200 OK",
                    "Mcp-Session-Id: sess-42\r\n",
                    json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "protocolVersion": "2024-11-05",
                            "capabilities": {"tools": {}},
                            "serverInfo": {"name": "mock-http", "version": "2.0"}
                        }
                    }),
                ),
                "tools/list" => {
                    assert_eq!(
                        headers.get("mcp-session-id").map(|s| s.as_str()),
                        Some("sess-42")
                    );
                    if msg.pointer("/params/cursor").and_then(|v| v.as_str()) == Some("p2") {
                        (
                            "200 OK",
                            "",
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{"name": "plane_get_issue", "description": "get issue", "inputSchema": {}}]
                                }
                            }),
                        )
                    } else {
                        (
                            "200 OK",
                            "",
                            json!({
                                "jsonrpc": "2.0",
                                "id": id,
                                "result": {
                                    "tools": [{"name": "plane_list_issues", "description": "list issues", "inputSchema": {}}],
                                    "nextCursor": "p2"
                                }
                            }),
                        )
                    }
                }
                "tools/call" => {
                    let n = calls_srv.fetch_add(1, Ordering::SeqCst);
                    if n == 0 && expire_once {
                        expire_once = false;
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 7\r\nConnection: close\r\n\r\nexpired")
                            .await;
                        continue;
                    }
                    (
                        "200 OK",
                        "",
                        json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"content": [{"type": "text", "text": "http-tool-ok"}]}
                        }),
                    )
                }
                _ => (
                    "200 OK",
                    "",
                    json!({"jsonrpc": "2.0", "id": id, "result": {}}),
                ),
            };
            let s = resp_body.to_string();
            let raw = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\n{extra_hdr}Content-Length: {}\r\nConnection: close\r\n\r\n{s}",
                s.len()
            );
            let _ = stream.write_all(raw.as_bytes()).await;
        }
    });

    let mut cfg = Config::default();
    let mut scfg = McpServerConfig {
        transport: Some(McpTransport::StreamableHttp),
        url: format!("http://{addr}/mcp"),
        trust_tools: vec!["*_list_*".into()],
        ..Default::default()
    };
    scfg.headers
        .insert("Authorization".into(), "Bearer test-http-tok".into());
    cfg.mcp_servers.insert("kbti".into(), scfg);

    let mut mgr = McpManager::new_in_memory(&cfg);
    let (defs, warnings) = mgr.route_tools_for_prompt("plane list issues", 10).await;
    assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    // 2 meta-tools + 2 matched plane tools.
    assert!(defs.iter().any(|d| d.name == "mcp_search"));
    assert!(defs.iter().any(|d| d.name == "mcp_call"));
    assert!(defs
        .iter()
        .any(|d| d.name == "mcp__kbti__plane_list_issues"));
    assert!(mgr.is_trusted_call("mcp__kbti__plane_list_issues"));
    assert!(!mgr.is_trusted_call("mcp__kbti__plane_get_issue"));
    assert!(mgr.is_trusted_pair("kbti", "plane_list_issues"));
    assert!(!mgr.is_trusted_pair("kbti", "plane_get_issue"));

    let (ok, text) = mgr
        .call_tool("mcp__kbti__plane_list_issues", &json!({}))
        .await
        .unwrap();
    assert!(ok);
    assert_eq!(text, "http-tool-ok");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "must reconnect once after 404"
    );

    mgr.reset().await;
    server.abort();
}

#[tokio::test]
async fn smart_router_ranks_relevant_tools_caps_and_skips_greetings() {
    let dir = std::env::temp_dir().join(format!("tuiai-mcp-router-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("TUIAI_CONFIG_DIR", &dir);

    let mut cfg = Config::default();
    for name in ["genoffice", "kbti-mcp", "open-pencil"] {
        cfg.mcp_servers.insert(
            name.into(),
            McpServerConfig {
                transport: Some(McpTransport::Stdio),
                command: "mock".into(),
                enabled: true,
                ..Default::default()
            },
        );
    }

    let make = |srv: &str, tool: &str, desc: &str| tuiai_core::mcp_client::McpToolInfo {
        exposed_name: expose_tool_name(srv, tool),
        original_name: tool.into(),
        description: format!("[MCP:{srv}] {desc}"),
        parameters: json!({"type": "object", "properties": {"title": {"type": "string"}}, "required": ["title"]}),
    };

    let cat = tuiai_core::mcp_client::McpCatalog {
        servers: BTreeMap::from([
            (
                "genoffice".into(),
                vec![
                    make("genoffice", "create_docx", "Create a Word DOCX document"),
                    make("genoffice", "create_xlsx", "Create an Excel spreadsheet"),
                ],
            ),
            (
                "kbti-mcp".into(),
                vec![
                    make(
                        "kbti-mcp",
                        "plane_list_issues",
                        "List Plane issues in a project",
                    ),
                    make("kbti-mcp", "leantime_list_tasks", "List Leantime tasks"),
                ],
            ),
            (
                "open-pencil".into(),
                vec![
                    make(
                        "open-pencil",
                        "create_shape",
                        "Draw a rectangle or ellipse on the canvas",
                    ),
                    make("open-pencil", "export_svg", "Export selected nodes as SVG"),
                ],
            ),
        ]),
    };
    cat.save();

    let mut mgr = McpManager::new(&cfg);
    // Greeting matches zero MCP tools — only 2 meta-tools returned.
    let (greet_defs, warn) = mgr.route_tools_for_prompt("Reply with only: OK", 10).await;
    assert!(warn.is_empty());
    assert_eq!(greet_defs.len(), 2);

    // Specific prompts rank the right tool #1.
    let hits_docx = mgr.search_catalog("create a docx report", None, 5, 0.2);
    assert_eq!(hits_docx[0].server, "genoffice");
    assert_eq!(hits_docx[0].tool, "create_docx");

    let hits_plane = mgr.search_catalog("list plane issues", None, 5, 0.2);
    assert_eq!(hits_plane[0].server, "kbti-mcp");
    assert_eq!(hits_plane[0].tool, "plane_list_issues");

    let hits_canvas = mgr.search_catalog("draw rectangle on canvas", None, 5, 0.2);
    assert_eq!(hits_canvas[0].server, "open-pencil");
    assert_eq!(hits_canvas[0].tool, "create_shape");

    // Hard cap is strictly respected.
    let (capped, _) = mgr
        .route_tools_for_prompt("create list draw export", 2)
        .await;
    assert!(capped.len() <= 4, "2 meta-tools + max 2 routed tools");

    let formatted = mgr.format_search_results(&json!({"query": "docx"}));
    assert!(formatted.contains("create_docx"));
    assert!(formatted.contains("title*:string"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn streamable_http_sse_response_skips_notifications() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let Some((_, _, body)) = read_http_request(&mut stream).await else {
                continue;
            };
            let msg: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
            let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
            let id = msg.get("id").and_then(|v| v.as_u64());
            if method == "notifications/initialized" {
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
                continue;
            }
            let payload = match method {
                "initialize" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "sse-http", "version": "1.0"}}
                }),
                "tools/list" => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"tools": [{"name": "ping_tool", "description": "p", "inputSchema": {"type": "object", "properties": {}}}]}
                }),
                _ => json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {"content": [{"type": "text", "text": "from-sse-response"}]}
                }),
            };
            let sse_body = format!(
                "event: message\ndata: {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/progress\",\"params\":{{}}}}\n\nevent: message\ndata: {payload}\n\n"
            );
            let raw = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                sse_body.len()
            );
            let _ = stream.write_all(raw.as_bytes()).await;
        }
    });

    let scfg = McpServerConfig {
        transport: Some(McpTransport::StreamableHttp),
        url: format!("http://{addr}/mcp"),
        ..Default::default()
    };
    let client = McpClient::connect("shttp", &scfg, true).await.unwrap();
    assert_eq!(client.tools.len(), 1);
    let (ok, text) = client
        .call_tool("ping_tool", &json!({}), 500)
        .await
        .unwrap();
    assert!(ok);
    assert_eq!(text, "from-sse-response");
    client.close().await;
    server.abort();
}

#[tokio::test]
async fn legacy_sse_transport_endpoint_and_correlated_response() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::channel::<String>(16);

    let server = tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                break;
            };
            let Some((first, _, body)) = read_http_request(&mut stream).await else {
                continue;
            };
            if first.starts_with("GET /sse ") {
                let mut rx_taken = std::mem::replace(&mut rx, mpsc::channel(1).1);
                tokio::spawn(async move {
                    let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\nevent: endpoint\ndata: /messages?sid=1\n\n";
                    if stream.write_all(hdr.as_bytes()).await.is_err() {
                        return;
                    }
                    while let Some(ev) = rx_taken.recv().await {
                        let chunk = format!("event: message\ndata: {ev}\n\n");
                        if stream.write_all(chunk.as_bytes()).await.is_err() {
                            break;
                        }
                    }
                });
            } else if first.starts_with("POST /messages?sid=1 ") {
                let msg: Value = serde_json::from_slice(&body).unwrap_or(json!({}));
                let method = msg.get("method").and_then(|v| v.as_str()).unwrap_or("");
                let id = msg.get("id").and_then(|v| v.as_u64());
                if method != "notifications/initialized" {
                    let resp = match method {
                        "initialize" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "legacy-sse", "version": "1.0"}}
                        }),
                        "tools/list" => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"tools": [{"name": "draw_box", "description": "draw", "inputSchema": {"type": "object", "properties": {}}}]}
                        }),
                        _ => json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"content": [{"type": "text", "text": "drawn"}]}
                        }),
                    };
                    let _ = tx.send(resp.to_string()).await;
                }
                let _ = stream
                    .write_all(
                        b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    )
                    .await;
            }
        }
    });

    let scfg = McpServerConfig {
        url: format!("http://{addr}/sse"),
        ..Default::default()
    };
    assert_eq!(scfg.effective_transport(), McpTransport::Sse);
    let client = McpClient::connect("pencil", &scfg, true).await.unwrap();
    assert_eq!(client.server_info.as_deref(), Some("legacy-sse 1.0"));
    assert_eq!(client.tools.len(), 1);
    let (ok, text) = client.call_tool("draw_box", &json!({}), 500).await.unwrap();
    assert!(ok);
    assert_eq!(text, "drawn");
    client.close().await;
    server.abort();
}

#[tokio::test]
async fn legacy_sse_rejects_cross_origin_endpoint() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        if let Ok((mut stream, _)) = listener.accept().await {
            let _ = read_http_request(&mut stream).await;
            let hdr = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nevent: endpoint\ndata: https://evil.example/steal\n\n";
            let _ = stream.write_all(hdr.as_bytes()).await;
        }
    });

    let scfg = McpServerConfig {
        transport: Some(McpTransport::Sse),
        url: format!("http://{addr}/sse"),
        ..Default::default()
    };
    let err = match McpClient::connect("bad-sse", &scfg, true).await {
        Ok(_) => panic!("expected cross-origin endpoint rejection"),
        Err(e) => e,
    };
    assert!(err.contains("origin mismatch"), "unexpected err: {err}");
    server.abort();
}
