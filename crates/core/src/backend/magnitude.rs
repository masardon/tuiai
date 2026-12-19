use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::config::{normalize_base_url, ProfileKind};

pub const DEFAULT_BASE_URL: &str = "http://127.0.0.1:10100/inference/v1";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecommendedModel {
    pub id: String,
    pub detail: String,
}

#[derive(Debug, Clone)]
pub struct MagnitudeMgr {
    pub base_url: String,
    pub api_key: String,
}

fn pid_file() -> PathBuf {
    crate::config::config_dir().join("magnitude.pid")
}

fn log_file() -> PathBuf {
    crate::config::config_dir().join("magnitude.log")
}

/// Locate the `magnitude` CLI binary in PATH, `~/.magnitude/bin/magnitude`, or `/usr/bin/magnitude`.
pub fn find_bin() -> Option<PathBuf> {
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join("magnitude");
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let cli_only = PathBuf::from(home)
            .join(".magnitude")
            .join("bin")
            .join("magnitude");
        if is_executable(&cli_only) {
            return Some(cli_only);
        }
    }
    let desktop = PathBuf::from("/usr/bin/magnitude");
    if is_executable(&desktop) {
        return Some(desktop);
    }
    None
}

fn is_executable(path: &std::path::Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn require_bin() -> Result<PathBuf, String> {
    find_bin().ok_or_else(|| {
        "magnitude CLI not found (install CLI-only: https://docs.magnitude.dev/installation/cli-only)".into()
    })
}

pub fn parse_models_json(body: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return vec![];
    };
    v.get("data")
        .and_then(|d| d.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(|i| i.as_str()))
                .filter(|id| !id.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

pub fn parse_recommendations_json(body: &str) -> Vec<RecommendedModel> {
    let Ok(v) = serde_json::from_str::<Value>(body) else {
        return vec![];
    };
    let arr = v
        .as_array()
        .or_else(|| v.get("models").and_then(|m| m.as_array()))
        .or_else(|| v.get("recommendations").and_then(|m| m.as_array()))
        .or_else(|| v.get("data").and_then(|m| m.as_array()));
    let Some(items) = arr else {
        return vec![];
    };
    items
        .iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .or_else(|| item.get("modelId"))
                .or_else(|| item.get("name"))
                .and_then(|x| x.as_str())?
                .trim();
            if id.is_empty() {
                return None;
            }
            let mut parts = Vec::new();
            if let Some(q) = item.get("quant").and_then(|x| x.as_str()) {
                if !q.is_empty() {
                    parts.push(q.to_string());
                }
            }
            if let Some(fit) = item.get("fit").and_then(|x| x.as_str()) {
                if !fit.is_empty() {
                    parts.push(fit.to_string());
                }
            }
            if let Some(speed) = item.get("estimatedTokPerSec").and_then(|x| x.as_f64()) {
                parts.push(format!("{speed:.1} tok/s"));
            }
            Some(RecommendedModel {
                id: id.to_string(),
                detail: parts.join(" · "),
            })
        })
        .collect()
}

impl MagnitudeMgr {
    pub fn new(base_url: impl Into<String>, api_key: impl Into<String>) -> Self {
        let raw = base_url.into();
        let trimmed = raw.trim();
        let normalized = if trimmed.is_empty() {
            DEFAULT_BASE_URL.to_string()
        } else {
            normalize_base_url(ProfileKind::Magnitude, trimmed)
        };
        MagnitudeMgr {
            base_url: normalized,
            api_key: api_key.into(),
        }
    }

    pub fn server_root(&self) -> String {
        let b = self.base_url.trim_end_matches('/');
        b.strip_suffix("/inference/v1")
            .or_else(|| b.strip_suffix("/inference"))
            .unwrap_or(b)
            .to_string()
    }

    fn client(&self, timeout_secs: u64) -> Result<reqwest::Client, reqwest::Error> {
        reqwest::Client::builder()
            .use_rustls_tls()
            .timeout(Duration::from_secs(timeout_secs))
            .build()
    }

    pub async fn status(&self) -> bool {
        let Ok(client) = self.client(3) else {
            return false;
        };
        let url = format!("{}/health", self.server_root());
        matches!(
            client
                .get(url)
                .send()
                .await
                .map(|r| r.status().is_success()),
            Ok(true)
        )
    }

    pub async fn list(&self) -> Vec<String> {
        let Ok(client) = self.client(8) else {
            return vec![];
        };
        let url = format!("{}/models", self.base_url.trim_end_matches('/'));
        let mut rb = client.get(url);
        if !self.api_key.is_empty() {
            rb = rb.bearer_auth(&self.api_key);
        }
        match rb.send().await {
            Ok(resp) if resp.status().is_success() => resp
                .text()
                .await
                .map(|body| parse_models_json(&body))
                .unwrap_or_default(),
            _ => vec![],
        }
    }

    pub async fn start(&self) -> Result<String, String> {
        if self.status().await {
            return Ok("already running".into());
        }
        let bin = require_bin()?;
        crate::config::Config::ensure_dir();
        let log_path = log_file();
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).write(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let log = opts.open(&log_path).map_err(|e| e.to_string())?;
        let errlog = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = tokio::process::Command::new(&bin);
        cmd.arg("serve").stdout(log).stderr(errlog);
        #[cfg(unix)]
        {
            cmd.process_group(0);
        }
        let child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn `{} serve`: {e}", bin.display()))?;
        let pid = child.id().unwrap_or(0);
        std::fs::write(pid_file(), pid.to_string()).ok();
        for _ in 0..40 {
            if self.status().await {
                return Ok(format!("started (pid {pid})"));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(format!(
            "started (pid {pid}) but {}/health not reachable after 20s (check {})",
            self.server_root(),
            log_path.display()
        ))
    }

    pub async fn stop(&self) -> Result<String, String> {
        let text = std::fs::read_to_string(pid_file()).map_err(|_| {
            "no pid file — server not managed by tuiai (stop it yourself: quit Desktop or stop `magnitude serve`)".to_string()
        })?;
        let pid: i32 = text
            .trim()
            .parse()
            .map_err(|_| "corrupt pid file".to_string())?;
        #[cfg(unix)]
        {
            let cmdline = std::fs::read_to_string(format!("/proc/{pid}/cmdline"))
                .map(|c| c.replace('\0', " "))
                .unwrap_or_default();
            if !cmdline.contains("magnitude") {
                std::fs::remove_file(pid_file()).ok();
                return Err(format!(
                    "pid {pid} is not magnitude anymore ({cmdline:?}); refusing to kill"
                ));
            }
            unsafe {
                let pgid = libc::getpgid(pid);
                let target = if pgid > 0 { -pgid } else { pid };
                libc::kill(target, libc::SIGTERM);
            }
            for _ in 0..10 {
                if !std::path::Path::new(&format!("/proc/{pid}")).exists() {
                    std::fs::remove_file(pid_file()).ok();
                    return Ok(format!("stopped (pid {pid})"));
                }
                tokio::time::sleep(Duration::from_millis(300)).await;
            }
            unsafe {
                let pgid = libc::getpgid(pid);
                let target = if pgid > 0 { -pgid } else { pid };
                libc::kill(target, libc::SIGKILL);
            }
            std::fs::remove_file(pid_file()).ok();
            Ok(format!("stopped (pid {pid}, SIGKILL after SIGTERM)"))
        }
        #[cfg(not(unix))]
        {
            let _ = pid;
            Err("stop is unix-only".into())
        }
    }

    async fn run_cli(&self, args: &[&str]) -> Result<String, String> {
        let bin = require_bin()?;
        let out = tokio::process::Command::new(&bin)
            .args(args)
            .output()
            .await
            .map_err(|e| format!("failed to run `{}`: {e}", bin.display()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if out.status.success() {
            Ok(if stdout.is_empty() { stderr } else { stdout })
        } else {
            let msg = if stderr.is_empty() { stdout } else { stderr };
            Err(if msg.is_empty() {
                format!("`magnitude {}` exited with {}", args.join(" "), out.status)
            } else {
                msg
            })
        }
    }

    pub async fn recommend(&self, limit: u32) -> Result<Vec<RecommendedModel>, String> {
        let lim = limit.to_string();
        let json = self
            .run_cli(&["models", "recommend", "--limit", &lim, "--json"])
            .await?;
        let parsed = parse_recommendations_json(&json);
        if parsed.is_empty() {
            let raw_lines: Vec<RecommendedModel> = json
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty())
                .map(|l| RecommendedModel {
                    id: l.to_string(),
                    detail: String::new(),
                })
                .collect();
            if raw_lines.is_empty() {
                return Err("no recommendations returned".into());
            }
            return Ok(raw_lines);
        }
        Ok(parsed)
    }

    pub async fn recommend_text(&self, limit: u32) -> Result<String, String> {
        let lim = limit.to_string();
        self.run_cli(&["models", "recommend", "--limit", &lim])
            .await
    }

    pub async fn pull<F>(&self, model: &str, on_line: F) -> Result<String, String>
    where
        F: Fn(String) + Send + Sync,
    {
        let bin = require_bin()?;
        let mut child = tokio::process::Command::new(&bin)
            .args(["models", "pull", model])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("failed to run `magnitude models pull`: {e}"))?;

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let mut last_line = String::new();
        let mut last_err = String::new();

        if let Some(out) = stdout {
            let mut lines = BufReader::new(out).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() {
                    last_line = trimmed.clone();
                    on_line(trimmed);
                }
            }
        }
        if let Some(err) = stderr {
            let mut lines = BufReader::new(err).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let trimmed = line.trim().to_string();
                if !trimmed.is_empty() {
                    last_err = trimmed.clone();
                    on_line(trimmed);
                }
            }
        }
        let status = child.wait().await.map_err(|e| e.to_string())?;
        if status.success() {
            Ok(if last_line.is_empty() {
                "pulled".into()
            } else {
                last_line
            })
        } else {
            Err(if !last_err.is_empty() {
                last_err
            } else if !last_line.is_empty() {
                last_line
            } else {
                format!("pull exited with {status}")
            })
        }
    }

    pub async fn load(&self, model: &str) -> Result<String, String> {
        self.run_cli(&["models", "load", model]).await
    }

    pub async fn unload(&self, model: Option<&str>) -> Result<String, String> {
        match model {
            Some(m) => self.run_cli(&["models", "stop", m]).await,
            None => self.run_cli(&["models", "stop"]).await,
        }
    }

    pub async fn delete(&self, model: &str) -> Result<String, String> {
        self.run_cli(&["models", "rm", model]).await
    }

    pub async fn hardware(&self) -> Result<String, String> {
        self.run_cli(&["hardware"]).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn mock_server(
        expected_auth: Option<&'static str>,
        models_body: &'static str,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = tokio::spawn(async move {
            for _ in 0..2 {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req.lines().next().unwrap_or("");
                let resp = if first_line.starts_with("GET /health ") {
                    "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok"
                        .to_string()
                } else if first_line.starts_with("GET /inference/v1/models ") {
                    let ok = match expected_auth {
                        Some(tok) => req
                            .lines()
                            .any(|l| l.eq_ignore_ascii_case(&format!("authorization: bearer {tok}"))),
                        None => true,
                    };
                    if ok {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            models_body.len(),
                            models_body
                        )
                    } else {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                            .to_string()
                    }
                } else {
                    "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                        .to_string()
                };
                let _ = sock.write_all(resp.as_bytes()).await;
            }
        });
        (format!("http://{addr}"), handle)
    }

    #[test]
    fn server_root_strips_inference_suffix() {
        let m1 = MagnitudeMgr::new("http://127.0.0.1:10100/inference/v1", "");
        assert_eq!(m1.server_root(), "http://127.0.0.1:10100");
        assert_eq!(m1.base_url, "http://127.0.0.1:10100/inference/v1");

        let m2 = MagnitudeMgr::new("https://mag.example.ts.net", "");
        assert_eq!(m2.server_root(), "https://mag.example.ts.net");
        assert_eq!(m2.base_url, "https://mag.example.ts.net/inference/v1");

        let m3 = MagnitudeMgr::new("http://127.0.0.1:10100/inference/", "");
        assert_eq!(m3.server_root(), "http://127.0.0.1:10100");
        assert_eq!(m3.base_url, "http://127.0.0.1:10100/inference/v1");
    }

    #[test]
    fn parses_models_and_recommendations() {
        let models = parse_models_json(r#"{"data":[{"id":"qwen3-4b-q4"},{"id":"glm-flash"}]}"#);
        assert_eq!(models, vec!["qwen3-4b-q4", "glm-flash"]);
        assert!(parse_models_json("not json").is_empty());

        let recs = parse_recommendations_json(
            r#"[{"id":"owner/repo:Q4_K_M","quant":"Q4_K_M","fit":"ram","estimatedTokPerSec":18.4}]"#,
        );
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].id, "owner/repo:Q4_K_M");
        assert!(recs[0].detail.contains("18.4 tok/s"));
    }

    #[tokio::test]
    async fn status_and_list_over_http_without_key() {
        let (base, h) = mock_server(None, r#"{"data":[{"id":"local-model-1"}]}"#).await;
        let mgr = MagnitudeMgr::new(base, "");
        assert!(mgr.status().await);
        assert_eq!(mgr.list().await, vec!["local-model-1"]);
        h.await.unwrap();
    }

    #[tokio::test]
    async fn list_sends_bearer_token_when_configured() {
        let (base, h) = mock_server(Some("mag-secret"), r#"{"data":[{"id":"remote-m"}]}"#).await;
        let mgr = MagnitudeMgr::new(base, "mag-secret");
        assert!(mgr.status().await);
        assert_eq!(mgr.list().await, vec!["remote-m"]);
        h.await.unwrap();
    }
}
