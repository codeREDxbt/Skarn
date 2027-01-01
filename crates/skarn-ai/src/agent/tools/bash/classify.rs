//! Command-level security classification and shell parsing for `bash`.

use skarn_decision::{ActionClass, RiskLevel};

use super::classify_rules::{
    classify_segment_tokens, is_network_fetch_cmd, is_shell_or_interpreter, normalize_cmd_name,
};

/// Command-level security classification for `bash` tool invocations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BashClassification {
    pub action_class: ActionClass,
    pub risk: RiskLevel,
    pub reason: &'static str,
    /// Concise, human-readable reasons explaining why a command is risky or gated.
    pub risk_reasons: Vec<&'static str>,
}

impl BashClassification {
    pub(super) fn read_only() -> Self {
        Self {
            action_class: ActionClass::ReadInspect,
            risk: RiskLevel::Low,
            reason: "readonly_inspection_command",
            risk_reasons: Vec::new(),
        }
    }

    pub(super) fn standard(reason: &'static str) -> Self {
        Self {
            action_class: ActionClass::CommandAllowlisted,
            risk: RiskLevel::Medium,
            reason,
            risk_reasons: Vec::new(),
        }
    }

    pub(super) fn high(reason: &'static str, label: &'static str) -> Self {
        Self {
            action_class: ActionClass::CommandGated,
            risk: RiskLevel::High,
            reason,
            risk_reasons: vec![label],
        }
    }
}

fn push_unique_reason(out: &mut Vec<&'static str>, label: &'static str) {
    if !out.contains(&label) {
        out.push(label);
    }
}

pub(super) fn is_path_outside_workspace(raw: &str) -> bool {
    let trimmed = raw.trim().trim_matches(|c| c == '"' || c == '\'');
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with('/')
        || lower.starts_with('~')
        || lower.starts_with("\\\\")
        || lower.starts_with("$env:")
        || lower.starts_with("$home")
        || lower.starts_with("%userprofile%")
        || lower.starts_with("%appdata%")
        || lower.starts_with("%localappdata%")
        || lower.starts_with("%systemroot%")
        || lower.starts_with("%temp%")
    {
        return true;
    }
    if lower.len() >= 2 && lower.as_bytes()[0].is_ascii_alphabetic() && lower.as_bytes()[1] == b':'
    {
        return true;
    }
    trimmed.split(['/', '\\']).any(|seg| seg == "..")
}

fn detects_user_path_mutation(lower_cmd: &str) -> bool {
    if (lower_cmd.contains("setx ") || lower_cmd.contains("setx\t")) && lower_cmd.contains("path") {
        return true;
    }
    if lower_cmd.contains("setenvironmentvariable") && lower_cmd.contains("path") {
        return true;
    }
    if (lower_cmd.contains("set-itemproperty") || lower_cmd.contains("new-itemproperty"))
        && lower_cmd.contains("environment")
        && lower_cmd.contains("path")
    {
        return true;
    }
    if lower_cmd.contains("reg ")
        && (lower_cmd.contains(" add ") || lower_cmd.contains(" delete "))
        && lower_cmd.contains("environment")
        && lower_cmd.contains("path")
    {
        return true;
    }
    false
}

fn detects_registry_mutation(lower_cmd: &str) -> bool {
    if lower_cmd.contains("reg ")
        && (lower_cmd.contains(" add ")
            || lower_cmd.contains(" delete ")
            || lower_cmd.contains(" import ")
            || lower_cmd.contains(" restore "))
    {
        return true;
    }
    if (lower_cmd.contains("set-itemproperty")
        || lower_cmd.contains("new-itemproperty")
        || lower_cmd.contains("remove-itemproperty"))
        && (lower_cmd.contains("hklm:") || lower_cmd.contains("hkcu:"))
    {
        return true;
    }
    false
}

fn detects_redirect_outside_workspace(segment: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let chars: Vec<char> = segment.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '\\' && in_double {
            i += 2;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && !in_double && c == '>' {
            let mut j = i + 1;
            if j < chars.len() && chars[j] == '>' {
                j += 1;
            }
            while j < chars.len() && chars[j].is_ascii_whitespace() {
                j += 1;
            }
            let target: String = chars[j..]
                .iter()
                .take_while(|ch| !ch.is_ascii_whitespace() && !matches!(ch, ';' | '|' | '&'))
                .collect();
            if is_path_outside_workspace(&target) {
                return true;
            }
        }
        i += 1;
    }
    false
}

/// Classify a shell command by inspecting every chained/piped segment safely.
///
/// - Safe read-only inspection commands (including `&&`, `||`, `;`, `|` chains
///   of read-only commands and stderr-only redirects `2>&1`, `2>/dev/null`,
///   `2>$null`, `2>nul`) classify as `(ActionClass::ReadInspect, RiskLevel::Low)`.
/// - Destructive, privileged, eval, non-null file writes, subexpressions,
///   network-to-shell pipes, `PATH`/registry mutations, out-of-workspace writes/deletes,
///   and mutating git operations classify as `(ActionClass::CommandGated, RiskLevel::High)`
///   with concise human-readable `risk_reasons` (all triggered reasons collected across segments).
/// - Other safe reversible commands (builds, tests, lints, formatters) classify as
///   `(ActionClass::CommandAllowlisted, RiskLevel::Medium)` so `Auto` in a trusted
///   workspace can run them without prompting while `Review` continues to prompt.
/// - `Autopilot` (`PermissionMode::Autopilot`) auto-proceeds on all risk levels unless
///   blocked by an explicit user `Deny*` scoped grant.
pub fn classify_bash_command(command: &str) -> BashClassification {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return BashClassification::high("empty_command", "Empty shell command");
    }

    let mut highest = BashClassification::read_only();
    let mut collected_reasons: Vec<&'static str> = Vec::new();
    let mut first_high_reason: Option<&'static str> = None;

    let lower = trimmed.to_ascii_lowercase();
    if detects_user_path_mutation(&lower) {
        first_high_reason.get_or_insert("path_mutation");
        push_unique_reason(&mut collected_reasons, "Modifies User PATH");
    } else if detects_registry_mutation(&lower) {
        first_high_reason.get_or_insert("registry_mutation");
        push_unique_reason(&mut collected_reasons, "Modifies system registry");
    }

    // Any line break, PowerShell stop-parsing token, or backtick escape fails closed.
    if trimmed
        .chars()
        .any(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{0085}' | '`'))
        || trimmed.contains("--%")
    {
        first_high_reason.get_or_insert("shell_control_token");
        push_unique_reason(
            &mut collected_reasons,
            "Obfuscated or unparseable shell command",
        );
    }
    if has_unquoted_subexpression(trimmed) {
        first_high_reason.get_or_insert("shell_subexpression");
        push_unique_reason(
            &mut collected_reasons,
            "Uses shell subexpression or expansion",
        );
    }

    let Some(segments) = split_shell_segments(trimmed) else {
        first_high_reason.get_or_insert("unbalanced_quotes");
        push_unique_reason(
            &mut collected_reasons,
            "Obfuscated or unparseable shell command",
        );
        return BashClassification {
            action_class: ActionClass::CommandGated,
            risk: RiskLevel::High,
            reason: first_high_reason.unwrap_or("unbalanced_quotes"),
            risk_reasons: collected_reasons,
        };
    };
    if segments.is_empty() {
        return BashClassification::high("empty_command", "Empty shell command");
    }

    // Detect network-fetch piped into a shell / script interpreter anywhere in the command.
    let mut saw_network_fetch = false;

    for seg in segments {
        let cleaned = strip_safe_stderr_redirects(&seg.text);
        let seg_trimmed = cleaned.trim();
        if seg_trimmed.is_empty() {
            continue;
        }
        if has_unquoted_redirect_or_block(seg_trimmed) {
            first_high_reason.get_or_insert("shell_redirection_or_block");
            if detects_redirect_outside_workspace(seg_trimmed) {
                push_unique_reason(&mut collected_reasons, "Writes outside workspace");
            } else {
                push_unique_reason(
                    &mut collected_reasons,
                    "Redirects output or uses script block",
                );
            }
        }
        let Some(tokens) = tokenize_shell_segment(seg_trimmed) else {
            first_high_reason.get_or_insert("unbalanced_quotes");
            push_unique_reason(
                &mut collected_reasons,
                "Obfuscated or unparseable shell command",
            );
            continue;
        };
        if tokens.is_empty() {
            continue;
        }
        let first_low = normalize_cmd_name(&tokens[0]);
        if seg.after_pipe && saw_network_fetch && is_shell_or_interpreter(&first_low) {
            first_high_reason.get_or_insert("network_pipe_to_shell");
            push_unique_reason(&mut collected_reasons, "Remote script execution");
            saw_network_fetch = false;
            continue;
        }
        if is_network_fetch_cmd(&first_low) {
            saw_network_fetch = true;
        } else if !seg.after_pipe {
            saw_network_fetch = false;
        }

        let seg_class = classify_segment_tokens(&tokens);
        if seg_class.risk >= RiskLevel::High {
            first_high_reason.get_or_insert(seg_class.reason);
            for r in seg_class.risk_reasons {
                push_unique_reason(&mut collected_reasons, r);
            }
        } else if seg_class.risk > highest.risk
            || (seg_class.risk == highest.risk
                && seg_class.action_class == ActionClass::CommandAllowlisted
                && highest.action_class == ActionClass::ReadInspect)
        {
            highest = seg_class;
        }
    }

    if let Some(reason) = first_high_reason {
        BashClassification {
            action_class: ActionClass::CommandGated,
            risk: RiskLevel::High,
            reason,
            risk_reasons: collected_reasons,
        }
    } else {
        highest
    }
}

struct ShellSegment {
    text: String,
    after_pipe: bool,
}

fn has_unquoted_subexpression(s: &str) -> bool {
    let bytes = s.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && in_double && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        if b == b'\'' && !in_double {
            in_single = !in_single;
            i += 1;
            continue;
        }
        if b == b'"' && !in_single {
            in_double = !in_double;
            i += 1;
            continue;
        }
        if !in_single && b == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
            return true;
        }
        if !in_single
            && !in_double
            && (b == b'<' || b == b'>')
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'('
        {
            return true;
        }
        i += 1;
    }
    false
}

fn split_shell_segments(s: &str) -> Option<Vec<ShellSegment>> {
    let mut segments = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut next_after_pipe = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' && in_double {
            cur.push(c);
            if let Some(next) = chars.next() {
                cur.push(next);
            }
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            cur.push(c);
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            cur.push(c);
            continue;
        }
        if !in_single && !in_double {
            if c == ';' {
                segments.push(ShellSegment {
                    text: std::mem::take(&mut cur),
                    after_pipe: next_after_pipe,
                });
                next_after_pipe = false;
                continue;
            }
            if c == '&' && chars.peek() == Some(&'&') {
                chars.next();
                segments.push(ShellSegment {
                    text: std::mem::take(&mut cur),
                    after_pipe: next_after_pipe,
                });
                next_after_pipe = false;
                continue;
            }
            if c == '|' {
                if chars.peek() == Some(&'|') {
                    chars.next();
                    segments.push(ShellSegment {
                        text: std::mem::take(&mut cur),
                        after_pipe: next_after_pipe,
                    });
                    next_after_pipe = false;
                } else {
                    segments.push(ShellSegment {
                        text: std::mem::take(&mut cur),
                        after_pipe: next_after_pipe,
                    });
                    next_after_pipe = true;
                }
                continue;
            }
            // Allow standard `2>&1` stderr-to-stdout merge (stripped before
            // token classification); bare `&` (background / call operator) fails closed.
            if c == '&' {
                let is_stderr_merge = (cur == "2>"
                    || cur
                        .strip_suffix("2>")
                        .is_some_and(|pre| pre.ends_with(|ch: char| ch.is_ascii_whitespace())))
                    && chars.peek() == Some(&'1')
                    && {
                        let mut look = chars.clone();
                        look.next();
                        matches!(
                            look.peek(),
                            None | Some(' ') | Some('\t') | Some(';') | Some('&') | Some('|')
                        )
                    };
                if is_stderr_merge {
                    cur.push(c);
                    continue;
                }
                return None;
            }
        }
        cur.push(c);
    }

    if in_single || in_double {
        return None;
    }
    if !cur.trim().is_empty() {
        segments.push(ShellSegment {
            text: cur,
            after_pipe: next_after_pipe,
        });
    }
    Some(segments)
}

fn strip_safe_stderr_redirects(segment: &str) -> String {
    let bytes = segment.as_bytes();
    let mut out = String::with_capacity(segment.len());
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0;
    const SAFE_SUFFIXES: &[&str] = &[
        "2>&1",
        "2>/dev/null",
        "2> /dev/null",
        "2>$null",
        "2> $null",
        "2>nul",
        "2> nul",
    ];

    while i < bytes.len() {
        let ch = segment[i..].chars().next().unwrap();
        if ch == '\\' && in_double {
            out.push(ch);
            i += ch.len_utf8();
            if i < bytes.len() {
                let next = segment[i..].chars().next().unwrap();
                out.push(next);
                i += next.len_utf8();
            }
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            out.push(ch);
            i += 1;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            out.push(ch);
            i += 1;
            continue;
        }
        if !in_single && !in_double {
            let prev_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
            if prev_ok {
                let rest = &segment[i..];
                let mut matched = 0usize;
                for pat in SAFE_SUFFIXES {
                    if rest.len() >= pat.len()
                        && rest.is_char_boundary(pat.len())
                        && rest[..pat.len()].eq_ignore_ascii_case(pat)
                    {
                        let after = &rest[pat.len()..];
                        if after.is_empty() || after.starts_with(|c: char| c.is_ascii_whitespace())
                        {
                            matched = pat.len();
                            break;
                        }
                    }
                }
                if matched > 0 {
                    out.push(' ');
                    i += matched;
                    continue;
                }
            }
        }
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn has_unquoted_redirect_or_block(s: &str) -> bool {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for c in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if c == '\\' && in_double {
            escaped = true;
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            continue;
        }
        if !in_single && !in_double && matches!(c, '>' | '<' | '{' | '}') {
            return true;
        }
    }
    false
}

fn tokenize_shell_segment(s: &str) -> Option<Vec<String>> {
    let mut tokens = Vec::new();
    let mut cur = String::new();
    let mut in_token = false;
    let mut in_single = false;
    let mut in_double = false;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' && in_double {
            in_token = true;
            if let Some(next) = chars.next() {
                cur.push(next);
            } else {
                cur.push('\\');
            }
            continue;
        }
        if c == '\'' && !in_double {
            in_single = !in_single;
            in_token = true;
            continue;
        }
        if c == '"' && !in_single {
            in_double = !in_double;
            in_token = true;
            continue;
        }
        if !in_single && !in_double && c.is_ascii_whitespace() {
            if in_token {
                tokens.push(std::mem::take(&mut cur));
                in_token = false;
            }
            continue;
        }
        in_token = true;
        cur.push(c);
    }

    if in_single || in_double {
        return None;
    }
    if in_token {
        tokens.push(cur);
    }
    Some(tokens)
}
