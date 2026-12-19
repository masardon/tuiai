use std::net::{IpAddr, ToSocketAddrs};
use std::time::Duration;

use serde_json::Value;

use super::ToolError;

pub fn allow_private() -> bool {
    std::env::var("TUIAI_FETCH_ALLOW_PRIVATE")
        .map(|v| v == "1")
        .unwrap_or(false)
}

pub fn ip_private(ip: &IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xC0) == 64)
                || (o[0] == 192 && o[1] == 0 && (o[2] == 0 || o[2] == 2))
                || (o[0] == 198 && (o[1] == 18 || o[1] == 19))
                || (o[0] == 198 && o[1] == 51 && o[2] == 100)
                || (o[0] == 203 && o[1] == 0 && o[2] == 113)
                || (o[0] & 0xF0) == 240
        }
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            if let Some(v4) = v6.to_ipv4_mapped() {
                return ip_private(&IpAddr::V4(v4));
            }
            if seg[0] == 0
                && seg[1] == 0
                && seg[2] == 0
                && seg[3] == 0
                && seg[4] == 0
                && seg[5] == 0
                && !v6.is_loopback()
                && !v6.is_unspecified()
            {
                // Deprecated IPv4-compatible IPv6 (::a.b.c.d)
                return true;
            }
            if let Some(v4) = v6.to_ipv4() {
                if seg[0] == 0x2002 {
                    return ip_private(&IpAddr::V4(v4));
                }
                if seg[0] == 0x0064 && seg[1] == 0xff9b {
                    return ip_private(&IpAddr::V4(v4));
                }
            }
            // Local-use NAT64 (64:ff9b:1::/48)
            if seg[0] == 0x0064 && seg[1] == 0xff9b && seg[2] == 0x0001 {
                return true;
            }
            // Teredo (2001:0000::/32)
            if seg[0] == 0x2001 && seg[1] == 0x0000 {
                return true;
            }
            // Site-local deprecated (fec0::/10)
            if (seg[0] & 0xffc0) == 0xfec0 {
                return true;
            }
            v6.is_loopback()
                || v6.is_unique_local()
                || v6.is_unicast_link_local()
                || v6.is_unspecified()
                || v6.is_multicast()
        }
    }
}

pub fn host_private_sync(host: &str) -> bool {
    if let Ok(ip) = host.parse::<IpAddr>() {
        return ip_private(&ip);
    }
    match (host, 80).to_socket_addrs() {
        Ok(mut addrs) => addrs.any(|a| ip_private(&a.ip())),
        Err(_) => true,
    }
}

pub async fn host_private(host: &str) -> bool {
    let host = host.to_string();
    tokio::task::spawn_blocking(move || host_private_sync(&host))
        .await
        .unwrap_or(true)
}

struct SafeClient {
    client: reqwest::Client,
}

impl SafeClient {
    fn new() -> SafeClient {
        SafeClient {
            client: reqwest::Client::builder()
                .use_rustls_tls()
                .redirect(reqwest::redirect::Policy::none())
                .timeout(Duration::from_secs(15))
                .build()
                .expect("client"),
        }
    }

    async fn validate_host(&self, url: &reqwest::Url) -> Result<(), ToolError> {
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(ToolError::s("Error: only http(s) URLs are supported."));
        }
        if allow_private() {
            return Ok(());
        }
        let host = url.host_str().unwrap_or_default().to_string();
        if host_private(&host).await {
            return Err(ToolError::s(format!(
                "Error: '{host}' resolves to a private/local address — blocked as an SSRF guard. Set TUIAI_FETCH_ALLOW_PRIVATE=1 to override."
            )));
        }
        Ok(())
    }

    async fn get_with_hops(
        &self,
        url: &str,
    ) -> Result<(reqwest::Url, reqwest::Response), ToolError> {
        let mut current =
            reqwest::Url::parse(url).map_err(|e| ToolError::s(format!("Error: bad URL: {e}")))?;
        let mut auth: Option<String> = None;
        if current.host_str() == Some("api.github.com") {
            auth = std::env::var("GITHUB_TOKEN")
                .or_else(|_| std::env::var("GH_TOKEN"))
                .ok()
                .map(|t| format!("token {t}"));
        }
        for _ in 0..5 {
            self.validate_host(&current).await?;
            let mut rb = self.client.get(current.clone());
            if let Some(tok) = &auth {
                if current.host_str() == Some("api.github.com") {
                    rb = rb.header(reqwest::header::AUTHORIZATION, tok.clone());
                }
            }
            rb = rb.header(
                reqwest::header::USER_AGENT,
                "TuiAi/0.1 (+https://github.com/masardon/tuiai)",
            );
            let resp = rb
                .send()
                .await
                .map_err(|e| ToolError::s(format!("Error: fetch failed: {e}")))?;
            let status = resp.status();
            if status.is_redirection() {
                let loc = resp
                    .headers()
                    .get("location")
                    .and_then(|v| v.to_str().ok())
                    .ok_or_else(|| ToolError::s("Error: redirect without Location header."))?;
                current = current
                    .join(loc)
                    .map_err(|e| ToolError::s(format!("Error: bad redirect: {e}")))?;
                continue;
            }
            if !status.is_success() {
                return Err(ToolError::s(format!("HTTP {status} for {current}")));
            }
            return Ok((current, resp));
        }
        Err(ToolError::s("Error: too many redirects (max 5)."))
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '&' {
            out.push(c);
            continue;
        }
        let mut entity = String::new();
        let mut semi = false;
        for e in chars.by_ref() {
            if e == ';' {
                semi = true;
                break;
            }
            entity.push(e);
            if entity.len() > 10 {
                break;
            }
        }
        if !semi {
            out.push('&');
            out.push_str(&entity);
            continue;
        }
        out.push_str(&match entity.as_str() {
            "amp" => "&".into(),
            "lt" => "<".into(),
            "gt" => ">".into(),
            "quot" => "\"".into(),
            "apos" | "#x27" | "#39" => "'".into(),
            "nbsp" => " ".into(),
            other => {
                if let Some(num) = other.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
                    char::from_u32(num).map(String::from).unwrap_or_default()
                } else {
                    String::new()
                }
            }
        });
    }
    out
}

fn html_to_text(html: &str) -> String {
    let re_script = regex::Regex::new("(?is)<(script|style)[^>]*>.*?</(script|style)>").unwrap();
    let re_block =
        regex::Regex::new(r"(?i)</?(p|div|br|tr|li|h[1-6]|section|article)[^>]*>").unwrap();
    let cleaned = re_script.replace_all(html, " ");
    let spaced = re_block.replace_all(&cleaned, "\n");
    let text = strip_tags(&spaced);
    let text = unescape(&text);
    let mut lines: Vec<&str> = text.lines().map(str::trim).collect();
    lines.dedup();
    let mut out = String::new();
    let mut blank = 0;
    for line in lines {
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub async fn fetch_url(url: &str) -> Result<String, ToolError> {
    let client = SafeClient::new();
    let (final_url, resp) = client.get_with_hops(url).await?;
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let mut bytes: Vec<u8> = vec![];
    use futures::StreamExt;
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| ToolError::s(format!("Error: read failed: {e}")))?;
        bytes.extend_from_slice(&chunk);
        if bytes.len() > 500_000 {
            break;
        }
    }
    let body = String::from_utf8_lossy(&bytes);
    let text = if ct.contains("html") || ct.contains("xml") || body.trim_start().starts_with('<') {
        html_to_text(&body)
    } else {
        body.into_owned()
    };
    let text = text.trim().to_string();
    if text.is_empty() {
        return Err(ToolError::s("Error: empty response body."));
    }
    let head: String = text.chars().take(30_000).collect();
    Ok(format!("URL: {final_url}\n\n{head}"))
}

struct SearchHit {
    title: String,
    url: String,
    snippet: String,
}

fn parse_ddg(html: &str) -> Vec<SearchHit> {
    let re_link = regex::Regex::new(
        r#"(?is)<a[^>]+class="[^"]*result__a[^"]*"[^>]+href="([^"]+)"[^>]*>(.*?)</a>"#,
    )
    .unwrap();
    let re_snip =
        regex::Regex::new(r#"(?is)<a[^>]+class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</a>"#)
            .unwrap();
    let re_tag = regex::Regex::new(r"(?s)<[^>]+>").unwrap();
    let mut hits = vec![];
    for (i, cap) in re_link.captures_iter(html).enumerate() {
        let raw = cap[1].to_string();
        let decoded = if let Some(rest) = raw.strip_prefix("/l/?uddg=") {
            let enc = rest.split('&').next().unwrap_or(rest);
            percent_decode(enc)
        } else {
            raw
        };
        let title = re_tag.replace_all(&cap[2], "").to_string();
        let snippet = re_snip
            .captures_iter(html)
            .nth(i)
            .map(|s| re_tag.replace_all(&s[1], "").to_string())
            .unwrap_or_default();
        if !title.is_empty() && !decoded.is_empty() {
            hits.push(SearchHit {
                title,
                url: decoded,
                snippet,
            });
        }
        if hits.len() >= 8 {
            break;
        }
    }
    hits
}

fn percent_decode(s: &str) -> String {
    let mut out = String::new();
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(b as char);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

async fn search_ddg(query: &str) -> Vec<SearchHit> {
    let url = format!("https://html.duckduckgo.com/html/?q={}", urlencode(query));
    let client = reqwest::Client::builder()
        .use_rustls_tls()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let resp = client
        .get(&url)
        .header("User-Agent", "Mozilla/5.0 (X11; Linux x86_64) TuiAi")
        .send()
        .await;
    match resp {
        Ok(r) if r.status().is_success() => match r.text().await {
            Ok(html) => parse_ddg(&html),
            Err(_) => vec![],
        },
        _ => vec![],
    }
}

fn urlencode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

async fn search_wikipedia(query: &str) -> Vec<SearchHit> {
    let url = format!(
        "https://en.wikipedia.org/w/api.php?action=query&list=search&format=json&srlimit=5&srsearch={}",
        urlencode(query)
    );
    let client = reqwest::Client::builder()
        .use_rustls_tls()
        .timeout(Duration::from_secs(10))
        .build()
        .unwrap();
    let resp = client.get(&url).send().await;
    let re_tag = regex::Regex::new(r"(?s)<[^>]+>").unwrap();
    match resp {
        Ok(r) if r.status().is_success() => match r.json::<Value>().await {
            Ok(v) => v
                .pointer("/query/search")
                .and_then(|s| s.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| {
                            let title = item.get("title").and_then(|t| t.as_str())?;
                            let snippet =
                                item.get("snippet").and_then(|s| s.as_str()).unwrap_or("");
                            Some(SearchHit {
                                title: title.to_string(),
                                url: format!(
                                    "https://en.wikipedia.org/wiki/{}",
                                    urlencode(&title.replace(' ', "_"))
                                ),
                                snippet: re_tag.replace_all(snippet, "").to_string(),
                            })
                        })
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => vec![],
        },
        _ => vec![],
    }
}

pub async fn web_search(query: &str) -> Result<String, ToolError> {
    let mut hits = search_ddg(query).await;
    if hits.is_empty() {
        hits = search_wikipedia(query).await;
    }
    if hits.is_empty() {
        return Err(ToolError::s(format!("Error: no results for '{query}'.")));
    }
    let mut out = format!("Web results for '{query}':\n\n");
    for (i, h) in hits.iter().take(8).enumerate() {
        out.push_str(&format!(
            "{}. {}\n   {}\n   {}\n\n",
            i + 1,
            h.title,
            h.url,
            h.snippet.trim()
        ));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_ips_detected() {
        assert!(host_private_sync("127.0.0.1"));
        assert!(host_private_sync("10.0.0.1"));
        assert!(host_private_sync("192.168.1.1"));
        assert!(host_private_sync("169.254.169.254"));
        assert!(host_private_sync("100.64.1.1"));
        assert!(host_private_sync("::1"));
        assert!(host_private_sync("::ffff:127.0.0.1"));
        assert!(host_private_sync("[::ffff:10.0.0.1]"));
        assert!(host_private_sync("0.0.0.0"));
        assert!(!host_private_sync("1.1.1.1"));
        assert!(!host_private_sync("8.8.8.8"));
    }

    #[test]
    fn unknown_host_treated_private() {
        assert!(host_private_sync("this-host-does-not-exist.invalid"));
    }

    #[test]
    fn html_cleaning() {
        let html = r#"<html><script>evil()</script><body><h1>Title</h1><p>Hello &amp; welcome</p></body></html>"#;
        let text = html_to_text(html);
        assert!(text.contains("Title"));
        assert!(text.contains("Hello & welcome"));
        assert!(!text.contains("evil"));
    }

    #[test]
    fn ddg_parsing_from_fixture_shape() {
        let html = r#"
        <a class="result__a" href="https://example.com/page">Example Page</a>
        <a class="result__snippet">A great snippet</a>
        <a class="result__a" href="/l/?uddg=https%3A%2F%2Fexample.org%2Fx&amp;rut=abc">Second</a>
        "#;
        let hits = parse_ddg(html);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Example Page");
        assert_eq!(hits[1].url, "https://example.org/x");
    }
}
