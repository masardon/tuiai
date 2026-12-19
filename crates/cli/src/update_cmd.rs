use std::path::PathBuf;

use tuiai_core::mermaid::sha256_hex;
use tuiai_core::update::{is_newer, latest_release, REPO};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn platform_asset() -> Result<&'static str, String> {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    let termux = tuiai_core::util::is_termux();
    match (os, arch, termux) {
        ("linux", "aarch64", true) => Ok("tuiai-aarch64-linux-android"),
        ("linux", "aarch64", false) => Ok("tuiai-aarch64-unknown-linux-musl"),
        ("linux", "x86_64", _) => Ok("tuiai-x86_64-unknown-linux-musl"),
        ("macos", "aarch64", _) => Ok("tuiai-aarch64-apple-darwin"),
        ("macos", "x86_64", _) => Ok("tuiai-x86_64-apple-darwin"),
        _ => Err(format!(
            "unsupported platform ({os}/{arch}) — build from source: cargo install --git https://github.com/{REPO}"
        )),
    }
}

pub async fn self_update() -> Result<String, String> {
    let (tag, assets) = latest_release().await?;
    if tag.is_empty() {
        return Err("release has no tag".into());
    }
    if !is_newer(&tag, VERSION) {
        return Ok(format!("already up to date ({VERSION})"));
    }
    let asset_name = platform_asset()?;
    let Some((_, url)) = assets.iter().find(|(n, _)| n == asset_name) else {
        return Err(format!(
            "release v{} has no asset '{asset_name}' (available: {:?}) — build from source: cargo install --git https://github.com/{REPO}",
            tag,
            assets.iter().map(|(n, _)| n).collect::<Vec<_>>()
        ));
    };
    let Some((_, sum_url)) = assets.iter().find(|(n, _)| n == "sha256sums.txt") else {
        return Err("release is missing sha256sums.txt — refusing unverified update".into());
    };
    let client = reqwest::Client::new();
    let sum_text = client
        .get(sum_url)
        .timeout(std::time::Duration::from_secs(15))
        .header("User-Agent", "TuiAi-updater")
        .send()
        .await
        .map_err(|e| format!("checksum download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("checksum download failed: {e}"))?
        .text()
        .await
        .map_err(|e| format!("checksum read failed: {e}"))?;
    let want = sum_text
        .lines()
        .find_map(|l| {
            let mut cols = l.split_whitespace();
            let hash = cols.next()?;
            let file = cols.next()?.trim_start_matches('*');
            if file == asset_name {
                Some(hash.to_string())
            } else {
                None
            }
        })
        .ok_or_else(|| {
            format!(
                "sha256sums.txt has no exact entry for '{asset_name}' — refusing unverified update"
            )
        })?;
    let bytes = client
        .get(url)
        .timeout(std::time::Duration::from_secs(300))
        .header("User-Agent", "TuiAi-updater")
        .send()
        .await
        .map_err(|e| format!("download failed: {e}"))?
        .error_for_status()
        .map_err(|e| format!("download failed: {e}"))?
        .bytes()
        .await
        .map_err(|e| format!("download failed: {e}"))?;
    if bytes.len() < 1_000_000 {
        return Err("downloaded file too small — refusing to install".into());
    }
    let got = sha256_hex(&bytes);
    if !want.eq_ignore_ascii_case(&got) {
        return Err(format!(
            "checksum mismatch (want {want}, got {got}) — aborting"
        ));
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let tmp: PathBuf = exe.with_extension(format!("new-{}", std::process::id()));
    std::fs::write(&tmp, &bytes).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))
            .map_err(|e| e.to_string())?;
    }
    let backup = exe.with_extension("bak");
    let _ = std::fs::rename(&exe, &backup);
    std::fs::rename(&tmp, &exe).map_err(|e| {
        let _ = std::fs::rename(&backup, &exe);
        format!("replace failed: {e}")
    })?;
    Ok(format!(
        "updated {VERSION} → {tag} (backup at {})",
        backup.display()
    ))
}
