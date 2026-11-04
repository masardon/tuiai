use std::io::Write;

fn spawn_mcp(requests: &str) -> String {
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_tuiai"))
        .arg("mcp")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("spawn tuiai mcp");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(requests.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn find_json(out: &str, id: i64) -> serde_json::Value {
    for line in out.lines() {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(line) {
            if v.get("id").and_then(|i| i.as_i64()) == Some(id) {
                return v;
            }
        }
    }
    panic!("no json-rpc response for id {id} in: {out}");
}

#[test]
fn mcp_initialize_and_tools_list() {
    let out = spawn_mcp(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
        "\n",
    ));
    let init = find_json(&out, 1);
    assert!(init["result"]["serverInfo"]["name"] == "tuiai");
    let list = find_json(&out, 2);
    let tools = list["result"]["tools"].as_array().unwrap();
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"read_file"));
    assert!(names.contains(&"graphify"));
    assert!(names.contains(&"fetch_url"));
    assert!(
        !names.contains(&"write_file"),
        "plan mode must not expose write tools"
    );
}

#[test]
fn mcp_tools_call_plan_safe() {
    let out = spawn_mcp(&format!(
        concat!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"list_files","arguments":{{"path":"{d}"}}}}}}"#,
            "\n",
        ),
        d = std::env::temp_dir().to_string_lossy().replace('\\', "/"),
    ));
    let resp = find_json(&out, 1);
    assert_eq!(resp["result"]["isError"], false);
    let text = resp["result"]["content"][0]["text"].as_str().unwrap_or("");
    assert!(!text.is_empty());
}

#[test]
fn mcp_write_tool_rejected_in_plan_mode() {
    let out = spawn_mcp(concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"write_file","arguments":{"path":"x.txt","content":"nope"}}}"#,
        "\n",
    ));
    let resp = find_json(&out, 1);
    assert_eq!(resp["result"]["isError"], true);
}
