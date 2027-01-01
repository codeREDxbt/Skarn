use super::MAX_DIAGNOSTIC_TEXT;

/// Sanitize and bound diagnostic text from external CLIs so credentials,
/// bearer headers, URL userinfo, and control characters never leak to UI events.
pub fn sanitize_diagnostic_text(text: &str) -> String {
    let normalized = text.replace('\r', "");
    let mut out = String::new();
    for (idx, line) in normalized.lines().take(60).enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&redact_diagnostic_line(line));
        if out.len() >= MAX_DIAGNOSTIC_TEXT {
            break;
        }
    }
    let mut trimmed = out.trim().to_owned();
    if trimmed.len() > MAX_DIAGNOSTIC_TEXT {
        let mut cut = MAX_DIAGNOSTIC_TEXT;
        while cut > 0 && !trimmed.is_char_boundary(cut) {
            cut -= 1;
        }
        trimmed.truncate(cut);
        trimmed.push('…');
    }
    trimmed
}

fn redact_diagnostic_line(line: &str) -> String {
    let mut s = redact_auth_headers(line);
    s = redact_url_userinfo(&s);
    s = redact_secret_assignments(&s);
    s = redact_token_prefixes(&s);
    s.chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn redact_auth_headers(line: &str) -> String {
    let lower = line.to_ascii_lowercase();
    if let Some(pos) = lower.find("authorization:") {
        let end = pos + "authorization:".len();
        return format!("{} ***", &line[..end]);
    }
    if let Some(pos) = lower.find("bearer ") {
        let end = pos + "bearer ".len();
        let rest = &line[end..];
        let tok_end = rest
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '"' | '\'' | ',' | ';'))
            .unwrap_or(rest.len());
        return format!("{}***{}", &line[..end], &rest[tok_end..]);
    }
    line.to_owned()
}

fn redact_url_userinfo(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at_scheme) = rest.find("://") {
        let auth_start = at_scheme + 3;
        out.push_str(&rest[..auth_start]);
        let after = &rest[auth_start..];
        let auth_end = after
            .find(|ch: char| ch.is_whitespace() || matches!(ch, '/' | '?' | '#'))
            .unwrap_or(after.len());
        let authority = &after[..auth_end];
        if let Some(at) = authority.rfind('@') {
            out.push_str("***@");
            out.push_str(&authority[at + 1..]);
        } else {
            out.push_str(authority);
        }
        rest = &after[auth_end..];
    }
    out.push_str(rest);
    out
}

fn redact_secret_assignments(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    for word in line.split_inclusive(char::is_whitespace) {
        let trimmed_end = word.trim_end_matches(char::is_whitespace).len();
        let (body, tail) = word.split_at(trimmed_end);
        if let Some((key, _)) = body.split_once('=') {
            let lower = key
                .trim_start_matches(|ch: char| !ch.is_ascii_alphanumeric())
                .to_ascii_lowercase();
            let sensitive = [
                "password",
                "passwd",
                "token",
                "secret",
                "authorization",
                "api_key",
                "apikey",
                "access_token",
            ]
            .iter()
            .any(|needle| lower.contains(needle));
            if sensitive {
                out.push_str(key);
                out.push_str("=***");
                out.push_str(tail);
                continue;
            }
        }
        out.push_str(word);
    }
    out
}

fn redact_token_prefixes(line: &str) -> String {
    const PREFIXES: [&str; 6] = ["sk-", "ghp_", "gho_", "ghu_", "ghs_", "github_pat_"];
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while !rest.is_empty() {
        let next = PREFIXES
            .iter()
            .filter_map(|p| rest.find(p).map(|idx| (idx, *p)))
            .min_by_key(|(idx, _)| *idx);
        match next {
            Some((idx, prefix)) => {
                out.push_str(&rest[..idx]);
                let after = &rest[idx + prefix.len()..];
                let end = after
                    .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_' && ch != '-')
                    .unwrap_or(after.len());
                // Only redact token-shaped suffixes (at least 8 chars) so prose like `sk-test` isn't mangled.
                if end >= 8 {
                    out.push_str(prefix);
                    out.push_str("***");
                } else {
                    out.push_str(&rest[idx..idx + prefix.len() + end]);
                }
                rest = &after[end..];
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

/// Detect whether an external CLI/ACP error message indicates an unauthenticated
/// session so Skarn can display clear native login guidance.
pub fn looks_like_auth_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    [
        "not logged in",
        "not authenticated",
        "unauthenticated",
        "authentication required",
        "auth required",
        "please log in",
        "please login",
        "please sign in",
        "invalid api key",
        "missing api key",
        "api key not found",
        "oauth token expired",
        "unauthorized",
        "auth login",
        "run `claude auth",
        "run `codex login",
        "agy acp --login",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}
