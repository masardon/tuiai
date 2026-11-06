use std::io::{BufRead, Write};

use serde_json::{json, Value};

use tuiai_core::tools::{self, ToolCtx};

pub fn mcp_build_mode() -> bool {
    std::env::var("TUIAI_MCP_BUILD")
        .map(|v| v == "1")
        .unwrap_or(false)
}

pub async fn run_stdio() -> i32 {
    let build = mcp_build_mode();
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout();
    let _ = writeln!(
        stderr_banner(),
        "[tuiai-mcp] stdio server ready (mode: {})",
        if build { "build" } else { "plan (read-only)" }
    );
    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = msg.get("id").cloned();
        let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let Some(id) = id else { continue };
        let result = match method {
            "initialize" => Ok(json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "tuiai", "version": env!("CARGO_PKG_VERSION")}
            })),
            "ping" => Ok(json!({})),
            "tools/list" => {
                let defs = tools::schemas(build);
                let list: Vec<Value> = defs
                    .iter()
                    .filter(|d| d.name != "spawn_agent")
                    .map(|d| {
                        json!({
                            "name": d.name,
                            "description": d.description,
                            "inputSchema": d.parameters,
                        })
                    })
                    .collect();
                Ok(json!({"tools": list}))
            }
            "tools/call" => {
                let params = msg.get("params").cloned().unwrap_or(json!({}));
                let name = params
                    .get("name")
                    .and_then(|n| n.as_str())
                    .unwrap_or("")
                    .to_string();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                call_tool(&name, &args, build).await
            }
            other => Err(format!("unknown method: {other}")),
        };
        let response = match result {
            Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "message": e}}),
        };
        if writeln!(stdout, "{response}")
            .and_then(|_| stdout.flush())
            .is_err()
        {
            break;
        }
    }
    0
}

fn stderr_banner() -> std::io::Stderr {
    std::io::stderr()
}

async fn call_tool(name: &str, args: &Value, build: bool) -> Result<Value, String> {
    if name == "chat" {
        return Err(
            "the 'chat' tool requires a model round-trip — use the HTTP daemon (/chat) instead"
                .into(),
        );
    }
    if name == "spawn_agent" {
        return Err(
            "spawn_agent runs a full nested agent loop — use the HTTP daemon (/chat) instead"
                .into(),
        );
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
    let cfg = tuiai_core::config::Config::load();
    let ctx = ToolCtx::new(cwd, build, cfg.max_file_chars, cfg.max_tool_result);
    let write_call =
        tools::needs_build_mode(name, args) || (build && !tools::is_safe_call(name, args, build));
    let result = tools::dispatch(&ctx, name, args).await;
    if write_call {
        tuiai_core::audit::record(
            if build { "build" } else { "plan" },
            name,
            if result.is_ok() { "ok" } else { "error" },
            args,
        );
    }
    match result {
        Ok(out) => Ok(json!({
            "content": [{"type": "text", "text": out.text}],
            "isError": false,
            "changed": out.changed,
        })),
        Err(e) => Ok(json!({
            "content": [{"type": "text", "text": e.0}],
            "isError": true,
        })),
    }
}
