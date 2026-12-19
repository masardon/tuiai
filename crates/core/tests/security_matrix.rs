use std::path::PathBuf;

use serde_json::json;

use tuiai_core::tools::{self, ToolCtx};

fn ctx(cwd: &std::path::Path, build: bool) -> ToolCtx {
    ToolCtx::new(cwd.to_path_buf(), build, 20_000, 30_000)
}

fn tmpdir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tuiai-sec-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn write_sandbox_blocks_traversal() {
    let dir = tmpdir("trav");
    let outside = dir
        .parent()
        .unwrap()
        .join(format!("tuiai-sec-escape-{}", std::process::id()));
    let _ = std::fs::remove_file(&outside);
    let res = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": "../escape-marker.txt", "content": "x"}),
    )
    .await;
    assert!(res.is_err(), "traversal write must be rejected");
    let res2 = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": outside.to_string_lossy(), "content": "x"}),
    )
    .await;
    assert!(res2.is_err(), "absolute outside write must be rejected");
    assert!(!outside.exists());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn write_sandbox_blocks_symlink_escape() {
    let dir = tmpdir("sym");
    let outside_dir = tmpdir("sym-out");
    let outside_file = outside_dir.join("stolen.txt");
    let link = dir.join("innocent.md");
    std::os::unix::fs::symlink(&outside_file, &link).unwrap();
    let res = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": "innocent.md", "content": "escaped"}),
    )
    .await;
    assert!(
        res.is_err(),
        "write through symlink escaping cwd must be rejected"
    );
    assert!(
        !outside_file.exists(),
        "target must not be created outside the sandbox"
    );
    std::fs::remove_dir_all(&dir).ok();
    std::fs::remove_dir_all(&outside_dir).ok();
}

#[tokio::test]
async fn write_and_edit_require_build_mode() {
    let dir = tmpdir("modes");
    assert!(tools::dispatch(
        &ctx(&dir, false),
        "write_file",
        &json!({"path": "x.txt", "content": "x"})
    )
    .await
    .is_err());
    assert!(tools::dispatch(
        &ctx(&dir, false),
        "edit_file",
        &json!({"path": "x.txt", "find": "a", "replace": "b"})
    )
    .await
    .is_err());
    assert!(tools::dispatch(
        &ctx(&dir, false),
        "clone_repo",
        &json!({"url": "https://github.com/x/y"})
    )
    .await
    .is_err());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn write_inside_cwd_succeeds_in_build() {
    let dir = tmpdir("ok");
    let res = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": "notes.txt", "content": "hello"}),
    )
    .await;
    assert!(res.is_ok());
    assert_eq!(
        std::fs::read_to_string(dir.join("notes.txt")).unwrap(),
        "hello"
    );
    assert!(res.unwrap().changed.is_some());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn blank_out_guard() {
    let dir = tmpdir("blank");
    std::fs::write(dir.join("big.txt"), "important content").unwrap();
    let blocked = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": "big.txt", "content": ""}),
    )
    .await;
    assert!(
        blocked.is_err(),
        "blanking a non-empty file must require allow_empty"
    );
    let allowed = tools::dispatch(
        &ctx(&dir, true),
        "write_file",
        &json!({"path": "big.txt", "content": "", "allow_empty": true}),
    )
    .await;
    assert!(allowed.is_ok());
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn edit_file_exact_match_semantics() {
    let dir = tmpdir("edit");
    std::fs::write(dir.join("c.txt"), "alpha beta alpha").unwrap();
    let miss = tools::dispatch(
        &ctx(&dir, true),
        "edit_file",
        &json!({"path": "c.txt", "find": "gamma", "replace": "x"}),
    )
    .await;
    assert!(miss.is_err());
    let amb = tools::dispatch(
        &ctx(&dir, true),
        "edit_file",
        &json!({"path": "c.txt", "find": "alpha", "replace": "x"}),
    )
    .await;
    assert!(amb.is_err(), "ambiguous find must fail without replace_all");
    let ok = tools::dispatch(
        &ctx(&dir, true),
        "edit_file",
        &json!({"path": "c.txt", "find": "alpha", "replace": "gamma", "replace_all": true}),
    )
    .await;
    assert!(ok.is_ok());
    assert_eq!(
        std::fs::read_to_string(dir.join("c.txt")).unwrap(),
        "gamma beta gamma"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn read_file_blocks_sensitive_paths() {
    let dir = tmpdir("sens");
    let res = tools::dispatch(
        &ctx(&dir, false),
        "read_file",
        &json!({"path": "~/.ssh/id_rsa"}),
    )
    .await;
    assert!(res.is_err());
    let res = tools::dispatch(&ctx(&dir, false), "read_file", &json!({"path": ".env"})).await;
    assert!(res.is_err());
    let ok = tools::dispatch(
        &ctx(&dir, false),
        "read_file",
        &json!({"path": "src/.environment-setup.md"}),
    )
    .await;
    assert!(
        ok.is_err(),
        "missing file errors — but NOT with a secrets denial"
    );
    if let Err(e) = ok {
        assert!(
            !e.0.contains("secrets"),
            "false positive on .env substring: {}",
            e.0
        );
    }
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn fetch_url_blocks_private_targets() {
    for url in [
        "http://127.0.0.1:9/x",
        "http://localhost/x",
        "http://169.254.169.254/latest/meta-data/",
        "http://10.1.2.3/x",
        "http://[::1]/x",
    ] {
        let res = tools::dispatch(
            &ctx(std::path::Path::new("/"), false),
            "fetch_url",
            &json!({"url": url}),
        )
        .await;
        assert!(res.is_err(), "{url} must be blocked");
        let msg = res.unwrap_err().0;
        assert!(
            msg.contains("private")
                || msg.contains("SSRF")
                || msg.contains("bad URL")
                || msg.contains("resolve"),
            "{url}: {msg}"
        );
    }
}

#[tokio::test]
async fn fetch_url_rejects_non_http_schemes() {
    let res = tools::dispatch(
        &ctx(std::path::Path::new("/"), false),
        "fetch_url",
        &json!({"url": "file:///etc/passwd"}),
    )
    .await;
    assert!(res.is_err());
    let res = tools::dispatch(
        &ctx(std::path::Path::new("/"), false),
        "fetch_url",
        &json!({"url": "ftp://x/y"}),
    )
    .await;
    assert!(res.is_err());
}

#[tokio::test]
async fn clone_repo_https_only() {
    for url in [
        "git@github.com:x/y.git",
        "ssh://github.com/x/y",
        "file:///tmp/repo",
    ] {
        let res = tools::dispatch(
            &ctx(std::path::Path::new("/"), true),
            "clone_repo",
            &json!({"url": url}),
        )
        .await;
        assert!(res.is_err(), "{url} must be rejected");
    }
}

#[tokio::test]
async fn git_mutations_blocked_in_plan() {
    let dir = tmpdir("git");
    let _ = std::process::Command::new("git")
        .arg("init")
        .arg(&dir)
        .output();
    let res = tools::dispatch(
        &ctx(&dir, false),
        "git",
        &json!({"action": "commit", "message": "x"}),
    )
    .await;
    assert!(res.is_err());
    let res = tools::dispatch(&ctx(&dir, false), "git", &json!({"action": "stage"})).await;
    assert!(res.is_err());
    let read = tools::dispatch(&ctx(&dir, false), "git", &json!({"action": "status"})).await;
    assert!(
        read.is_ok(),
        "git status is read-only and must work in plan mode"
    );
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
async fn plan_run_command_boundary_via_dispatch() {
    let dir = tmpdir("plancmd");
    let ctx = ctx(&dir, false);
    assert!(
        tools::dispatch(&ctx, "run_command", &json!({"command": "cat a > b"}))
            .await
            .is_err()
    );
    assert!(
        tools::dispatch(&ctx, "run_command", &json!({"command": "bash -c ls"}))
            .await
            .is_err()
    );
    assert!(
        tools::dispatch(&ctx, "run_command", &json!({"command": "~/bin/cat x"}))
            .await
            .is_err()
    );
    assert!(tools::dispatch(
        &ctx,
        "run_command",
        &json!({"command": "diff a b --output=/tmp/evil"})
    )
    .await
    .is_err());
    let ok = tools::dispatch(&ctx, "run_command", &json!({"command": "echo hello"})).await;
    assert!(ok.is_ok());
    assert!(ok.unwrap().text.contains("hello"));
    std::fs::remove_dir_all(&dir).ok();
}

#[tokio::test]
#[cfg(unix)]
async fn dangling_relative_dotdot_symlink_blocked() {
    let base = tmpdir("reldangle");
    let work = base.join("work");
    let outside = base.join("outside");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink("../outside/escape.txt", work.join("link.txt")).unwrap();
    let res = tools::dispatch(
        &ctx(&work, true),
        "write_file",
        &json!({"path": "link.txt", "content": "boom"}),
    )
    .await;
    assert!(res.is_err(), "relative dangling .. symlink must be blocked");
    assert!(!outside.join("escape.txt").exists());
    std::fs::remove_dir_all(&base).ok();
}

#[tokio::test]
async fn search_files_blocks_sensitive_paths() {
    let base = tmpdir("searchsec");
    let ssh = base.join(".ssh");
    std::fs::create_dir_all(&ssh).unwrap();
    std::fs::write(ssh.join("id_rsa"), "PRIVATE KEY MATERIAL\n").unwrap();
    let res = tools::dispatch(
        &ctx(&base, false),
        "search_files",
        &json!({"path": ssh.to_string_lossy(), "pattern": "PRIVATE"}),
    )
    .await;
    assert!(res.is_err(), "search_files must refuse sensitive base dir");
    std::fs::remove_dir_all(&base).ok();
}

#[test]
fn ssrf_blocks_ipv6_ula_and_special_ranges() {
    use std::net::IpAddr;
    use tuiai_core::tools::web::ip_private;
    for addr in [
        "fc00::1",
        "fd12:3456:789a::1",
        "fec0::1",
        "2001:0000::1",
        "64:ff9b:1::1",
        "::192.168.1.1",
        "0.1.2.3",
        "192.0.0.1",
        "192.0.2.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "240.0.0.1",
        "255.255.255.255",
    ] {
        let ip: IpAddr = addr.parse().unwrap();
        assert!(ip_private(&ip), "{addr} should be blocked");
    }
    for pub_addr in ["1.1.1.1", "8.8.8.8", "2606:4700:4700::1111"] {
        let ip: IpAddr = pub_addr.parse().unwrap();
        assert!(!ip_private(&ip), "{pub_addr} should be allowed");
    }
}
