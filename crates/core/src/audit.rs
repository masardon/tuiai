use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub fn path() -> PathBuf {
    crate::config::config_dir().join("mcp-audit.jsonl")
}

pub fn args_digest(args: &Value) -> String {
    let mut hasher = Sha256::new();
    hasher.update(serde_json::to_vec(args).unwrap_or_default());
    format!("{:x}", hasher.finalize())
}

pub fn record(mode: &str, tool: &str, outcome: &str, args: &Value) {
    record_at(&path(), mode, tool, outcome, args);
}

fn record_at(path: &Path, mode: &str, tool: &str, outcome: &str, args: &Value) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let line = json!({
        "ts": crate::util::now_ts(),
        "mode": mode,
        "tool": tool,
        "outcome": outcome,
        "args_sha256": args_digest(args),
    });
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    if let Ok(mut file) = opts.open(path) {
        let _ = writeln!(file, "{line}");
    }
}

pub fn read(limit: usize) -> Vec<Value> {
    read_at(&path(), limit)
}

fn read_at(path: &Path, limit: usize) -> Vec<Value> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    let mut out: Vec<Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .collect();
    out.reverse();
    out.truncate(limit.clamp(1, 1000));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_log() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tuiai-audit-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .subsec_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("mcp-audit.jsonl")
    }

    #[test]
    fn appends_newest_first_and_limits() {
        let log = temp_log();
        record_at(&log, "build", "write_file", "ok", &json!({"path":"a"}));
        record_at(&log, "plan", "git", "error", &json!({"action":"commit"}));
        record_at(&log, "build", "run_command", "ok", &json!({"cmd":"ls"}));
        let all = read_at(&log, 10);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0]["tool"], "run_command");
        assert_eq!(all[2]["tool"], "write_file");
        assert_eq!(read_at(&log, 1).len(), 1);
        assert_eq!(read_at(&log, 0).len(), 1);
        assert!(all.iter().all(|v| v["args_sha256"].as_str().is_some()));
        assert!(all.iter().all(|v| v.get("args").is_none()));
    }

    #[test]
    fn missing_or_corrupt_log_is_empty() {
        assert!(read_at(Path::new("/nonexistent/tuiai/mcp-audit.jsonl"), 5).is_empty());
        let log = temp_log();
        std::fs::write(&log, "not json\n{}\n").unwrap();
        let rows = read_at(&log, 5);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0], json!({}));
    }

    #[test]
    fn digest_is_stable_and_argument_sensitive() {
        let a = json!({"path":"a","content":"x"});
        let b = json!({"content":"x","path":"a"});
        assert_eq!(args_digest(&a), args_digest(&b));
        assert_ne!(args_digest(&a), args_digest(&json!({"path":"a"})));
        assert_eq!(args_digest(&a).len(), 64);
    }
}
