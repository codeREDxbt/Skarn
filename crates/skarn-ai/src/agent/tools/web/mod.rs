//! Web tools (ARCHITECTURE.md §17.1, §17.2) — Phase 5e's file.
//!
//! Two tools:
//!
//! - [`web_search`] — DuckDuckGo Lite HTML by default (no API key; the
//!   Lite result table is parsed by a small hand-rolled scanner, no
//!   heavyweight scraper crate). The Brave Search API is available as an
//!   alternate provider: pass the key in as a parameter (never from a
//!   file owned by this crate) — the router/loop reads it from settings
//!   and hands it over, so the key stays out of this module's state.
//! - [`web_fetch`] — a GET via the crate's existing `reqwest` stack
//!   (no new dependency), HTML stripped to text by a hand-rolled
//!   tag-stripper, output capped at 256 KiB (truncated with a notice),
//!   and the source URL recorded in the result.
//!
//! The §17.2 SSRF guard is non-negotiable and lives here in two halves:
//! [`is_url_allowed`] (pure — scheme + host checks, exportable so 5b's
//! router reuses it) and [`resolve_and_check`] (DNS — the hostname is
//! resolved and **every** address must be public, not just the literal).
//! Redirects are followed manually with the client's redirect policy
//! disabled, so each hop goes back through the guard.
//!
//! §17.2's secret rule: the Brave key (or any secret) never appears in a
//! tool result, log line, or error message — errors carry status codes
//! and hosts only.
//!
//! Results carry an empty `id`: the 5b router stamps the originating
//! `ToolCall::id` before appending the result to the conversation.
#![allow(dead_code)] // entry points are wired by the 5b router at merge

mod fetch;
mod guard;
mod search;
#[cfg(test)]
mod tests;

pub use fetch::web_fetch;
pub use search::web_search;

use std::time::Duration;

use reqwest::{redirect, Client};

use crate::chat_types::ToolResult;

/// The §17.2 output cap for `web_fetch` (256 KiB of text, truncated
/// with a notice when exceeded).
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

/// How much raw body we are willing to buffer before stripping tags —
/// bounds memory; the stripped text is then capped at [`MAX_TEXT_BYTES`].
const MAX_RAW_BYTES: usize = 1024 * 1024;

/// Manual redirect limit — each hop re-enters the SSRF guard.
const MAX_REDIRECTS: usize = 5;

/// Maximum search results reported per query.
const MAX_RESULTS: usize = 10;

const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

const DDG_LITE_URL: &str = "https://lite.duckduckgo.com/lite/";
const BRAVE_SEARCH_URL: &str = "https://api.search.brave.com/res/v1/web/search";

/// The shared HTTP client: no auto-redirects (guard re-checks each hop),
/// short timeouts. No API key is ever attached here.
fn make_client() -> Option<Client> {
    Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(FETCH_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .user_agent(concat!("Skarn/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()
}

/// Read a response body as lossy UTF-8, buffered no further than
/// [`MAX_RAW_BYTES`].
async fn read_body_capped(mut resp: reqwest::Response) -> Result<String, String> {
    let mut raw: Vec<u8> = Vec::new();
    loop {
        let chunk = match resp.chunk().await {
            Ok(Some(c)) => c,
            Ok(None) => break,
            Err(e) => return Err(format!("reading the response body failed: {e}")),
        };
        if raw.len() >= MAX_RAW_BYTES {
            break;
        }
        raw.extend_from_slice(&chunk);
    }
    raw.truncate(MAX_RAW_BYTES);
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

fn ok_result(content: String) -> ToolResult {
    ToolResult {
        id: String::new(),
        ok: true,
        content,
        policy_blocked: false,
    }
}
