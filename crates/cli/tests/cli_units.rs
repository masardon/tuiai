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

fn run_cli(dir: &std::path::Path, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_tuiai"))
        .args(args)
        .env("TUIAI_CONFIG_DIR", dir)
        .output()
        .expect("run tuiai")
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("tuiai-cli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn load_cfg(dir: &std::path::Path) -> serde_json::Value {
    let text = std::fs::read_to_string(dir.join("config.json")).expect("config.json");
    serde_json::from_str(&text).expect("valid config json")
}

#[test]
fn backend_presets_lists_free_providers() {
    let dir = fresh_dir("backend-presets");
    let out = run_cli(&dir, &["backend", "presets"]);
    assert!(out.status.success());
    let text = String::from_utf8_lossy(&out.stdout);
    for id in ["nara", "zai", "groq", "openrouter", "cohere"] {
        assert!(text.contains(id), "missing preset {id}: {text}");
    }
    assert!(text.contains("router.bynara.id"));
    assert!(text.contains("laguna-s-2.1"));
    assert!(text.contains("yes"));
}

#[test]
fn backend_preset_add_list_use_remove() {
    let dir = fresh_dir("backend");
    let out = run_cli(
        &dir,
        &[
            "backend",
            "add",
            "gem",
            "--preset",
            "gemini",
            "--api-key",
            "sk-secret-123456",
            "--set-default",
        ],
    );
    assert!(
        out.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cfg = load_cfg(&dir);
    assert_eq!(cfg["backend"], "gem");
    assert_eq!(cfg["backends"]["gem"]["kind"], "gemini");
    assert_eq!(
        cfg["backends"]["gem"]["base_url"],
        "https://generativelanguage.googleapis.com"
    );
    assert_eq!(cfg["backends"]["gem"]["model"], "gemini-3.8-flash");

    let out = run_cli(&dir, &["backend", "list"]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.contains("gem"));
    assert!(text.contains('*'));
    assert!(
        !text.contains("sk-secret-123456"),
        "key must be masked: {text}"
    );

    assert!(run_cli(&dir, &["backend", "use", "ollama"])
        .status
        .success());
    assert_eq!(load_cfg(&dir)["backend"], "ollama");

    let out = run_cli(&dir, &["backend", "remove", "gem"]);
    assert!(out.status.success());
    assert!(load_cfg(&dir)["backends"].get("gem").is_none());
}

#[test]
fn backend_add_normalizes_openai_base_url() {
    let dir = fresh_dir("backend-url");
    let out = run_cli(
        &dir,
        &[
            "backend",
            "add",
            "groq",
            "--kind",
            "openai",
            "--base-url",
            "https://api.groq.com/openai/",
            "--model",
            "llama-3.3-70b-versatile",
            "--api-key",
            "gsk-test",
        ],
    );
    assert!(
        out.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cfg = load_cfg(&dir);
    assert_eq!(
        cfg["backends"]["groq"]["base_url"],
        "https://api.groq.com/openai/v1"
    );
    assert_eq!(cfg["backends"]["groq"]["kind"], "openai");
}

#[test]
fn backend_add_rejects_insecure_url() {
    let dir = fresh_dir("backend-http");
    let out = run_cli(
        &dir,
        &[
            "backend",
            "add",
            "bad",
            "--kind",
            "openai",
            "--base-url",
            "http://example.com/v1",
            "--model",
            "m",
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("https"));
    assert!(!dir.join("config.json").exists());
}

#[test]
fn sessions_and_backup_work_on_fresh_db() {
    let dir = fresh_dir("sessions");
    let out = run_cli(&dir, &["sessions", "list"]);
    assert!(
        out.status.success(),
        "sessions list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("no sessions yet"));

    let out = run_cli(&dir, &["backup"]);
    assert!(
        out.status.success(),
        "backup failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let backups = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("backup-"))
        .count();
    assert_eq!(backups, 1);

    let out = run_cli(&dir, &["usage"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("no usage logged yet"));
}

#[test]
fn magnitude_preset_and_profile_work() {
    let dir = fresh_dir("magnitude");
    let out = run_cli(&dir, &["backend", "presets"]);
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stdout).contains("magnitude"));

    let out = run_cli(
        &dir,
        &[
            "backend",
            "add",
            "mag",
            "--kind",
            "magnitude",
            "--base-url",
            "http://127.0.0.1:10100",
            "--model",
            "local-mag-model",
        ],
    );
    assert!(
        out.status.success(),
        "add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cfg = load_cfg(&dir);
    assert_eq!(cfg["backends"]["mag"]["kind"], "magnitude");
    assert_eq!(
        cfg["backends"]["mag"]["base_url"],
        "http://127.0.0.1:10100/inference/v1"
    );
    assert_eq!(cfg["backends"]["magnitude"]["kind"], "magnitude");

    // Remote Magnitude servers must use HTTPS (e.g. via Tailscale Serve / reverse proxy).
    let out = run_cli(
        &dir,
        &[
            "backend",
            "add",
            "mag-http",
            "--kind",
            "magnitude",
            "--base-url",
            "http://example.com:10100",
            "--model",
            "m",
        ],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("https"));
}

#[test]
fn mcp_client_cli_add_list_show_toggle_import_remove() {
    let dir = fresh_dir("mcp-cli");
    // Add remote Streamable HTTP with bearer env shortcut and allow-tool glob.
    let out = run_cli(
        &dir,
        &[
            "mcp",
            "add",
            "kbti-mcp",
            "--transport",
            "streamable_http",
            "--url",
            "https://mcp.kbti.cloud/mcp",
            "--bearer-env",
            "KBTI_MCP_TOKEN",
            "--allow-tool",
            "plane_*",
        ],
    );
    assert!(
        out.status.success(),
        "mcp add failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Add stdio server using trailing `-- <cmd> <args...>`.
    let out = run_cli(
        &dir,
        &[
            "mcp",
            "add",
            "open-pencil",
            "--",
            "open-pencil-mcp",
            "--stdio",
        ],
    );
    assert!(
        out.status.success(),
        "mcp add stdio failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Add literal secret header and verify masking in `mcp show` and `config list`.
    let out = run_cli(
        &dir,
        &[
            "mcp",
            "add",
            "pencil-cloud",
            "--url",
            "https://pencil.kbti.cloud/sse",
            "--header",
            "Authorization: Bearer super-secret-token-xyz",
        ],
    );
    assert!(out.status.success());

    let out = run_cli(&dir, &["mcp", "list"]);
    let list_txt = String::from_utf8_lossy(&out.stdout);
    assert!(list_txt.contains("kbti-mcp"));
    assert!(list_txt.contains("streamable_http"));
    assert!(list_txt.contains("open-pencil"));
    assert!(list_txt.contains("stdio"));
    assert!(list_txt.contains("pencil-cloud"));
    assert!(list_txt.contains("sse"));

    let out = run_cli(&dir, &["mcp", "show", "pencil-cloud"]);
    let show_txt = String::from_utf8_lossy(&out.stdout);
    assert!(
        !show_txt.contains("super-secret-token-xyz"),
        "secret must be masked in mcp show: {show_txt}"
    );

    let out = run_cli(&dir, &["config", "list"]);
    let cfg_txt = String::from_utf8_lossy(&out.stdout);
    assert!(
        !cfg_txt.contains("super-secret-token-xyz"),
        "secret must be masked in config list: {cfg_txt}"
    );

    // Reject insecure non-localhost HTTP.
    let out = run_cli(
        &dir,
        &["mcp", "add", "bad", "--url", "http://example.com/mcp"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("https"));

    // Toggle and remove.
    assert!(run_cli(&dir, &["mcp", "disable", "kbti-mcp"])
        .status
        .success());
    assert_eq!(load_cfg(&dir)["mcp_servers"]["kbti-mcp"]["enabled"], false);
    assert!(run_cli(&dir, &["mcp", "enable", "kbti-mcp"])
        .status
        .success());
    assert_eq!(load_cfg(&dir)["mcp_servers"]["kbti-mcp"]["enabled"], true);
    assert!(run_cli(&dir, &["mcp", "remove", "open-pencil"])
        .status
        .success());
    assert!(load_cfg(&dir)["mcp_servers"].get("open-pencil").is_none());

    // Confirm --tools false keeps MCP disabled without error/warning on offline server.
    let out = run_cli(
        &dir,
        &["mcp", "add", "offline", "--", "/nonexistent-mcp-bin"],
    );
    assert!(out.status.success());
    let out = run_cli(&dir, &["run", "hello", "--tools", "false", "--no-mcp"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("MCP 'offline' unavailable"),
        "--tools false / --no-mcp must skip MCP connect: {stderr}"
    );

    // Import standard {"mcpServers": ...} JSON.
    let import_path = dir.join("servers.json");
    std::fs::write(
        &import_path,
        r#"{"mcpServers":{"genoffice":{"command":"genoffice-mcp","args":["--stdio"]}}}"#,
    )
    .unwrap();
    let out = run_cli(&dir, &["mcp", "import", import_path.to_str().unwrap()]);
    assert!(
        out.status.success(),
        "mcp import failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        load_cfg(&dir)["mcp_servers"]["genoffice"]["command"],
        "genoffice-mcp"
    );
}
