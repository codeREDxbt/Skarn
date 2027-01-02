//! `web_search` tool: DuckDuckGo Lite HTML (default) and Brave Search API providers.

use reqwest::{Client, Url};

use crate::chat_types::ToolResult;

use super::fetch::{percent_decode, strip_html_to_text};
use super::guard::is_url_allowed;
use super::{
    make_client, ok_result, read_body_capped, BRAVE_SEARCH_URL, DDG_LITE_URL, MAX_RESULTS,
};

/// `web_search(query)` — a numbered result list (title + URL) the chat
/// renders as a web card.
///
/// Provider: Brave Search API when `brave_api_key` is supplied (a
/// non-empty key selects it), else DuckDuckGo Lite HTML. The key is used
/// for exactly one request header and is never copied into a result,
/// error, or log line.
pub async fn web_search(query: &str, brave_api_key: Option<&str>) -> ToolResult {
    let Some(client) = make_client() else {
        return ToolResult::error("", "web_search: could not build the HTTP client");
    };
    let brave = brave_api_key.map(str::trim).filter(|k| !k.is_empty());
    match brave {
        Some(key) => brave_search(query, key, &client).await,
        None => duckduckgo_search(query, &client).await,
    }
}

async fn duckduckgo_search(query: &str, client: &Client) -> ToolResult {
    let url = match Url::parse_with_params(DDG_LITE_URL, &[("q", query)]) {
        Ok(u) => u,
        Err(e) => {
            return ToolResult::error(
                "",
                format!("web_search: could not build the query URL: {e}"),
            )
        }
    };
    // The endpoint is a constant, but the guard runs anyway — belt and braces.
    if let Err(reason) = is_url_allowed(&url) {
        return ToolResult::error("", format!("web_search: {reason}"));
    }
    let resp = match client.get(url).send().await {
        Ok(r) => r,
        Err(e) => return ToolResult::error("", format!("web_search: request failed: {e}")),
    };
    let status = resp.status();
    if !status.is_success() {
        return ToolResult::error("", format!("web_search: DuckDuckGo returned HTTP {status}"));
    }
    let body = match read_body_capped(resp).await {
        Ok(b) => b,
        Err(e) => return ToolResult::error("", format!("web_search: {e}")),
    };
    let hits = parse_ddg_lite(&body);
    ok_result(format_hits(query, &hits))
}

async fn brave_search(query: &str, api_key: &str, client: &Client) -> ToolResult {
    let url = match Url::parse_with_params(BRAVE_SEARCH_URL, &[("q", query), ("count", "10")]) {
        Ok(u) => u,
        Err(e) => {
            return ToolResult::error(
                "",
                format!("web_search: could not build the query URL: {e}"),
            )
        }
    };
    if let Err(reason) = is_url_allowed(&url) {
        return ToolResult::error("", format!("web_search: {reason}"));
    }
    let resp = match client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .header("X-Subscription-Token", api_key)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => return ToolResult::error("", format!("web_search: request failed: {e}")),
    };
    let status = resp.status();
    if !status.is_success() {
        // Status only — never the key, never response headers.
        return ToolResult::error(
            "",
            format!("web_search: Brave Search API returned HTTP {status}"),
        );
    }
    let body = match read_body_capped(resp).await {
        Ok(b) => b,
        Err(e) => return ToolResult::error("", format!("web_search: {e}")),
    };
    match parse_brave(&body) {
        Ok(hits) => ok_result(format_hits(query, &hits)),
        Err(e) => ToolResult::error("", format!("web_search: {e}")),
    }
}

/// One search hit: the anchor text (title) and the unwrapped target URL.
#[derive(Debug)]
pub(super) struct SearchHit {
    pub(super) title: String,
    pub(super) url: String,
}

/// Parse DuckDuckGo Lite result HTML: anchors with class `result-link`.
/// DDG's own navigation links are skipped; `uddg=`-wrapped redirect
/// links are unwrapped and percent-decoded.
pub(super) fn parse_ddg_lite(html: &str) -> Vec<SearchHit> {
    let lower = html.to_ascii_lowercase();
    let mut hits: Vec<SearchHit> = Vec::new();
    let mut cursor = 0;
    while let Some(rel) = find_anchor(&lower[cursor..]) {
        let tag_start = cursor + rel;
        let Some(gt_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &html[tag_start..tag_start + gt_rel + 1];
        let content_start = tag_start + gt_rel + 1;
        let Some(close_rel) = lower[content_start..].find("</a") else {
            break;
        };
        let content = &html[content_start..content_start + close_rel];
        let close_tag_start = content_start + close_rel;
        let Some(close_gt) = lower[close_tag_start..].find('>') else {
            break;
        };
        cursor = close_tag_start + close_gt + 1;
        if !anchor_is_result_link(tag) {
            continue;
        }
        let Some(href) = extract_attr(tag, "href") else {
            continue;
        };
        let url = normalize_ddg_url(&href);
        if url_is_ddg_internal(&url) || url.is_empty() {
            continue;
        }
        let title = strip_html_to_text(content);
        if title.is_empty() {
            continue;
        }
        if hits.iter().any(|h| h.url == url) {
            continue;
        }
        hits.push(SearchHit { title, url });
    }
    hits
}

/// Parse the Brave Search API JSON body (`web.results[].{title,url}`).
pub(super) fn parse_brave(body: &str) -> Result<Vec<SearchHit>, String> {
    let v: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("Brave response was not valid JSON: {e}"))?;
    let Some(results) = v.pointer("/web/results").and_then(|r| r.as_array()) else {
        return Ok(Vec::new());
    };
    Ok(results
        .iter()
        .filter_map(|r| {
            let title = r.get("title").and_then(|t| t.as_str()).unwrap_or("").trim();
            let url = r.get("url").and_then(|u| u.as_str()).unwrap_or("").trim();
            (!title.is_empty() && !url.is_empty()).then(|| SearchHit {
                title: title.to_owned(),
                url: url.to_owned(),
            })
        })
        .collect())
}

/// Find `<a` as a real anchor (followed by whitespace, `/`, or `>`) —
/// not `<abbr` and friends.
fn find_anchor(hay: &str) -> Option<usize> {
    let mut from = 0;
    while let Some(pos) = hay[from..].find("<a") {
        let next = hay[from + pos + 2..].chars().next();
        match next {
            Some(c) if c.is_whitespace() || c == '/' || c == '>' => return Some(from + pos),
            _ => from += pos + 2,
        }
    }
    None
}

fn anchor_is_result_link(tag: &str) -> bool {
    extract_attr(tag, "class").is_some_and(|classes| {
        classes
            .split_whitespace()
            .any(|c| c.eq_ignore_ascii_case("result-link"))
    })
}

/// Extract an attribute value from a tag string, honoring single or
/// double quotes. `name` must be a whole attribute name (the match must
/// be preceded by whitespace), so `data-href` never satisfies `href`.
fn extract_attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{name}=");
    let mut from = 0;
    while let Some(pos) = lower[from..].find(&needle) {
        let abs = from + pos;
        if !lower[..abs].chars().last().is_some_and(char::is_whitespace) {
            from = abs + needle.len();
            continue;
        }
        let rest = &tag[abs + needle.len()..];
        let first = rest.chars().next()?;
        if first == '"' || first == '\'' {
            let end = rest[1..].find(first)? + 1;
            return Some(rest[1..end].to_owned());
        }
        let end = rest
            .find(|c: char| c.is_whitespace() || c == '>')
            .unwrap_or(rest.len());
        return Some(rest[..end].to_owned());
    }
    None
}

/// Unwrap DDG's `uddg=` redirect links, normalize protocol-relative and
/// root-relative hrefs to absolute URLs.
fn normalize_ddg_url(href: &str) -> String {
    let href = href.trim();
    if let Some(idx) = href.find("uddg=") {
        let val = &href[idx + 5..];
        let end = val.find('&').unwrap_or(val.len());
        return percent_decode(&val[..end]);
    }
    if let Some(rest) = href.strip_prefix("//") {
        return format!("https://{rest}");
    }
    if href.starts_with('/') {
        return format!("https://lite.duckduckgo.com{href}");
    }
    href.to_owned()
}

pub(super) fn url_is_ddg_internal(url: &str) -> bool {
    Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|h| {
            h.eq_ignore_ascii_case("duckduckgo.com")
                || h.to_ascii_lowercase().ends_with(".duckduckgo.com")
        })
}

pub(super) fn format_hits(query: &str, hits: &[SearchHit]) -> String {
    if hits.is_empty() {
        return format!("No results found for \"{query}\".");
    }
    let mut out = format!("Web search results for \"{query}\":\n");
    for (i, hit) in hits.iter().enumerate().take(MAX_RESULTS) {
        out.push_str(&format!("{}. {}\n   {}\n", i + 1, hit.title, hit.url));
    }
    out
}
