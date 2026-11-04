use std::path::Path;

use sha2::{Digest, Sha256};

pub fn extract_blocks(md: &str) -> Vec<String> {
    let mut blocks = vec![];
    let mut current: Option<String> = None;
    for line in md.lines() {
        let t = line.trim();
        if let Some(body) = current.as_mut() {
            if t.starts_with("```") {
                blocks.push(std::mem::take(body));
                current = None;
            } else {
                body.push_str(line);
                body.push('\n');
            }
        } else if t == "```mermaid" {
            current = Some(String::new());
        }
    }
    blocks
}

fn mermaid_js_cache() -> std::path::PathBuf {
    crate::config::config_dir().join("mermaid.min.js")
}

async fn fetch_mermaid_js() -> Result<String, String> {
    let cached = mermaid_js_cache();
    if let Ok(text) = std::fs::read_to_string(&cached) {
        if text.len() > 100_000 {
            return Ok(text);
        }
    }
    let urls = [
        "https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js",
        "https://unpkg.com/mermaid@11/dist/mermaid.min.js",
    ];
    for url in urls {
        let resp = reqwest::Client::new()
            .get(url)
            .timeout(std::time::Duration::from_secs(20))
            .send()
            .await;
        if let Ok(r) = resp {
            if r.status().is_success() {
                if let Ok(text) = r.text().await {
                    if text.len() > 100_000 {
                        let _ = std::fs::write(&cached, &text);
                        return Ok(text);
                    }
                }
            }
        }
    }
    Err("could not fetch mermaid.js (offline?) — falling back to CDN tag".into())
}

const HTML_HEAD: &str = r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>TuiAi diagrams</title>
<style>
body{font-family:system-ui,sans-serif;background:#fafafa;color:#222;margin:1rem}
.diagram{background:#fff;border:1px solid #ddd;border-radius:8px;padding:1rem;margin:1rem 0;overflow-x:auto}
pre.raw{background:#f4f4f4;padding:.5rem;border-radius:6px;font-size:.85rem;white-space:pre-wrap}
</style>
</head><body>
<h2>Diagrams</h2>
"#;

pub async fn export_html(md: &str, out_path: &Path) -> Result<std::path::PathBuf, String> {
    let blocks = extract_blocks(md);
    if blocks.is_empty() {
        return Err("no ```mermaid blocks found in the input".into());
    }
    let mut html = String::from(HTML_HEAD);
    for (i, b) in blocks.iter().enumerate() {
        let escaped = b
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        html.push_str(&format!(
            "<div class=\"diagram\"><div class=\"mermaid\" id=\"d{i}\">\n{escaped}\n</div><details><summary>source</summary><pre class=\"raw\">{escaped}</pre></details></div>\n"
        ));
    }
    html.push_str("</body>\n");
    match fetch_mermaid_js().await {
        Ok(js) => {
            let script = format!(
                "<script>\n{js}\n</script>\n<script>mermaid.initialize({{startOnLoad:true, securityLevel:'strict'}});</script>\n"
            );
            let html = html.replace("</body>", &format!("{script}</body>"));
            std::fs::write(out_path, html).map_err(|e| e.to_string())?;
        }
        Err(warn) => {
            let fallback = format!(
                "<script src=\"https://cdn.jsdelivr.net/npm/mermaid@11/dist/mermaid.min.js\"></script>\n<script>mermaid.initialize({{startOnLoad:true}});</script>\n<!-- {warn} -->\n"
            );
            let html = html.replace("</body>", &format!("{fallback}</body>"));
            std::fs::write(out_path, html).map_err(|e| e.to_string())?;
        }
    }
    Ok(out_path.to_path_buf())
}

pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_mermaid_blocks() {
        let md = "# doc\n```mermaid\ngraph TD\nA-->B\n```\n\n```python\nx=1\n```\ntext";
        let blocks = extract_blocks(md);
        assert_eq!(blocks.len(), 1);
        assert!(blocks[0].contains("graph TD"));
    }

    #[test]
    fn none_when_absent() {
        assert!(extract_blocks("just text\n```\ncode\n```").is_empty());
    }

    #[test]
    fn sha_works() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
