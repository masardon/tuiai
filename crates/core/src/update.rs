use std::path::PathBuf;

pub const REPO: &str = "masardon/tuiai";
const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn version_tuple(v: &str) -> Vec<u64> {
    v.split('.')
        .map(|p| {
            p.chars()
                .take_while(|c| c.is_ascii_digit())
                .collect::<String>()
                .parse::<u64>()
                .unwrap_or(0)
        })
        .collect()
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    let l = version_tuple(latest);
    let c = version_tuple(current);
    for i in 0..l.len().max(c.len()) {
        let a = l.get(i).copied().unwrap_or(0);
        let b = c.get(i).copied().unwrap_or(0);
        if a != b {
            return a > b;
        }
    }
    false
}

pub async fn latest_release() -> Result<(String, Vec<(String, String)>), String> {
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let mut rb = reqwest::Client::new()
        .get(&url)
        .timeout(std::time::Duration::from_secs(15));
    if let Ok(tok) = std::env::var("GITHUB_TOKEN").or_else(|_| std::env::var("GH_TOKEN")) {
        rb = rb.header("Authorization", format!("token {tok}"));
    }
    let resp = rb
        .header("User-Agent", "TuiAi-updater")
        .send()
        .await
        .map_err(|e| format!("cannot reach github: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("github returned {}", resp.status()));
    }
    let v: serde_json::Value = resp.json().await.map_err(|e| e.to_string())?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .unwrap_or("")
        .trim_start_matches('v')
        .to_string();
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    let name = a.get("name").and_then(|n| n.as_str())?.to_string();
                    let url = a
                        .get("browser_download_url")
                        .and_then(|u| u.as_str())?
                        .to_string();
                    Some((name, url))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok((tag, assets))
}

pub async fn check_latest() -> Result<Option<String>, String> {
    let (tag, _) = latest_release().await?;
    if tag.is_empty() {
        return Err("release has no tag".into());
    }
    if is_newer(&tag, VERSION) {
        Ok(Some(tag))
    } else {
        Ok(None)
    }
}

fn cache_path() -> PathBuf {
    crate::config::config_dir().join("update-check")
}

pub fn check_disabled() -> bool {
    std::env::var("TUIAI_NO_UPDATE_CHECK")
        .map(|v| v == "1")
        .unwrap_or(false)
}

fn today() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

pub fn should_check() -> bool {
    match std::fs::read_to_string(cache_path()) {
        Ok(stamp) => stamp.trim() != today(),
        Err(_) => true,
    }
}

pub fn mark_checked() {
    let p = cache_path();
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, today());
}

pub async fn startup_check() -> Option<String> {
    if check_disabled() || !should_check() {
        return None;
    }
    mark_checked();
    check_latest().await.ok().flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn tuple_and_newer_ordering() {
        assert!(is_newer("0.2.0", "0.1.9"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(is_newer("0.1.10", "0.1.9"));
        assert!(!is_newer("0.1.9", "0.1.9"));
        assert!(!is_newer("0.1.8", "0.1.9"));
        assert!(is_newer("0.2", "0.1.9"));
        assert!(!is_newer("0.1", "0.1.9"));
        assert_eq!(version_tuple("1.2.3"), vec![1, 2, 3]);
    }

    #[test]
    fn should_check_is_daily() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("tuiai-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::env::set_var("TUIAI_CONFIG_DIR", &dir);
        assert!(should_check());
        mark_checked();
        assert!(!should_check());
        std::fs::write(dir.join("update-check"), "2000-01-01").unwrap();
        assert!(should_check());
        let _ = std::fs::remove_dir_all(&dir);
        std::env::remove_var("TUIAI_CONFIG_DIR");
    }

    #[test]
    fn disabled_by_env_flag() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::set_var("TUIAI_NO_UPDATE_CHECK", "1");
        assert!(check_disabled());
        std::env::set_var("TUIAI_NO_UPDATE_CHECK", "0");
        assert!(!check_disabled());
        std::env::remove_var("TUIAI_NO_UPDATE_CHECK");
        assert!(!check_disabled());
    }
}
