//! Deterministic session title derivation and placeholder detection.

/// Default placeholder title assigned to newly created untitled sessions.
pub const DEFAULT_SESSION_TITLE: &str = "New Agent Session";

/// Returns `true` when `title` is empty or one of the default untitled placeholders.
pub fn is_placeholder_session_title(title: &str) -> bool {
    let trimmed = title.trim();
    trimmed.is_empty()
        || matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "new agent session" | "new session" | "untitled session"
        )
}

/// Returns `true` when a session title should be automatically replaced by a derived title.
/// Manual user renames (`title_is_custom == true`) are NEVER overwritten.
pub fn should_auto_retitle(title: &str, title_is_custom: bool) -> bool {
    if title_is_custom {
        return false;
    }
    if is_placeholder_session_title(title) {
        return true;
    }
    let trimmed = title.trim();
    let lower = trimmed.to_ascii_lowercase();
    const RAW_NOISE_PREFIXES: &[&str] = &[
        "do not ",
        "don't ",
        "branch:",
        "branch ",
        "goal:",
        "context:",
        "note:",
        "important:",
        "reminder:",
        "constraint:",
        "rules:",
        "```",
        "~~~",
        "please ",
        "can you ",
        "could you ",
        "would you ",
        "hey skarn",
        "hi skarn",
        "hello skarn",
    ];
    if RAW_NOISE_PREFIXES.iter().any(|p| lower.starts_with(p)) {
        return true;
    }
    if trimmed.starts_with('/') && trimmed.contains(' ') {
        return true;
    }
    if trimmed.contains("```") || trimmed.contains("~~~") {
        return true;
    }
    if trimmed.ends_with("...") || trimmed.ends_with('…') {
        return true;
    }
    trimmed.split_whitespace().count() > 7 || trimmed.chars().count() > 60
}

fn is_directive_line(line: &str) -> bool {
    let lower = line.trim().to_ascii_lowercase();
    lower.starts_with("do not ")
        || lower.starts_with("don't ")
        || lower.starts_with("never ")
        || lower.starts_with("please do not ")
        || lower.starts_with("please don't ")
        || lower.starts_with("make sure not to ")
        || lower.starts_with("remember not to ")
        || lower.starts_with("without editing ")
        || lower.starts_with("without modifying ")
        || lower.starts_with("branch:")
        || lower.starts_with("worktree:")
        || lower.starts_with("rules:")
        || lower.starts_with("constraints:")
        || lower.starts_with("design rules:")
        || lower.starts_with("note:")
        || lower.starts_with("important:")
}

/// Find the end of the first sentence/clause in `s` (returning `(start, end)` byte
/// indices of the delimiter). Ignores dots inside filenames/versions like `foo.rs`
/// or `v0.2` by requiring `.`, `!`, or `?` to be followed by whitespace or EOL.
fn find_sentence_boundary(s: &str) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    for (idx, ch) in s.char_indices() {
        let next_idx = idx + ch.len_utf8();
        let at_eol = next_idx >= bytes.len();
        let followed_by_ws = !at_eol && s[next_idx..].starts_with(char::is_whitespace);
        if matches!(ch, '.' | '!' | '?') && (at_eol || followed_by_ws) {
            return Some((idx, next_idx));
        }
        if ch == ';' && (at_eol || followed_by_ws) {
            return Some((idx, next_idx));
        }
        if s[idx..].starts_with(" — ") {
            return Some((idx, idx + " — ".len()));
        }
        if s[idx..].starts_with(" - ") {
            return Some((idx, idx + " - ".len()));
        }
    }
    None
}

fn strip_leading_directive_clause(line: &str) -> String {
    let mut current = line.trim().to_string();
    const LABEL_PREFIXES: &[&str] = &["goal:", "task:", "objective:"];
    const CLAUSE_PREFIXES: &[&str] = &[
        "please do not ",
        "please don't ",
        "make sure not to ",
        "remember not to ",
        "without editing ",
        "without modifying ",
        "do not ",
        "don't ",
        "never ",
        "branch:",
        "worktree:",
        "context:",
        "important:",
        "note:",
        "reminder:",
        "rules:",
        "constraints:",
        "design rules:",
    ];

    loop {
        let trimmed = current.trim();
        if trimmed.is_empty() {
            return String::new();
        }
        let lower = trimmed.to_ascii_lowercase();
        let mut next: Option<String> = None;

        for prefix in LABEL_PREFIXES {
            if lower.starts_with(prefix) {
                next = Some(trimmed[prefix.len()..].trim().to_string());
                break;
            }
        }
        if let Some(updated) = next {
            current = updated;
            continue;
        }

        for prefix in CLAUSE_PREFIXES {
            if lower.starts_with(prefix) {
                if let Some((_pos, end)) = find_sentence_boundary(trimmed) {
                    next = Some(trimmed[end..].trim().to_string());
                } else {
                    // Entire line is a negative-constraint/directive clause with no
                    // actionable remainder on this line; drop it so callers advance
                    // to the next line instead of titling `"Any Files"`.
                    return String::new();
                }
                break;
            }
        }
        if let Some(updated) = next {
            current = updated;
        } else {
            return trimmed.to_string();
        }
    }
}

fn is_path_like_token(tok: &str) -> bool {
    if tok.contains('/') || tok.contains('\\') {
        return true;
    }
    // Windows drive prefix (`C:` / `E:`)
    if tok.len() >= 2 && tok.as_bytes()[1] == b':' && tok.as_bytes()[0].is_ascii_alphabetic() {
        return true;
    }
    false
}

fn is_code_filename_token(tok: &str) -> bool {
    let lower = tok.to_ascii_lowercase();
    if lower.starts_with('v') && lower[1..].chars().all(|c| c.is_ascii_digit() || c == '.') {
        return false;
    }
    const EXTS: &[&str] = &[
        ".rs", ".ts", ".tsx", ".js", ".jsx", ".json", ".jsonl", ".toml", ".md", ".css", ".html",
        ".yml", ".yaml", ".sh", ".ps1", ".mjs", ".py", ".go", ".sql", ".iss",
    ];
    EXTS.iter().any(|ext| lower.ends_with(ext))
}

fn title_case_word(word: &str, is_first: bool) -> String {
    let lower = word.to_ascii_lowercase();
    if !is_first
        && matches!(
            lower.as_str(),
            "a" | "an"
                | "and"
                | "as"
                | "at"
                | "by"
                | "for"
                | "from"
                | "in"
                | "of"
                | "on"
                | "or"
                | "the"
                | "to"
                | "with"
                | "vs"
        )
    {
        return lower;
    }
    // Preserve code identifiers, filenames, and paths verbatim.
    if word.contains('_') || word.contains('/') || word.contains('\\') || word.contains('.') {
        // Keep hyphenated version prefixes like `pre-v0.2` crisp (`Pre-v0.2`).
        if word.contains('-') {
            let mut parts = word.split('-');
            if let Some(head) = parts.next() {
                let tail: Vec<&str> = parts.collect();
                if tail.iter().all(|t| {
                    let tl = t.to_ascii_lowercase();
                    tl.starts_with('v')
                        && tl.len() > 1
                        && tl[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
                }) {
                    let mut chars = head.chars();
                    if let Some(ch) = chars.next() {
                        return format!(
                            "{}{}-{}",
                            ch.to_uppercase(),
                            chars.as_str(),
                            tail.join("-")
                        );
                    }
                }
            }
        }
        return word.to_string();
    }
    // Preserve existing uppercase acronyms (UI, UX, API, GPUI, CSS, IPC, etc.).
    let alpha_chars: Vec<char> = word.chars().filter(|c| c.is_alphabetic()).collect();
    if alpha_chars.len() >= 2 && alpha_chars.iter().all(|c| c.is_uppercase()) {
        return word.to_string();
    }
    // Preserve mixed-case identifiers like `camelCase` or `GitHub`.
    if word.chars().skip(1).any(|c| c.is_uppercase()) {
        return word.to_string();
    }
    // Capitalize first letter of each hyphenated segment except version numbers like `v0.2`.
    word.split('-')
        .enumerate()
        .map(|(i, seg)| {
            if i > 0
                && seg.starts_with(['v', 'V'])
                && seg.len() > 1
                && seg[1..].chars().all(|c| c.is_ascii_digit() || c == '.')
            {
                return seg.to_ascii_lowercase();
            }
            let mut chars = seg.chars();
            match chars.next() {
                Some(ch) => format!("{}{}", ch.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// Deterministically derive a concise 3-6 word Title Case session title from the first
/// user prompt, stripping leading noise (`"DO NOT edit..."`, `"Branch: Create..."`,
/// markdown fences/backticks, file paths, slash prefixes, and filler openings) without
/// any extra LLM round-trip.
pub fn derive_session_title(text: &str) -> String {
    let mut in_fence = false;
    let mut candidate_lines: Vec<&str> = Vec::new();
    let mut fenced_fallback_lines: Vec<&str> = Vec::new();

    for raw in text.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            fenced_fallback_lines.push(trimmed);
            continue;
        }
        candidate_lines.push(trimmed);
    }

    // Prefer a line explicitly starting with `Goal:` / `Task:` / `Objective:` when earlier
    // lines are branch/constraint directives.
    let goal_line = candidate_lines.iter().copied().find(|l| {
        let low = l.to_ascii_lowercase();
        low.starts_with("goal:") || low.starts_with("task:") || low.starts_with("objective:")
    });

    let picked_line = if let Some(goal) = goal_line {
        goal
    } else {
        candidate_lines
            .iter()
            .copied()
            .find(|l| {
                let cleaned = l.trim_start_matches(['#', '>', '-', '*', '•']).trim();
                !cleaned.is_empty() && !is_directive_line(cleaned)
            })
            .or_else(|| {
                candidate_lines.iter().copied().find(|l| {
                    let cleaned = l.trim_start_matches(['#', '>', '-', '*', '•']).trim();
                    !strip_leading_directive_clause(cleaned).is_empty()
                })
            })
            .or_else(|| candidate_lines.first().copied())
            .or_else(|| fenced_fallback_lines.first().copied())
            .unwrap_or_default()
    };

    if picked_line.is_empty() {
        return "Image prompt".to_owned();
    }

    let cleaned_line = picked_line
        .trim_start_matches(['#', '>', '-', '*', '•'])
        .trim();
    let mut working = strip_leading_directive_clause(cleaned_line);

    // Strip leading slash command prefix (e.g. `/fix `, `/plan `, `/audit `).
    if working.starts_with('/') {
        if let Some((first, rest)) = working.split_once(char::is_whitespace) {
            if !first.contains('.') && first.len() <= 24 && !rest.trim().is_empty() {
                working = rest.trim().to_string();
            }
        }
    }

    const BOILERPLATE_PREFIXES: &[&str] = &[
        "i would like you to ",
        "i'd like you to ",
        "i need you to ",
        "i want you to ",
        "can you please ",
        "could you please ",
        "would you please ",
        "will you please ",
        "please can you ",
        "please could you ",
        "go ahead and ",
        "make sure to ",
        "help me to ",
        "help me ",
        "can you ",
        "could you ",
        "would you ",
        "will you ",
        "please ",
        "kindly ",
        "pls ",
        "hey skarn, ",
        "hey skarn ",
        "hi skarn, ",
        "hi skarn ",
        "hello skarn, ",
        "hello skarn ",
        "hey, ",
        "hey ",
        "hi, ",
        "hi ",
        "hello, ",
        "hello ",
        "let's ",
        "lets ",
        "try to ",
        "just ",
        "actually ",
        "basically ",
        "deliver the first half of the ",
        "deliver the ",
        "do a ",
        "do an ",
        "give me a ",
        "give me an ",
    ];

    loop {
        let lower = working.to_ascii_lowercase();
        let mut stripped = false;
        for prefix in BOILERPLATE_PREFIXES {
            if lower.starts_with(prefix) {
                working = working[prefix.len()..].trim_start().to_string();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }

    // Remove inline backticks while keeping their inner word(s) so path stripping can inspect them.
    let source = if working.trim().is_empty() {
        cleaned_line.replace('`', "")
    } else {
        working.replace('`', "")
    };

    let raw_tokens: Vec<String> = source
        .split_whitespace()
        .filter_map(|raw| {
            let trimmed = raw
                .trim_matches(|c: char| {
                    matches!(
                        c,
                        '"' | '\'' | '`' | ',' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}'
                    )
                })
                .trim_end_matches(['.', '?', '!']);
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        })
        .collect();

    // Strip path-like tokens (and file names when >= 2 non-path words remain).
    let no_paths: Vec<String> = raw_tokens
        .iter()
        .filter(|t| !is_path_like_token(t))
        .cloned()
        .collect();
    let base_tokens = if no_paths.len() >= 2 {
        no_paths
    } else {
        raw_tokens.clone()
    };

    let no_files: Vec<String> = base_tokens
        .iter()
        .filter(|t| !is_code_filename_token(t))
        .cloned()
        .collect();
    let chosen_tokens = if no_files.len() >= 2 {
        no_files
    } else {
        base_tokens
    };

    let mut words: Vec<String> = Vec::new();
    let mut total_chars = 0usize;
    for tok in chosen_tokens {
        // Skip dangling leading/duplicate conjunctions introduced by stripping paths.
        let tok_lower = tok.to_ascii_lowercase();
        if words.is_empty()
            && matches!(
                tok_lower.as_str(),
                "and" | "or" | "in" | "on" | "at" | "to" | "for" | "of" | "with" | "from" | "like"
            )
        {
            continue;
        }
        if !words.is_empty() && (words.len() >= 6 || total_chars + 1 + tok.chars().count() > 56) {
            break;
        }
        total_chars += usize::from(!words.is_empty()) + tok.chars().count();
        words.push(tok);
    }

    while words.len() > 2 {
        let last_lower = words
            .last()
            .map(|w| w.to_ascii_lowercase())
            .unwrap_or_default();
        if matches!(
            last_lower.as_str(),
            "in" | "on"
                | "at"
                | "to"
                | "for"
                | "of"
                | "and"
                | "or"
                | "the"
                | "a"
                | "an"
                | "with"
                | "from"
                | "like"
        ) {
            words.pop();
        } else {
            break;
        }
    }

    if words.is_empty() {
        return picked_line.chars().take(32).collect();
    }

    words
        .into_iter()
        .enumerate()
        .map(|(i, w)| title_case_word(&w, i == 0))
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn title_from(text: &str) -> String {
    derive_session_title(text)
}
