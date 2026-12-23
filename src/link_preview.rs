use std::fs;
use std::io::Read;
use std::net::{IpAddr, Ipv6Addr};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::media::MEDIA_CACHE_DIR;
use crate::models::LinkPreviewData;

const LINK_PREVIEWS_SUBDIR: &str = "link_previews";
const MAX_HTML_BYTES: u64 = 256 * 1024;
const MAX_IMAGE_BYTES: u64 = 512 * 1024;
const MAX_REDIRECTS: usize = 4;
const FETCH_TIMEOUT_SECS: u64 = 3;
const USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/126.0.0.0 Safari/537.36";

const CACHE_SUBDIRS: &[&str] = &[
    "thumbs",
    "images",
    "stickers",
    "videos",
    "audio",
    "docs",
    LINK_PREVIEWS_SUBDIR,
];

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CachedLinkPreview {
    url: String,
    title: String,
    description: Option<String>,
    domain: String,
    image_path: Option<String>,
}

impl From<CachedLinkPreview> for LinkPreviewData {
    fn from(c: CachedLinkPreview) -> Self {
        let image_path = c.image_path.filter(|p| Path::new(p).is_file());
        Self {
            url: c.url,
            title: c.title,
            description: c.description,
            domain: c.domain,
            image_path,
        }
    }
}

impl From<&LinkPreviewData> for CachedLinkPreview {
    fn from(p: &LinkPreviewData) -> Self {
        Self {
            url: p.url.clone(),
            title: p.title.clone(),
            description: p.description.clone(),
            domain: p.domain.clone(),
            image_path: p.image_path.clone(),
        }
    }
}

#[allow(dead_code)]
pub async fn fetch_link_preview(url: String) -> Option<LinkPreviewData> {
    let url = url.trim().to_string();
    if !is_allowed_url(&url) {
        return None;
    }

    let hash = hash_url(&url);
    let cache_dir = Path::new(MEDIA_CACHE_DIR).join(LINK_PREVIEWS_SUBDIR);
    let json_path = cache_dir.join(format!("{hash}.json"));

    if let Some(cached) = read_cached_preview(&json_path) {
        return Some(cached);
    }

    let img_path = cache_dir.join(format!("{hash}.img"));
    tokio::task::spawn_blocking(move || {
        // Re-check cache in case another task wrote it while scheduling.
        if let Some(cached) = read_cached_preview(&json_path) {
            return Some(cached);
        }

        let (final_url, html, og_image_url) = fetch_html_and_meta(&url)?;
        let mut preview = parse_link_preview_html(&final_url, &html)?;
        preview.url = url.clone();

        if let Some(raw_img) = og_image_url
            && let Some(resolved_img) = resolve_url(&final_url, &raw_img)
            && is_allowed_url(&resolved_img)
            && let Some(bytes) = download_image_bytes(&resolved_img)
            && fs::create_dir_all(&cache_dir).is_ok()
            && atomic_write_bytes(&img_path, &bytes).is_ok()
        {
            preview.image_path = Some(img_path.to_string_lossy().into_owned());
        }

        let _ = fs::create_dir_all(&cache_dir);
        if let Ok(json) = serde_json::to_vec(&CachedLinkPreview::from(&preview)) {
            let _ = atomic_write_bytes(&json_path, &json);
        }

        Some(preview)
    })
    .await
    .ok()
    .flatten()
}

#[allow(dead_code)]
pub fn cache_dir_size_bytes(dir: &Path) -> u64 {
    if !dir.exists() {
        return 0;
    }
    let mut total: u64 = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            if ft.is_dir() {
                stack.push(entry.path());
            } else if ft.is_file()
                && let Ok(meta) = entry.metadata()
            {
                total = total.saturating_add(meta.len());
            }
        }
    }
    total
}

#[allow(dead_code)]
pub fn clear_media_cache_keep_active() -> anyhow::Result<u64> {
    let base = Path::new(MEDIA_CACHE_DIR);
    let before = cache_dir_size_bytes(base);

    if base.exists() {
        remove_files_best_effort(base);
    }

    for sub in CACHE_SUBDIRS {
        let _ = fs::create_dir_all(base.join(sub));
    }

    let after = cache_dir_size_bytes(base);
    Ok(before.saturating_sub(after))
}

fn remove_files_best_effort(root: &Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let path = entry.path();
            if ft.is_dir() {
                stack.push(path);
            } else if ft.is_file() {
                // Gracefully ignore files locked by the OS (e.g. an active video on Windows).
                let _ = fs::remove_file(&path);
            }
        }
    }
}

fn read_cached_preview(path: &Path) -> Option<LinkPreviewData> {
    let bytes = fs::read(path).ok()?;
    let cached: CachedLinkPreview = serde_json::from_slice(&bytes).ok()?;
    Some(cached.into())
}

fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp: PathBuf = path.with_extension(format!(
        "{}.tmp",
        path.extension().and_then(|e| e.to_str()).unwrap_or("cache")
    ));
    if fs::write(&tmp, bytes).is_ok() {
        if fs::rename(&tmp, path).is_ok() {
            return Ok(());
        }
        let _ = fs::remove_file(&tmp);
    }
    fs::write(path, bytes)
}

fn build_agent() -> ureq::Agent {
    let tls = whatsapp_rust::http::UreqHttpClient::tls_config_builder().build();
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(FETCH_TIMEOUT_SECS)))
        .timeout_connect(Some(Duration::from_secs(FETCH_TIMEOUT_SECS)))
        .max_redirects(0)
        .tls_config(tls)
        .http_status_as_error(false)
        .build()
        .new_agent()
}

fn fetch_html_and_meta(start_url: &str) -> Option<(String, String, Option<String>)> {
    let agent = build_agent();
    let mut current = start_url.to_string();

    for _ in 0..=MAX_REDIRECTS {
        if !is_allowed_url(&current) {
            return None;
        }
        let mut response = agent
            .get(&current)
            .header("User-Agent", USER_AGENT)
            .header(
                "Accept",
                "text/html,application/xhtml+xml;q=0.9,*/*;q=0.1",
            )
            .header("Accept-Language", "pt-BR,pt;q=0.9,en-US;q=0.8,en;q=0.7")
            .call()
            .ok()?;

        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = response.headers().get("location")?.to_str().ok()?;
            current = resolve_url(&current, loc)?;
            continue;
        }

        if !(200..300).contains(&status) {
            return None;
        }

        if let Some(mime) = response.body().mime_type() {
            let lower = mime.to_ascii_lowercase();
            if !lower.contains("html") {
                return None;
            }
        }

        let mut bytes = Vec::new();
        response
            .body_mut()
            .as_reader()
            .take(MAX_HTML_BYTES)
            .read_to_end(&mut bytes)
            .ok()?;

        let html = String::from_utf8_lossy(&bytes).into_owned();
        let og_image = extract_meta_tags(&html).image;
        return Some((current, html, og_image));
    }

    None
}

fn download_image_bytes(image_url: &str) -> Option<Vec<u8>> {
    let agent = build_agent();
    let mut current = image_url.to_string();

    for _ in 0..=MAX_REDIRECTS {
        if !is_allowed_url(&current) {
            return None;
        }
        let mut response = agent
            .get(&current)
            .header("User-Agent", USER_AGENT)
            .header("Accept", "image/webp,image/png,image/jpeg,image/*;q=0.8")
            .call()
            .ok()?;

        let status = response.status().as_u16();
        if matches!(status, 301 | 302 | 303 | 307 | 308) {
            let loc = response.headers().get("location")?.to_str().ok()?;
            current = resolve_url(&current, loc)?;
            continue;
        }

        if !(200..300).contains(&status) {
            return None;
        }

        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_IMAGE_BYTES)
            .read_to_vec()
            .ok()?;

        if is_supported_image(&bytes) {
            return Some(bytes);
        }
        return None;
    }

    None
}

fn is_supported_image(bytes: &[u8]) -> bool {
    bytes.starts_with(b"\xFF\xD8\xFF")
        || bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        || bytes.starts_with(b"GIF8")
        || (bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP")
}

fn hash_url(url: &str) -> String {
    let mut h1: u64 = 0xcbf29ce484222325;
    let mut h2: u64 = 0x84222325cbf29ce4;
    for (i, &b) in url.as_bytes().iter().enumerate() {
        h1 ^= b as u64;
        h1 = h1.wrapping_mul(0x100000001b3);
        h2 ^= (b as u64).wrapping_add(i as u64);
        h2 = h2.wrapping_mul(0x00000100000001b3).rotate_left(13);
    }
    format!("{h1:016x}{h2:016x}")
}

fn is_allowed_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    if !(lower.starts_with("http://") || lower.starts_with("https://")) {
        return false;
    }

    let Some(host) = extract_raw_host(url) else {
        return false;
    };
    let host_lower = host.to_ascii_lowercase();
    if host_lower.is_empty()
        || host_lower == "localhost"
        || host_lower.ends_with(".localhost")
        || host_lower.ends_with(".local")
        || host_lower.ends_with(".internal")
    {
        return false;
    }

    if let Ok(ip) = host_lower.parse::<IpAddr>() {
        return !is_blocked_ip(ip);
    }

    true
}

fn is_blocked_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_unspecified()
                || (a == 100 && (64..=127).contains(&b))
                || a == 0
        }
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_blocked_ip(IpAddr::V4(mapped));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_ipv6_unique_local(v6)
                || is_ipv6_link_local(v6)
        }
    }
}

fn is_ipv6_unique_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xfe00) == 0xfc00
}

fn is_ipv6_link_local(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xffc0) == 0xfe80
}

fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let idx = url.find("://")?;
    let scheme = &url[..idx];
    let rest = &url[idx + 3..];
    Some((scheme, rest))
}

fn extract_raw_host(url: &str) -> Option<&str> {
    let (_, rest) = split_scheme(url)?;
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, hp)| hp);

    if let Some(stripped) = host_port.strip_prefix('[') {
        let close = stripped.find(']')?;
        return Some(&stripped[..close]);
    }

    let host = host_port
        .split_once(':')
        .map_or(host_port, |(h, _)| h);
    if host.is_empty() { None } else { Some(host) }
}

fn extract_domain(url: &str) -> String {
    let Some(host) = extract_raw_host(url) else {
        return String::new();
    };
    let lower = host.to_ascii_lowercase();
    lower.strip_prefix("www.").unwrap_or(&lower).to_string()
}

fn resolve_url(base: &str, href: &str) -> Option<String> {
    let href = href.trim();
    if href.is_empty() {
        return None;
    }
    let lower = href.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Some(href.to_string());
    }
    let (scheme, rest) = split_scheme(base)?;
    if href.starts_with("//") {
        return Some(format!("{scheme}:{href}"));
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if href.starts_with('/') {
        return Some(format!("{scheme}://{authority}{href}"));
    }
    None
}

#[derive(Default)]
struct ExtractedMeta {
    title: Option<String>,
    description: Option<String>,
    image: Option<String>,
}

fn parse_link_preview_html(url: &str, html: &str) -> Option<LinkPreviewData> {
    let domain = extract_domain(url);
    if domain.is_empty() {
        return None;
    }

    let meta = extract_meta_tags(html);
    let title = meta
        .title
        .or_else(|| extract_title_tag(html))
        .map(|s| truncate_chars(&s, 200))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| domain.clone());

    let description = meta
        .description
        .map(|s| truncate_chars(&s, 300))
        .filter(|s| !s.is_empty());

    Some(LinkPreviewData {
        url: url.to_string(),
        title,
        description,
        domain,
        image_path: None,
    })
}

fn extract_meta_tags(html: &str) -> ExtractedMeta {
    let mut out = ExtractedMeta::default();
    let lower = html.to_ascii_lowercase();
    let mut search_from = 0;

    let mut tw_title: Option<String> = None;
    let mut tw_desc: Option<String> = None;
    let mut meta_desc: Option<String> = None;
    let mut tw_image: Option<String> = None;

    while let Some(rel) = lower[search_from..].find("<meta") {
        let start = search_from + rel;
        let after_name = start + 5;
        if let Some(next_ch) = html[after_name..].chars().next()
            && !next_ch.is_whitespace()
            && next_ch != '/'
        {
            search_from = after_name;
            continue;
        }

        let Some(tag_end) = find_tag_end(html, after_name) else {
            break;
        };
        let attrs = parse_html_attrs(&html[after_name..tag_end]);
        search_from = tag_end + 1;

        let mut key: Option<String> = None;
        let mut content: Option<String> = None;
        for (k, v) in attrs {
            if (k == "property" || k == "name") && key.is_none() {
                key = Some(v.to_ascii_lowercase());
            } else if k == "content" && content.is_none() {
                content = Some(v);
            }
        }

        let (Some(key), Some(raw_content)) = (key, content) else {
            continue;
        };
        let value = normalize_whitespace(&decode_html_entities(&raw_content));
        if value.is_empty() {
            continue;
        }

        match key.as_str() {
            "og:title" if out.title.is_none() => out.title = Some(value),
            "og:description" if out.description.is_none() => out.description = Some(value),
            "og:image" if out.image.is_none() => out.image = Some(value),
            "twitter:title" if tw_title.is_none() => tw_title = Some(value),
            "twitter:description" if tw_desc.is_none() => tw_desc = Some(value),
            "twitter:image" if tw_image.is_none() => tw_image = Some(value),
            "description" if meta_desc.is_none() => meta_desc = Some(value),
            _ => {}
        }
    }

    if out.title.is_none() {
        out.title = tw_title;
    }
    if out.description.is_none() {
        out.description = tw_desc.or(meta_desc);
    }
    if out.image.is_none() {
        out.image = tw_image;
    }

    out
}

fn find_tag_end(html: &str, from: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    for (rel, ch) in html[from..].char_indices() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => {}
            None if ch == '"' || ch == '\'' => quote = Some(ch),
            None if ch == '>' => return Some(from + rel),
            None => {}
        }
    }
    None
}

fn parse_html_attrs(src: &str) -> Vec<(String, String)> {
    let mut attrs = Vec::new();
    let bytes = src.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let name = src[name_start..i].to_ascii_lowercase();
        if name.is_empty() {
            i += 1;
            continue;
        }

        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] != b'=' {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }

        let val = if bytes[i] == b'"' || bytes[i] == b'\'' {
            let q = bytes[i];
            i += 1;
            let v_start = i;
            while i < bytes.len() && bytes[i] != q {
                i += 1;
            }
            let v = &src[v_start..i];
            if i < bytes.len() {
                i += 1;
            }
            v
        } else {
            let v_start = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            &src[v_start..i]
        };

        attrs.push((name, val.to_string()));
    }

    attrs
}

fn extract_title_tag(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start = lower.find("<title")?;
    let open_end = start + lower[start..].find('>')? + 1;
    let close = open_end + lower[open_end..].find("</title>")?;
    let raw = &html[open_end..close];
    let cleaned = normalize_whitespace(&decode_html_entities(raw));
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

fn decode_html_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;

    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp + 1..];
        if let Some(semi) = after.find(';').filter(|&pos| pos <= 10) {
            let entity = &after[..semi];
            if let Some(decoded) = decode_entity(entity) {
                out.push_str(&decoded);
                rest = &after[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn decode_entity(entity: &str) -> Option<String> {
    match entity {
        "amp" => Some("&".into()),
        "lt" => Some("<".into()),
        "gt" => Some(">".into()),
        "quot" => Some("\"".into()),
        "apos" => Some("'".into()),
        "nbsp" => Some(" ".into()),
        _ if entity.starts_with("#x") || entity.starts_with("#X") => {
            let code = u32::from_str_radix(&entity[2..], 16).ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ if entity.starts_with('#') => {
            let code = entity[1..].parse::<u32>().ok()?;
            char::from_u32(code).map(|c| c.to_string())
        }
        _ => None,
    }
}

fn normalize_whitespace(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_string();
    }
    let truncated: String = s.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", truncated.trim_end())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_og_tags_both_attribute_orders_and_entities() {
        let html = r#"
            <html><head>
            <META content='Rust &amp; Friends &mdash; &#39;Live&#39; &#x27;2026&#x27;' property='og:title'>
            <meta property="og:description" content="A &lt;fast&gt; &quot;systems&quot; language &#65;">
            <meta content="/assets/card.png" PROPERTY="og:image">
            <title>Fallback Title</title>
            </head></html>
        "#;
        let parsed = parse_link_preview_html("https://www.rust-lang.org/news", html).unwrap();
        assert_eq!(parsed.domain, "rust-lang.org");
        assert_eq!(parsed.title, "Rust & Friends &mdash; 'Live' '2026'");
        assert_eq!(
            parsed.description.as_deref(),
            Some("A <fast> \"systems\" language A")
        );
        let meta = extract_meta_tags(html);
        assert_eq!(
            resolve_url("https://www.rust-lang.org/news", meta.image.as_deref().unwrap()),
            Some("https://www.rust-lang.org/assets/card.png".into())
        );
    }

    #[test]
    fn falls_back_to_title_tag() {
        let html = "<html><head><TITLE>  Página\n  de Teste &amp; Demo </TITLE></head></html>";
        let parsed = parse_link_preview_html("https://example.com:8443/p", html).unwrap();
        assert_eq!(parsed.domain, "example.com");
        assert_eq!(parsed.title, "Página de Teste & Demo");
        assert_eq!(parsed.description, None);
    }

    #[test]
    fn extracts_domain_and_blocks_private_urls() {
        assert_eq!(extract_domain("https://www.youtube.com/watch?v=123"), "youtube.com");
        assert_eq!(extract_domain("http://sub.example.org:8080/a/b"), "sub.example.org");
        assert!(is_allowed_url("https://example.com/hello"));
        assert!(!is_allowed_url("ftp://example.com/file"));
        assert!(!is_allowed_url("http://localhost:3000/api"));
        assert!(!is_allowed_url("http://127.0.0.1/secret"));
        assert!(!is_allowed_url("http://192.168.1.10/router"));
        assert!(!is_allowed_url("http://10.0.0.1/internal"));
        assert!(!is_allowed_url("http://169.254.169.254/latest/meta-data"));
        assert!(!is_allowed_url("http://[::1]/loopback"));
        assert!(!is_allowed_url("http://[::ffff:127.0.0.1]/mapped"));
    }

    #[test]
    fn cache_dir_size_bytes_sums_nested_files_and_handles_missing_dir() {
        let unique = format!(
            "wa_link_preview_test_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        assert_eq!(cache_dir_size_bytes(&root), 0);

        let nested = root.join("sub");
        fs::create_dir_all(&nested).unwrap();
        fs::write(root.join("a.bin"), vec![0u8; 128]).unwrap();
        fs::write(nested.join("b.bin"), vec![1u8; 300]).unwrap();
        assert_eq!(cache_dir_size_bytes(&root), 428);

        let _ = fs::remove_dir_all(&root);
    }
}
