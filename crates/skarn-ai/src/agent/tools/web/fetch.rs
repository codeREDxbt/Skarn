//! `web_fetch` tool and hand-rolled HTML-to-text / entity / truncation helpers.

use reqwest::Url;

use crate::chat_types::ToolResult;

use super::guard::{next_hop, resolve_and_check};
use super::{
    ok_result, read_body_capped, CONNECT_TIMEOUT, FETCH_TIMEOUT, MAX_REDIRECTS, MAX_TEXT_BYTES,
};

fn make_pinned_client(url: &Url, addrs: &[std::net::SocketAddr]) -> Option<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(FETCH_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!("Skarn/", env!("CARGO_PKG_VERSION")));
    if let Some(host) = url.host_str() {
        let host = host.trim_matches(|c| c == '[' || c == ']');
        if host.parse::<std::net::IpAddr>().is_err() && !addrs.is_empty() {
            builder = builder.resolve_to_addrs(host, addrs);
        }
    }
    builder.build().ok()
}

/// `web_fetch(url)` — GET the URL (SSRF-guarded, redirects re-checked
/// per hop), strip HTML to readable text, cap at 256 KiB (truncation
/// notice appended), and record the source URL in the result.
pub async fn web_fetch(url: &str) -> ToolResult {
    let trimmed = url.trim();
    let mut current = match Url::parse(trimmed) {
        Ok(u) => u,
        Err(e) => {
            return ToolResult::error("", format!("web_fetch: not a valid URL ({e}): {trimmed}"))
        }
    };
    // Redirects are followed manually (policy: none) so that EVERY hop
    // goes back through resolve_and_check — a public page that bounces
    // to 169.254.169.254 is refused at the hop, never fetched.
    // The resolved addresses are pinned onto the per-hop client to close
    // DNS rebinding between check and connect.
    for _ in 0..=MAX_REDIRECTS {
        let addrs = match resolve_and_check(&current).await {
            Ok(addrs) => addrs,
            Err(reason) => return ToolResult::error("", format!("web_fetch: {reason}")),
        };
        let Some(client) = make_pinned_client(&current, &addrs) else {
            return ToolResult::error("", "web_fetch: could not build the HTTP client");
        };
        let resp = match client.get(current.clone()).send().await {
            Ok(r) => r,
            Err(e) => return ToolResult::error("", format!("web_fetch: request failed: {e}")),
        };
        let status = resp.status();
        if status.is_redirection() {
            let location = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned);
            let Some(location) = location else {
                return ToolResult::error(
                    "",
                    format!("web_fetch: HTTP {status} redirect without a Location header"),
                );
            };
            match next_hop(&current, &location) {
                Ok(next) => {
                    current = next;
                    continue;
                }
                Err(e) => {
                    return ToolResult::error("", format!("web_fetch: bad redirect target: {e}"))
                }
            }
        }
        if !status.is_success() {
            return ToolResult::error("", format!("web_fetch: HTTP {status} fetching {current}"));
        }
        let is_html = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|ct| ct.to_ascii_lowercase().contains("html"));
        let body = match read_body_capped(resp).await {
            Ok(b) => b,
            Err(e) => return ToolResult::error("", format!("web_fetch: {e}")),
        };
        let text = if is_html {
            strip_html_to_text(&body)
        } else {
            body
        };
        let content = truncate_with_notice(&text, MAX_TEXT_BYTES);
        return ok_result(format!("Source: {current}\n\n{content}"));
    }
    ToolResult::error(
        "",
        format!("web_fetch: too many redirects (more than {MAX_REDIRECTS})"),
    )
}

// ---------------------------------------------------------------------------
// HTML → text (hand-rolled; no heavyweight dependency)
// ---------------------------------------------------------------------------

/// Strip tags, drop `<script>`/`<style>`/comment bodies, decode the
/// common entities, and collapse the whitespace runs the markup leaves
/// behind. Block-level tags become line breaks.
pub(super) fn strip_html_to_text(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        if lt > 0 {
            out.push_str(&decode_entities(&rest[..lt]));
        }
        let after_lt = &rest[lt + 1..];
        let Some(gt) = after_lt.find('>') else {
            // A stray '<' that opens no tag: keep it as text.
            out.push('<');
            out.push_str(&decode_entities(after_lt));
            rest = "";
            break;
        };
        let tag_body = &after_lt[..gt];
        rest = &after_lt[gt + 1..];
        if tag_body.starts_with("!--") {
            rest = skip_past(rest, "-->");
            continue;
        }
        let name = tag_name(tag_body);
        let is_closing = tag_body.starts_with('/');
        if !is_closing && matches!(name.as_str(), "script" | "style") {
            rest = skip_until_closing(rest, &name);
            continue;
        }
        if is_block_tag(&name) {
            out.push('\n');
        }
    }
    out.push_str(&decode_entities(rest));
    collapse_whitespace(&out)
}

fn tag_name(tag_body: &str) -> String {
    let end = tag_body
        .find(|c: char| c.is_whitespace() || c == '/')
        .unwrap_or(tag_body.len());
    tag_body[..end].to_ascii_lowercase()
}

fn is_block_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "div"
            | "br"
            | "hr"
            | "li"
            | "ul"
            | "ol"
            | "dl"
            | "dt"
            | "dd"
            | "tr"
            | "table"
            | "td"
            | "th"
            | "thead"
            | "tbody"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "blockquote"
            | "pre"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "nav"
            | "aside"
            | "title"
            | "form"
            | "option"
    )
}

/// Skip to just past `</{tag}>` (case-insensitive); unterminated → empty.
fn skip_until_closing<'a>(rest: &'a str, tag: &str) -> &'a str {
    let close = format!("</{tag}");
    let hay = rest.to_ascii_lowercase();
    match hay.find(&close) {
        Some(pos) => match rest[pos..].find('>') {
            Some(gt) => &rest[pos + gt + 1..],
            None => "",
        },
        None => "",
    }
}

fn skip_past<'a>(rest: &'a str, marker: &str) -> &'a str {
    match rest.to_ascii_lowercase().find(marker) {
        Some(pos) => &rest[pos + marker.len()..],
        None => "",
    }
}

/// Decode the common named entities plus decimal/hex numeric references.
pub(super) fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after = &rest[amp..];
        // Entity names/references are at most 10 chars to the ';'.
        let semi = after
            .char_indices()
            .take(10)
            .find(|(_, c)| *c == ';')
            .map(|(i, _)| i);
        match semi {
            Some(i) if (2..=9).contains(&i) => {
                let ent = &after[1..i];
                if let Some(ch) = named_entity(ent) {
                    out.push(ch);
                } else if let Some(num) = ent.strip_prefix('#') {
                    let code = num
                        .strip_prefix('x')
                        .or_else(|| num.strip_prefix('X'))
                        .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                        .or_else(|| num.parse::<u32>().ok());
                    match code.and_then(char::from_u32) {
                        Some(ch) => out.push(ch),
                        None => out.push_str(&after[..=i]),
                    }
                } else {
                    // Unknown entity: keep it verbatim.
                    out.push_str(&after[..=i]);
                }
                rest = &after[i + 1..];
            }
            _ => {
                out.push('&');
                rest = &after[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn named_entity(ent: &str) -> Option<char> {
    match ent {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => None,
    }
}

pub(super) fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3])
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok());
                match hex {
                    Some(b) => {
                        out.push(b);
                        i += 3;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Cap `text` at `cap` bytes (never splitting a character) and append a
/// notice when truncation happened.
pub(super) fn truncate_with_notice(text: &str, cap: usize) -> String {
    if text.len() <= cap {
        return text.to_owned();
    }
    let mut cut = cap;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    let mut out = String::from(&text[..cut]);
    out.push_str(&format!(
        "\n\n[truncated at the {} KiB cap — the original page was {} bytes]",
        cap / 1024,
        text.len()
    ));
    out
}

fn collapse_whitespace(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_space = false;
    let mut pending_newlines = 0usize;
    for ch in s.chars() {
        match ch {
            '\n' => {
                pending_space = false;
                pending_newlines += 1;
            }
            ' ' | '\t' | '\r' => pending_space = true,
            other => {
                if pending_newlines > 0 {
                    out.push('\n');
                    if pending_newlines > 1 {
                        out.push('\n');
                    }
                    pending_newlines = 0;
                    pending_space = false;
                } else if pending_space && !out.is_empty() {
                    out.push(' ');
                    pending_space = false;
                }
                out.push(other);
            }
        }
    }
    out.trim().to_owned()
}
