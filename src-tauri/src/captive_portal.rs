use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use desk_core::CaptivePortalConfig;
use reqwest::header::{CONTENT_TYPE, COOKIE, HeaderMap, LOCATION, ORIGIN, REFERER, SET_COOKIE};
use reqwest::{Client, Url, redirect};
use serde::Serialize;
use tauri::{AppHandle, Emitter};
use tracing::{info, warn};

use crate::state::{AppState, now_ms};

const PROBE_URLS: &[(&str, ProbeKind)] = &[
    (
        "http://connectivitycheck.gstatic.com/generate_204",
        ProbeKind::Expect204Empty,
    ),
    (
        "http://www.msftconnecttest.com/connecttest.txt",
        ProbeKind::ExpectMicrosoftConnectTest,
    ),
];

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const MAX_REDIRECT_HOPS: usize = 5;
const MAX_POST_REDIRECT_HOPS: usize = 2;
const MAX_CONSECUTIVE_AUTH_FAILURES: u32 = 2;
const NOTIFY_DEBOUNCE: Duration = Duration::from_secs(12);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(240);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProbeKind {
    Expect204Empty,
    ExpectMicrosoftConnectTest,
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptivePortalStatus {
    pub state: String,
    pub message: String,
    pub last_check_ms: Option<u64>,
    pub last_auth_ms: Option<u64>,
    pub last_portal_url: Option<String>,
    pub auth_count: u32,
    pub consecutive_auth_failures: u32,
    pub paused_for_lockout: bool,
    pub keepalive_active: bool,
}

impl CaptivePortalStatus {
    pub fn initial(enabled: bool) -> Self {
        if enabled {
            Self {
                state: "idle".to_string(),
                message: "Kurumsal ağ otomatik giriş etkin — kontrol bekleniyor.".to_string(),
                last_check_ms: None,
                last_auth_ms: None,
                last_portal_url: None,
                auth_count: 0,
                consecutive_auth_failures: 0,
                paused_for_lockout: false,
                keepalive_active: false,
            }
        } else {
            Self {
                state: "disabled".to_string(),
                message: "Otomatik oturum açma kapalı.".to_string(),
                last_check_ms: None,
                last_auth_ms: None,
                last_portal_url: None,
                auth_count: 0,
                consecutive_auth_failures: 0,
                paused_for_lockout: false,
                keepalive_active: false,
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CaptivePortalView {
    pub enabled: bool,
    pub username: String,
    pub has_password: bool,
    pub portal_url: String,
    pub check_interval_secs: u64,
    pub status: CaptivePortalStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedPortalForm {
    pub action_url: String,
    pub hidden_fields: Vec<(String, String)>,
    pub username_field: String,
    pub password_field: String,
}

#[derive(Debug, Clone)]
pub enum CheckOutcome {
    Online,
    Authenticated {
        portal_url: String,
        keepalive_url: Option<String>,
    },
    PortalDetectedNoCreds {
        portal_url: String,
    },
    CaptchaBlocked {
        portal_url: String,
    },
    AuthFailed {
        portal_url: String,
        reason: String,
    },
    NetworkError {
        reason: String,
    },
}

pub fn build_view(state: &AppState) -> CaptivePortalView {
    let cfg = state
        .vault
        .read()
        .map(|v| v.data.captive_portal.clone())
        .unwrap_or_default();
    let status = state
        .captive_status
        .read()
        .map(|s| s.clone())
        .unwrap_or_else(|_| CaptivePortalStatus::initial(cfg.enabled));
    CaptivePortalView {
        enabled: cfg.enabled,
        username: cfg.username,
        has_password: cfg
            .password
            .as_deref()
            .map(|p| !p.is_empty())
            .unwrap_or(false),
        portal_url: cfg.portal_url.unwrap_or_default(),
        check_interval_secs: cfg.check_interval_secs.clamp(20, 600),
        status,
    }
}

pub fn is_private_portal_host(url: &Url) -> bool {
    let Some(host) = url.host_str() else {
        return false;
    };
    let clean = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => {
                v4.is_private() || v4.is_link_local() || v4.is_loopback()
            }
            IpAddr::V6(v6) => {
                v6.is_loopback() || ((v6.segments()[0] & 0xfe00) == 0xfc00) || ((v6.segments()[0] & 0xffc0) == 0xfe80)
            }
        };
    }
    // Single-label internal hostnames (e.g. "firewall", "portal") without dots.
    !clean.contains('.') || clean.eq_ignore_ascii_case("localhost") || clean.to_ascii_lowercase().ends_with(".local")
}

fn build_probe_client() -> Result<Client, String> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(8))
        .user_agent(BROWSER_UA)
        .build()
        .map_err(|e| format!("HTTP istemcisi oluşturulamadı: {e}"))
}

fn build_portal_client(allow_invalid_tls: bool) -> Result<Client, String> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .no_proxy()
        .timeout(Duration::from_secs(10))
        .user_agent(BROWSER_UA)
        .danger_accept_invalid_certs(allow_invalid_tls)
        .build()
        .map_err(|e| format!("Portal HTTP istemcisi oluşturulamadı: {e}"))
}

fn get_client_for_url<'a>(
    url: &Url,
    strict_client: &'a Client,
    private_client: &'a Client,
) -> &'a Client {
    if url.scheme() == "https" && is_private_portal_host(url) {
        private_client
    } else {
        strict_client
    }
}

pub fn encode_form_urlencoded(pairs: &[(String, String)]) -> String {
    let mut out = String::new();
    for (idx, (k, v)) in pairs.iter().enumerate() {
        if idx > 0 {
            out.push('&');
        }
        push_encoded(&mut out, k);
        out.push('=');
        push_encoded(&mut out, v);
    }
    out
}

fn push_encoded(out: &mut String, s: &str) {
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push('+'),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                out.push('%');
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0x0f) as usize] as char);
            }
        }
    }
}

fn merge_cookies(jar: &mut Vec<(String, String)>, headers: &HeaderMap) {
    for val in headers.get_all(SET_COOKIE).iter() {
        let Ok(s) = val.to_str() else { continue };
        let Some(first) = s.split(';').next() else { continue };
        let Some((name, value)) = first.split_once('=') else { continue };
        let name = name.trim();
        let value = value.trim();
        if name.is_empty() {
            continue;
        }
        if let Some(existing) = jar.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case(name)) {
            existing.1 = value.to_string();
        } else {
            jar.push((name.to_string(), value.to_string()));
        }
    }
}

fn format_cookie_header(jar: &[(String, String)]) -> Option<String> {
    if jar.is_empty() {
        None
    } else {
        Some(
            jar.iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }
}

fn unescape_html_attr(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&#x27;", "'")
        .replace("&#X27;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
}

/// Parses HTML tag attributes case-insensitively (double-quoted, single-quoted, or unquoted).
fn parse_tag_attrs(tag_inner: &str) -> Vec<(String, String)> {
    let bytes = tag_inner.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    let mut attrs = Vec::new();

    // Skip tag name.
    while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'/' && bytes[i] != b'>' {
        i += 1;
    }

    while i < len {
        while i < len && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= len || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < len
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        let name = tag_inner[name_start..i].to_ascii_lowercase();
        if name.is_empty() {
            i += 1;
            continue;
        }
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let value = if i < len && bytes[i] == b'=' {
            i += 1;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < len && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let quote = bytes[i];
                i += 1;
                let val_start = i;
                while i < len && bytes[i] != quote {
                    i += 1;
                }
                let raw = &tag_inner[val_start..i];
                if i < len {
                    i += 1;
                }
                unescape_html_attr(raw)
            } else {
                let val_start = i;
                while i < len && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                    i += 1;
                }
                unescape_html_attr(&tag_inner[val_start..i])
            }
        } else {
            String::new()
        };
        attrs.push((name, value));
    }

    attrs
}

fn find_attr<'a>(attrs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|(_, v)| v.as_str())
}

fn resolve_url(base: &Url, target: &str) -> Option<String> {
    let trimmed = unescape_html_attr(target.trim());
    if trimmed.is_empty() {
        return Some(base.to_string());
    }
    base.join(&trimmed).ok().map(|u| u.to_string())
}

/// Extracts `<meta http-equiv="refresh">` or JS `window.location` redirects from HTML.
pub fn extract_html_redirect(base_url: &Url, html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();

    // 1. <meta http-equiv="refresh" content="0;url=http://...">
    let mut search_from = 0;
    while let Some(pos) = lower[search_from..].find("<meta") {
        let abs = search_from + pos;
        let Some(end_rel) = lower[abs..].find('>') else {
            break;
        };
        let tag = &html[abs + 1..abs + end_rel];
        let attrs = parse_tag_attrs(tag);
        let is_refresh = find_attr(&attrs, "http-equiv")
            .map(|v| v.trim().eq_ignore_ascii_case("refresh"))
            .unwrap_or(false);
        if is_refresh && let Some(content) = find_attr(&attrs, "content") {
            let clower = content.to_ascii_lowercase();
            if let Some(uidx) = clower.find("url=") {
                let raw = content[uidx + 4..]
                    .trim()
                    .trim_matches('"')
                    .trim_matches('\'')
                    .trim();
                if let Some(resolved) = resolve_url(base_url, raw) {
                    return Some(resolved);
                }
            }
        }
        search_from = abs + end_rel + 1;
    }

    // 2. JavaScript redirects: window.location="...", top.location.href='...', location.replace("...")
    const JS_PATTERNS: &[&str] = &[
        "window.location.replace(",
        "location.replace(",
        "window.location.assign(",
        "window.location.href",
        "document.location.href",
        "top.location.href",
        "self.location.href",
        "window.location",
        "document.location",
        "top.location",
        "self.location",
    ];
    for pat in JS_PATTERNS {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(pat) {
            let abs = from + pos + pat.len();
            let rest = &html[abs..];
            let trimmed = rest.trim_start();
            let after_op = if pat.ends_with('(') {
                trimmed
            } else if let Some(s) = trimmed.strip_prefix('=') {
                s.trim_start()
            } else {
                from = abs;
                continue;
            };
            if let Some(q) = after_op.chars().next()
                && (q == '"' || q == '\'')
                && let Some(end_q) = after_op[1..].find(q)
            {
                let raw = &after_op[1..1 + end_q];
                if (raw.starts_with("http://")
                    || raw.starts_with("https://")
                    || raw.starts_with('/'))
                    && let Some(resolved) = resolve_url(base_url, raw)
                {
                    return Some(resolved);
                }
            }
            from = abs;
        }
    }

    None
}

/// Extracts FortiGate `/keepalive?<magic>` URL from post-login HTML if present.
pub fn extract_keepalive_url(base_url: &Url, html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut from = 0;
    while let Some(pos) = lower[from..].find("keepalive?") {
        let abs = from + pos;
        // Walk backward to the start of the URL / quote / attribute boundary.
        let prefix = &html[..abs];
        let start = prefix
            .rfind(|c: char| matches!(c, '"' | '\'' | '=' | '(' | ' ' | '\t' | '\r' | '\n'))
            .map(|idx| idx + 1)
            .unwrap_or(0);
        // Walk forward to the end of the URL token.
        let suffix = &html[abs..];
        let end_rel = suffix
            .find(|c: char| matches!(c, '"' | '\'' | ')' | '>' | ' ' | '\t' | '\r' | '\n' | ';'))
            .unwrap_or(suffix.len());
        let candidate = &html[start..abs + end_rel];
        if candidate.to_ascii_lowercase().contains("/keepalive?")
            || candidate.to_ascii_lowercase().starts_with("keepalive?")
        {
            if let Some(resolved) = resolve_url(base_url, candidate) {
                return Some(resolved);
            }
        }
        from = abs + 10;
    }
    None
}

/// Returns true if the portal HTML contains a CAPTCHA challenge (never attempt to bypass!).
pub fn contains_captcha(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    lower.contains("g-recaptcha")
        || lower.contains("h-captcha")
        || lower.contains("cf-turnstile")
        || lower.contains("recaptcha/api.js")
        || lower.contains("hcaptcha.com/1/api.js")
}

pub fn looks_like_auth_failure(html: &str) -> bool {
    let lower = html.to_ascii_lowercase();
    const MARKERS: &[&str] = &[
        "authentication failed",
        "invalid username",
        "invalid password",
        "login failed",
        "wrong password",
        "access denied",
        "hatalı",
        "hatali",
        "yanlış",
        "yanlis",
        "geçersiz",
        "gecersiz",
        "kimlik doğrulama başarısız",
        "giriş başarısız",
        "kullanıcı adı veya şifre",
    ];
    MARKERS.iter().any(|m| lower.contains(m))
}

fn find_forms(html: &str) -> Vec<(String, String)> {
    let lower = html.to_ascii_lowercase();
    let mut forms = Vec::new();
    let mut search = 0;

    while let Some(start_rel) = lower[search..].find("<form") {
        let start = search + start_rel;
        let after_kw = start + 5;
        if let Some(ch) = lower[after_kw..].chars().next()
            && !ch.is_ascii_whitespace()
            && ch != '>'
            && ch != '/'
        {
            search = after_kw;
            continue;
        }
        let Some(open_end_rel) = lower[start..].find('>') else {
            break;
        };
        let open_tag = html[start + 1..start + open_end_rel].to_string();
        let body_start = start + open_end_rel + 1;
        let body_end = lower[body_start..]
            .find("</form")
            .map(|r| body_start + r)
            .unwrap_or(html.len());
        let body = html[body_start..body_end].to_string();
        forms.push((open_tag, body));
        search = body_end;
    }

    forms
}

/// Parses a FortiGate or generic HTTP captive-portal login form from HTML.
pub fn parse_portal_form(page_url: &Url, html: &str) -> Option<ParsedPortalForm> {
    let forms = find_forms(html);
    if forms.is_empty() {
        return None;
    }

    // Prefer the form containing a password input; otherwise fall back to the first form.
    let (open_tag, body) = forms
        .iter()
        .find(|(_, b)| {
            let bl = b.to_ascii_lowercase();
            bl.contains("type=\"password\"") || bl.contains("type='password'") || bl.contains("type=password")
        })
        .unwrap_or(&forms[0]);

    let form_attrs = parse_tag_attrs(open_tag);
    let raw_action = find_attr(&form_attrs, "action").unwrap_or("");
    let action_url = resolve_url(page_url, raw_action)?;

    let mut hidden_fields: Vec<(String, String)> = Vec::new();
    let mut username_field: Option<String> = None;
    let mut username_priority: u8 = 0;
    let mut password_field: Option<String> = None;

    let body_lower = body.to_ascii_lowercase();
    let mut search = 0;
    while let Some(pos_rel) = body_lower[search..].find("<input") {
        let abs = search + pos_rel;
        let after_kw = abs + 6;
        if let Some(ch) = body_lower[after_kw..].chars().next()
            && !ch.is_ascii_whitespace()
            && ch != '>'
            && ch != '/'
        {
            search = after_kw;
            continue;
        }
        let Some(end_rel) = body_lower[abs..].find('>') else {
            break;
        };
        let tag_inner = &body[abs + 1..abs + end_rel];
        let attrs = parse_tag_attrs(tag_inner);
        let input_type = find_attr(&attrs, "type")
            .unwrap_or("text")
            .trim()
            .to_ascii_lowercase();
        let name = find_attr(&attrs, "name").unwrap_or("").trim().to_string();
        let value = find_attr(&attrs, "value").unwrap_or("").to_string();

        if !name.is_empty() {
            let nlow = name.to_ascii_lowercase();
            match input_type.as_str() {
                "hidden" => {
                    if let Some(ex) = hidden_fields.iter_mut().find(|(k, _)| k == &name) {
                        ex.1 = value;
                    } else {
                        hidden_fields.push((name, value));
                    }
                }
                "password" => {
                    if password_field.is_none() {
                        password_field = Some(name);
                    }
                }
                "submit" | "button" | "checkbox" | "radio" | "reset" | "image" | "file" => {}
                _ => {
                    if nlow.contains("pass") || nlow.contains("sifre") || nlow.contains("pwd") {
                        if password_field.is_none() {
                            password_field = Some(name);
                        }
                    } else {
                        let priority = if nlow.contains("user")
                            || nlow.contains("tc")
                            || nlow.contains("kimlik")
                            || nlow.contains("login")
                            || nlow.contains("uid")
                            || nlow.contains("uname")
                            || nlow.contains("email")
                        {
                            2
                        } else if matches!(input_type.as_str(), "text" | "email" | "tel" | "") {
                            1
                        } else {
                            0
                        };
                        if priority > username_priority {
                            username_priority = priority;
                            username_field = Some(name);
                        }
                    }
                }
            }
        }
        search = abs + end_rel + 1;
    }

    // FortiGate fallback: extract `magic` from `/fgtauth?<token>` query if absent in hidden inputs.
    if page_url.path().to_ascii_lowercase().contains("fgtauth")
        && let Some(q) = page_url.query()
    {
        let token = q.split('&').next().unwrap_or("").trim();
        if !token.is_empty()
            && !token.contains('=')
            && !hidden_fields.iter().any(|(k, _)| k.eq_ignore_ascii_case("magic"))
        {
            hidden_fields.push(("magic".to_string(), token.to_string()));
        }
    }

    let is_fortigate = page_url.path().to_ascii_lowercase().contains("fgtauth")
        || body_lower.contains("fgtauth")
        || hidden_fields
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("magic") || k.eq_ignore_ascii_case("4tredir"));

    if password_field.is_none() && !is_fortigate {
        return None;
    }

    let username_field = username_field.unwrap_or_else(|| "username".to_string());
    let password_field = password_field.unwrap_or_else(|| "password".to_string());

    Some(ParsedPortalForm {
        action_url,
        hidden_fields,
        username_field,
        password_field,
    })
}

enum ProbeResult {
    Online,
    Intercepted {
        start_url: Url,
        location: Option<String>,
        body: String,
        headers: HeaderMap,
    },
    Failed(String),
}

async fn run_connectivity_probe(client: &Client) -> ProbeResult {
    let mut last_err = String::new();
    for &(probe_url_str, kind) in PROBE_URLS {
        let Ok(probe_url) = Url::parse(probe_url_str) else {
            continue;
        };
        let resp = match client.get(probe_url.clone()).send().await {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let status = resp.status();
        let headers = resp.headers().clone();

        if status.is_redirection() {
            let loc = headers
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            return ProbeResult::Intercepted {
                start_url: probe_url,
                location: loc,
                body: String::new(),
                headers,
            };
        }

        let body = resp.text().await.unwrap_or_default();
        match kind {
            ProbeKind::Expect204Empty if status.as_u16() == 204 && body.trim().is_empty() => {
                return ProbeResult::Online;
            }
            ProbeKind::ExpectMicrosoftConnectTest
                if status.as_u16() == 200 && body.trim() == "Microsoft Connect Test" =>
            {
                return ProbeResult::Online;
            }
            _ => {
                let lower = body.to_ascii_lowercase();
                if lower.contains("<form")
                    || lower.contains("fgtauth")
                    || lower.contains("http-equiv")
                    || lower.contains("location")
                {
                    return ProbeResult::Intercepted {
                        start_url: probe_url,
                        location: None,
                        body,
                        headers,
                    };
                }
                last_err = format!("Beklenmeyen probe yanıtı: HTTP {status}");
            }
        }
    }
    ProbeResult::Failed(if last_err.is_empty() {
        "İnternet kontrol uç noktalarına ulaşılamadı.".to_string()
    } else {
        last_err
    })
}

async fn confirm_online_after_login(client: &Client) -> bool {
    matches!(run_connectivity_probe(client).await, ProbeResult::Online)
}

async fn follow_to_portal_form(
    strict_client: &Client,
    private_client: &Client,
    initial_url: Url,
    initial_location: Option<String>,
    initial_body: String,
    jar: &mut Vec<(String, String)>,
) -> Result<(Url, String, ParsedPortalForm), String> {
    let mut current_url = initial_url;
    let mut next_target = initial_location;
    let mut body = initial_body;

    for _hop in 0..=MAX_REDIRECT_HOPS {
        if let Some(target) = next_target.take() {
            let Some(resolved) = resolve_url(&current_url, &target) else {
                return Err("Portal yönlendirme adresi çözümlenemedi.".to_string());
            };
            let parsed = Url::parse(&resolved)
                .map_err(|e| format!("Geçersiz portal URL ({resolved}): {e}"))?;
            let client = get_client_for_url(&parsed, strict_client, private_client);
            let mut req = client.get(parsed.clone());
            if let Some(cookie) = format_cookie_header(jar) {
                req = req.header(COOKIE, cookie);
            }
            let resp = req
                .send()
                .await
                .map_err(|e| format!("Portal sayfasına ulaşılamadı ({parsed}): {e}"))?;
            merge_cookies(jar, resp.headers());
            current_url = parsed;
            if resp.status().is_redirection() {
                next_target = resp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string());
                body.clear();
                continue;
            }
            body = resp.text().await.unwrap_or_default();
        }

        if let Some(form) = parse_portal_form(&current_url, &body) {
            return Ok((current_url, body, form));
        }

        if let Some(html_redir) = extract_html_redirect(&current_url, &body) {
            next_target = Some(html_redir);
            continue;
        }

        break;
    }

    Err(format!(
        "Portal giriş formu bulunamadı ({current_url})."
    ))
}

/// Checks connectivity; if intercepted by a captive portal (e.g. FortiGate `/fgtauth`), submits credentials and verifies internet access.
pub async fn check_and_authenticate(cfg: &CaptivePortalConfig) -> CheckOutcome {
    let strict_client = match build_probe_client() {
        Ok(c) => c,
        Err(e) => return CheckOutcome::NetworkError { reason: e },
    };
    let private_client = match build_portal_client(true) {
        Ok(c) => c,
        Err(e) => return CheckOutcome::NetworkError { reason: e },
    };

    let mut jar: Vec<(String, String)> = Vec::new();
    let form_result = match run_connectivity_probe(&strict_client).await {
        ProbeResult::Online => return CheckOutcome::Online,
        ProbeResult::Intercepted {
            start_url,
            location,
            body,
            headers,
        } => {
            merge_cookies(&mut jar, &headers);
            follow_to_portal_form(
                &strict_client,
                &private_client,
                start_url,
                location,
                body,
                &mut jar,
            )
            .await
        }
        ProbeResult::Failed(probe_err) => {
            if let Some(custom) = cfg.portal_url.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                match Url::parse(custom) {
                    Ok(u) => {
                        follow_to_portal_form(
                            &strict_client,
                            &private_client,
                            u.clone(),
                            Some(u.to_string()),
                            String::new(),
                            &mut jar,
                        )
                        .await
                    }
                    Err(e) => Err(format!("Geçersiz özel portal adresi: {e}")),
                }
            } else {
                Err(probe_err)
            }
        }
    };

    let (login_page_url, login_html, form) = match form_result {
        Ok(res) => res,
        Err(reason) => return CheckOutcome::NetworkError { reason },
    };

    let portal_url_str = login_page_url.to_string();

    if contains_captcha(&login_html) {
        return CheckOutcome::CaptchaBlocked {
            portal_url: portal_url_str,
        };
    }

    let username = cfg.username.trim();
    let password = cfg.password.as_deref().unwrap_or("");
    if username.is_empty() || password.is_empty() {
        return CheckOutcome::PortalDetectedNoCreds {
            portal_url: portal_url_str,
        };
    }

    let mut pairs = form.hidden_fields.clone();
    pairs.push((form.username_field.clone(), username.to_string()));
    pairs.push((form.password_field.clone(), password.to_string()));
    let encoded = encode_form_urlencoded(&pairs);

    let action_url = match Url::parse(&form.action_url) {
        Ok(u) => u,
        Err(e) => {
            return CheckOutcome::NetworkError {
                reason: format!("Form action adresi geçersiz ({}): {e}", form.action_url),
            };
        }
    };

    let post_client = get_client_for_url(&action_url, &strict_client, &private_client);
    let mut req = post_client
        .post(action_url.clone())
        .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
        .header(REFERER, login_page_url.to_string())
        .body(encoded);
    let origin = login_page_url.origin().unicode_serialization();
    if origin != "null" {
        req = req.header(ORIGIN, origin);
    }
    if let Some(cookie) = format_cookie_header(&jar) {
        req = req.header(COOKIE, cookie);
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(e) => {
            return CheckOutcome::NetworkError {
                reason: format!("Portal giriş isteği gönderilemedi: {e}"),
            };
        }
    };
    merge_cookies(&mut jar, resp.headers());

    let mut cur_url = action_url;
    let mut next_loc = if resp.status().is_redirection() {
        resp.headers()
            .get(LOCATION)
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string())
    } else {
        None
    };
    let mut post_body = if next_loc.is_none() {
        resp.text().await.unwrap_or_default()
    } else {
        String::new()
    };

    let mut keepalive_url = next_loc
        .as_deref()
        .filter(|l| l.to_ascii_lowercase().contains("/keepalive?"))
        .and_then(|l| resolve_url(&cur_url, l))
        .or_else(|| extract_keepalive_url(&cur_url, &post_body));

    for _ in 0..MAX_POST_REDIRECT_HOPS {
        let Some(target) = next_loc.take() else { break };
        if target.to_ascii_lowercase().contains("/keepalive?") {
            if let Some(res) = resolve_url(&cur_url, &target) {
                keepalive_url = Some(res);
            }
            break;
        }
        let Some(resolved) = resolve_url(&cur_url, &target) else { break };
        let Ok(parsed) = Url::parse(&resolved) else { break };
        let client = get_client_for_url(&parsed, &strict_client, &private_client);
        let mut greq = client.get(parsed.clone());
        if let Some(cookie) = format_cookie_header(&jar) {
            greq = greq.header(COOKIE, cookie);
        }
        if let Ok(gresp) = greq.send().await {
            merge_cookies(&mut jar, gresp.headers());
            cur_url = parsed;
            if gresp.status().is_redirection() {
                next_loc = gresp
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(|s| s.to_string());
            } else {
                post_body = gresp.text().await.unwrap_or_default();
                if keepalive_url.is_none() {
                    keepalive_url = extract_keepalive_url(&cur_url, &post_body);
                }
            }
        } else {
            break;
        }
    }

    // Give FortiGate session table a moment to propagate before re-probing.
    tokio::time::sleep(Duration::from_millis(450)).await;

    if confirm_online_after_login(&strict_client).await {
        return CheckOutcome::Authenticated {
            portal_url: portal_url_str,
            keepalive_url,
        };
    }

    let reason = if looks_like_auth_failure(&post_body) {
        "Portal kullanıcı adı veya şifreyi reddetti.".to_string()
    } else if parse_portal_form(&cur_url, &post_body).is_some() {
        "Giriş sonrası tekrar kimlik doğrulama sayfası döndü (bilgileri kontrol edin).".to_string()
    } else {
        "Giriş gönderildi ancak internet erişimi açılamadı (bilgileri kontrol edin).".to_string()
    };

    CheckOutcome::AuthFailed {
        portal_url: portal_url_str,
        reason,
    }
}

async fn ping_keepalive(url_str: &str) {
    let Ok(url) = Url::parse(url_str) else { return };
    let allow_invalid = url.scheme() == "https" && is_private_portal_host(&url);
    let Ok(client) = build_portal_client(allow_invalid) else { return };
    let _ = client.get(url).send().await;
}

fn apply_outcome(
    state: &Arc<AppState>,
    app: &AppHandle,
    outcome: CheckOutcome,
    manual: bool,
) -> Option<String> {
    let mut new_keepalive: Option<String> = None;
    let mut wake_network = false;
    let now = now_ms();

    let snapshot = {
        let Ok(mut st) = state.captive_status.write() else {
            return None;
        };
        st.last_check_ms = Some(now);
        match outcome {
            CheckOutcome::Online => {
                st.state = "online".to_string();
                st.message = if manual {
                    "İnternet bağlantısı açık — captive portal oturum istemiyor.".to_string()
                } else {
                    "İnternet açık (Oturum aktif)".to_string()
                };
                st.consecutive_auth_failures = 0;
                st.paused_for_lockout = false;
            }
            CheckOutcome::Authenticated {
                portal_url,
                keepalive_url,
            } => {
                st.state = "authenticated".to_string();
                st.last_portal_url = Some(portal_url.clone());
                st.last_auth_ms = Some(now);
                st.auth_count = st.auth_count.saturating_add(1);
                st.consecutive_auth_failures = 0;
                st.paused_for_lockout = false;
                st.keepalive_active = keepalive_url.is_some();
                st.message = format!(
                    "Otomatik oturum açıldı! İnternet erişimi yeniden sağlandı ({portal_url})."
                );
                new_keepalive = keepalive_url;
                wake_network = true;
            }
            CheckOutcome::PortalDetectedNoCreds { portal_url } => {
                st.state = "portal_detected".to_string();
                st.last_portal_url = Some(portal_url.clone());
                st.message = format!(
                    "Captive portal algılandı ({portal_url}) ancak kullanıcı adı/şifre girilmemiş."
                );
            }
            CheckOutcome::CaptchaBlocked { portal_url } => {
                st.state = "captcha_blocked".to_string();
                st.last_portal_url = Some(portal_url);
                st.paused_for_lockout = true;
                st.message =
                    "Portalda CAPTCHA (robot doğrulaması) tespit edildi — lütfen tarayıcıdan elle giriş yapın."
                        .to_string();
            }
            CheckOutcome::AuthFailed { portal_url, reason } => {
                st.last_portal_url = Some(portal_url);
                st.consecutive_auth_failures = st.consecutive_auth_failures.saturating_add(1);
                if st.consecutive_auth_failures >= MAX_CONSECUTIVE_AUTH_FAILURES {
                    st.state = "paused_lockout".to_string();
                    st.paused_for_lockout = true;
                    st.message = format!(
                        "{reason} Hesap kilitlenmesini önlemek için otomatik giriş duraklatıldı. Bilgileri kontrol edip tekrar kaydedin."
                    );
                } else {
                    st.state = "auth_failed".to_string();
                    st.message = reason;
                }
            }
            CheckOutcome::NetworkError { reason } => {
                st.state = "error".to_string();
                st.message = format!("Kontrol hatası: {reason}");
            }
        }
        st.clone()
    };

    let _ = app.emit("captive-portal-status", &snapshot);

    if wake_network {
        info!("Captive portal authenticated; waking heartbeat and directory publish");
        state.heartbeat_notify.notify_one();
        let st_pub = Arc::clone(state);
        let app_pub = app.clone();
        tokio::spawn(async move {
            let _ = st_pub.publish_directory_now(Some(&app_pub)).await;
        });
    }

    new_keepalive
}

pub fn reset_lockout_and_emit(state: &Arc<AppState>, app: &AppHandle, enabled: bool) {
    let snapshot = {
        let Ok(mut st) = state.captive_status.write() else {
            return;
        };
        st.consecutive_auth_failures = 0;
        st.paused_for_lockout = false;
        if enabled {
            if st.state == "disabled" || st.state == "paused_lockout" || st.state == "auth_failed" {
                st.state = "idle".to_string();
                st.message = "Ayarlar kaydedildi — kontrol ediliyor...".to_string();
            }
        } else {
            st.state = "disabled".to_string();
            st.keepalive_active = false;
            st.message = "Otomatik oturum açma kapalı.".to_string();
        }
        st.clone()
    };
    let _ = app.emit("captive-portal-status", &snapshot);
}

pub async fn run_captive_portal_check_now(
    state: &Arc<AppState>,
    app: &AppHandle,
) -> CaptivePortalView {
    let cfg = state
        .vault
        .read()
        .map(|v| v.data.captive_portal.clone())
        .unwrap_or_default();
    if let Ok(mut st) = state.captive_status.write() {
        st.consecutive_auth_failures = 0;
        st.paused_for_lockout = false;
    }
    let outcome = check_and_authenticate(&cfg).await;
    let _ = apply_outcome(state, app, outcome, true);
    build_view(state)
}

pub async fn run_captive_portal_loop(state: Arc<AppState>, app: AppHandle) {
    tokio::time::sleep(Duration::from_secs(2)).await;
    let mut keepalive_url: Option<String> = None;
    let mut last_keepalive_at: Option<Instant> = None;
    let mut last_auto_check_at: Option<Instant> = None;

    loop {
        let cfg = state
            .vault
            .read()
            .map(|v| v.data.captive_portal.clone())
            .unwrap_or_default();

        if !cfg.enabled {
            keepalive_url = None;
            last_keepalive_at = None;
            let should_emit = {
                if let Ok(mut st) = state.captive_status.write() {
                    if st.state != "disabled" {
                        st.state = "disabled".to_string();
                        st.keepalive_active = false;
                        st.message = "Otomatik oturum açma kapalı.".to_string();
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if should_emit && let Ok(st) = state.captive_status.read() {
                let _ = app.emit("captive-portal-status", st.clone());
            }
            state.captive_notify.notified().await;
            continue;
        }

        let paused = state
            .captive_status
            .read()
            .map(|s| s.paused_for_lockout)
            .unwrap_or(false);

        if !paused {
            if let Some(ref ka) = keepalive_url
                && last_keepalive_at
                    .map(|t| t.elapsed() >= KEEPALIVE_INTERVAL)
                    .unwrap_or(true)
            {
                ping_keepalive(ka).await;
                last_keepalive_at = Some(Instant::now());
            }

            let outcome = check_and_authenticate(&cfg).await;
            if let Some(ka) = apply_outcome(&state, &app, outcome, false) {
                keepalive_url = Some(ka);
                last_keepalive_at = Some(Instant::now());
            } else if matches!(
                state.captive_status.read().ok().map(|s| s.state.clone()).as_deref(),
                Some("auth_failed" | "paused_lockout" | "portal_detected")
            ) {
                keepalive_url = None;
            }
            last_auto_check_at = Some(Instant::now());
        } else {
            warn!("Captive portal auto-login is paused for lockout protection");
        }

        let interval = Duration::from_secs(cfg.check_interval_secs.clamp(20, 600));
        tokio::select! {
            _ = tokio::time::sleep(interval) => {}
            _ = state.captive_notify.notified() => {
                // Debounce rapid heartbeat-failure wakes so we don't hammer the portal.
                if let Some(last) = last_auto_check_at {
                    let elapsed = last.elapsed();
                    if elapsed < NOTIFY_DEBOUNCE {
                        tokio::time::sleep(NOTIFY_DEBOUNCE - elapsed).await;
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fortigate_fgtauth_form_and_magic() {
        let html = r#"
<!DOCTYPE html>
<html>
<head><title>Dicle Üniversitesi Tıp Fakültesi Hastanesi</title></head>
<body>
  <form action="/" method="post">
    <input type="hidden" name="4Tredir" value="http://connectivitycheck.gstatic.com/generate_204">
    <input type="hidden" name="magic" value="6349de3cb8d6513f">
    <input type="text" name="username" placeholder="T.C. Kimlik No">
    <input type="password" name="password" placeholder="Probel Şifre">
    <button type="submit">Giriş Yap</button>
  </form>
</body>
</html>
"#;
        let url = Url::parse("http://10.10.18.254:1000/fgtauth?6349de3cb8d6513f").unwrap();
        let form = parse_portal_form(&url, html).expect("should parse FortiGate form");
        assert_eq!(form.action_url, "http://10.10.18.254:1000/");
        assert_eq!(form.username_field, "username");
        assert_eq!(form.password_field, "password");
        assert_eq!(
            form.hidden_fields,
            vec![
                (
                    "4Tredir".to_string(),
                    "http://connectivitycheck.gstatic.com/generate_204".to_string()
                ),
                ("magic".to_string(), "6349de3cb8d6513f".to_string()),
            ]
        );
    }

    #[test]
    fn extracts_js_and_meta_redirects_and_keepalive() {
        let base = Url::parse("http://connectivitycheck.gstatic.com/generate_204").unwrap();
        let js_html = r#"<html><script>window.location="http://10.10.18.254:1000/fgtauth?abcdef0123456789";</script></html>"#;
        assert_eq!(
            extract_html_redirect(&base, js_html).as_deref(),
            Some("http://10.10.18.254:1000/fgtauth?abcdef0123456789")
        );

        let meta_html = r#"<html><head><META HTTP-EQUIV="Refresh" CONTENT="0;URL=http://10.10.18.254:1000/fgtauth?9988776655443322"></head></html>"#;
        assert_eq!(
            extract_html_redirect(&base, meta_html).as_deref(),
            Some("http://10.10.18.254:1000/fgtauth?9988776655443322")
        );

        let portal_base = Url::parse("http://10.10.18.254:1000/").unwrap();
        let ka_html = r#"<html><script>window.location="http://10.10.18.254:1000/keepalive?6349de3cb8d6513f";</script></html>"#;
        assert_eq!(
            extract_keepalive_url(&portal_base, ka_html).as_deref(),
            Some("http://10.10.18.254:1000/keepalive?6349de3cb8d6513f")
        );
    }

    #[test]
    fn detects_captcha_and_encodes_form_urlencoded() {
        assert!(contains_captcha(
            r#"<div class="g-recaptcha" data-sitekey="abc"></div>"#
        ));
        assert!(contains_captcha(r#"<div class="cf-turnstile"></div>"#));
        assert!(!contains_captcha(r#"<form><input name="username"></form>"#));

        let encoded = encode_form_urlencoded(&[
            ("username".to_string(), "12345678901".to_string()),
            ("password".to_string(), "a b&c=şğ".to_string()),
        ]);
        assert_eq!(encoded, "username=12345678901&password=a+b%26c%3D%C5%9F%C4%9F");
    }

    #[test]
    fn classifies_private_portal_hosts() {
        assert!(is_private_portal_host(
            &Url::parse("https://10.10.18.254:1003/fgtauth?abc").unwrap()
        ));
        assert!(is_private_portal_host(
            &Url::parse("https://192.168.1.1/login").unwrap()
        ));
        assert!(!is_private_portal_host(
            &Url::parse("https://muratyalcin.com.tr/mylaidesk").unwrap()
        ));
    }
}
