use std::ops::Range;

use gpui::{Font, FontStyle, FontWeight, StyledText, TextRun};

use crate::theme::{StudioTheme, FONT_MONO};

// ---------------------------------------------------------------------------
// Lightweight Multi-Language Syntax Tokenizer (zero extra crate dependencies)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SyntaxKind {
    Default,
    Keyword,
    String,
    Comment,
    Number,
    Type,
    Function,
    Punct,
    Attr,
}

pub fn syntax_color(kind: SyntaxKind, theme: StudioTheme) -> gpui::Rgba {
    match kind {
        SyntaxKind::Default => theme.prose_ink,
        SyntaxKind::Keyword => theme.syntax_keyword,
        SyntaxKind::String => theme.syntax_string,
        SyntaxKind::Comment => theme.syntax_comment,
        SyntaxKind::Number => theme.syntax_number,
        SyntaxKind::Type => theme.syntax_type,
        SyntaxKind::Function => theme.syntax_fn,
        SyntaxKind::Punct => theme.syntax_punctuation,
        SyntaxKind::Attr => theme.syn_attr,
    }
}

fn is_keyword(lang: &str, word: &str) -> bool {
    match lang {
        "rs" | "rust" => matches!(
            word,
            "fn" | "let"
                | "mut"
                | "pub"
                | "struct"
                | "enum"
                | "impl"
                | "trait"
                | "for"
                | "in"
                | "while"
                | "loop"
                | "if"
                | "else"
                | "match"
                | "return"
                | "use"
                | "mod"
                | "crate"
                | "super"
                | "self"
                | "Self"
                | "where"
                | "async"
                | "await"
                | "move"
                | "const"
                | "static"
                | "type"
                | "ref"
                | "unsafe"
                | "extern"
                | "as"
                | "true"
                | "false"
        ),
        "ts" | "tsx" | "js" | "jsx" | "typescript" | "javascript" => matches!(
            word,
            "const"
                | "let"
                | "var"
                | "function"
                | "return"
                | "if"
                | "else"
                | "for"
                | "while"
                | "switch"
                | "case"
                | "break"
                | "continue"
                | "import"
                | "export"
                | "from"
                | "default"
                | "class"
                | "extends"
                | "interface"
                | "type"
                | "enum"
                | "new"
                | "async"
                | "await"
                | "try"
                | "catch"
                | "finally"
                | "throw"
                | "true"
                | "false"
                | "null"
                | "undefined"
                | "as"
                | "typeof"
                | "of"
                | "in"
        ),
        "py" | "python" => matches!(
            word,
            "def"
                | "class"
                | "return"
                | "if"
                | "elif"
                | "else"
                | "for"
                | "in"
                | "while"
                | "import"
                | "from"
                | "as"
                | "with"
                | "try"
                | "except"
                | "finally"
                | "raise"
                | "async"
                | "await"
                | "pass"
                | "break"
                | "continue"
                | "lambda"
                | "and"
                | "or"
                | "not"
                | "None"
                | "True"
                | "False"
                | "self"
                | "yield"
        ),
        "go" => matches!(
            word,
            "func"
                | "package"
                | "import"
                | "var"
                | "const"
                | "type"
                | "struct"
                | "interface"
                | "map"
                | "chan"
                | "go"
                | "defer"
                | "return"
                | "if"
                | "else"
                | "for"
                | "range"
                | "switch"
                | "case"
                | "select"
                | "true"
                | "false"
                | "nil"
        ),
        "sql" => matches!(
            word.to_ascii_lowercase().as_str(),
            "select"
                | "from"
                | "where"
                | "insert"
                | "into"
                | "values"
                | "update"
                | "set"
                | "delete"
                | "create"
                | "table"
                | "index"
                | "join"
                | "left"
                | "right"
                | "inner"
                | "on"
                | "group"
                | "order"
                | "by"
                | "limit"
                | "as"
                | "and"
                | "or"
                | "not"
                | "null"
                | "true"
                | "false"
        ),
        "json" => matches!(word, "true" | "false" | "null"),
        "sh" | "bash" | "zsh" | "shell" | "ps1" | "powershell" => matches!(
            word,
            "if" | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "in"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "function"
                | "return"
                | "export"
                | "local"
                | "true"
                | "false"
                | "exit"
                | "echo"
                | "cd"
                | "cargo"
                | "git"
                | "npm"
                | "node"
        ),
        _ => matches!(
            word,
            "fn" | "def"
                | "func"
                | "function"
                | "let"
                | "const"
                | "var"
                | "pub"
                | "struct"
                | "class"
                | "enum"
                | "impl"
                | "if"
                | "else"
                | "for"
                | "while"
                | "return"
                | "import"
                | "export"
                | "use"
                | "true"
                | "false"
                | "null"
                | "None"
        ),
    }
}

fn uses_hash_comments(lang: &str) -> bool {
    matches!(
        lang,
        "py" | "python"
            | "sh"
            | "bash"
            | "zsh"
            | "shell"
            | "ps1"
            | "powershell"
            | "toml"
            | "yaml"
            | "yml"
    )
}

/// Tokenize a single code line into `(byte_range, SyntaxKind)` spans for GPUI `StyledText`.
pub fn tokenize_code_line(lang: Option<&str>, line: &str) -> Vec<(Range<usize>, SyntaxKind)> {
    let norm_lang = lang.unwrap_or("").trim().to_ascii_lowercase();
    let bytes = line.as_bytes();
    let mut tokens = Vec::new();
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];

        // Whitespace
        if b.is_ascii_whitespace() {
            let start = i;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Default));
            continue;
        }

        // Line comments (`//`, `--` for SQL, `#` for scripting/config)
        if (b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/')
            || (b == b'#' && uses_hash_comments(&norm_lang))
            || (b == b'-' && norm_lang == "sql" && i + 1 < bytes.len() && bytes[i + 1] == b'-')
        {
            tokens.push((i..bytes.len(), SyntaxKind::Comment));
            break;
        }

        // Rust attributes `#[...]`
        if b == b'#' && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            let start = i;
            while i < bytes.len() && bytes[i] != b']' {
                i += 1;
            }
            if i < bytes.len() {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Attr));
            continue;
        }

        // Strings (`"..."`, `'...'`, `` `...` ``)
        if b == b'"' || b == b'\'' || b == b'`' {
            let quote = b;
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            // In JSON, `"key":` is colored as Attr
            let mut kind = SyntaxKind::String;
            if norm_lang == "json" {
                let rest = line[i..].trim_start();
                if rest.starts_with(':') {
                    kind = SyntaxKind::Attr;
                }
            }
            tokens.push((start..i, kind));
            continue;
        }

        // Numbers
        if b.is_ascii_digit() {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            tokens.push((start..i, SyntaxKind::Number));
            continue;
        }

        // Identifiers / keywords / types / function calls
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let word = &line[start..i];
            let next_non_ws = line[i..].trim_start().as_bytes().first().copied();
            let kind = if is_keyword(&norm_lang, word) {
                SyntaxKind::Keyword
            } else if matches!(next_non_ws, Some(b'(')) {
                SyntaxKind::Function
            } else if word.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                && word.chars().any(|c| c.is_ascii_lowercase())
            {
                SyntaxKind::Type
            } else {
                SyntaxKind::Default
            };
            tokens.push((start..i, kind));
            continue;
        }

        // Punctuation / operators (UTF-8 safe advance)
        let start = i;
        let ch_len = line[i..].chars().next().map_or(1, char::len_utf8);
        i += ch_len;
        let kind = if matches!(
            b,
            b'(' | b')'
                | b'{'
                | b'}'
                | b'['
                | b']'
                | b';'
                | b','
                | b':'
                | b'.'
                | b'='
                | b'+'
                | b'-'
                | b'*'
                | b'/'
                | b'<'
                | b'>'
                | b'&'
                | b'|'
                | b'!'
        ) {
            SyntaxKind::Punct
        } else {
            SyntaxKind::Default
        };
        tokens.push((start..i, kind));
    }

    tokens
}

/// Compute syntax-highlighted `TextRun`s for code with `CommitMono` (memoizable across frames).
pub fn compute_highlighted_code_runs(
    code: &str,
    lang: Option<&str>,
    theme: StudioTheme,
) -> Vec<TextRun> {
    let mut runs = Vec::new();
    let lines: Vec<&str> = code.split('\n').collect();
    let last_idx = lines.len().saturating_sub(1);

    for (line_idx, line) in lines.iter().enumerate() {
        for (range, kind) in tokenize_code_line(lang, line) {
            let len = range.end - range.start;
            if len == 0 {
                continue;
            }
            let font = Font {
                family: FONT_MONO.into(),
                weight: if kind == SyntaxKind::Keyword {
                    FontWeight::BOLD
                } else if theme.variant.is_light() {
                    FontWeight(450.0)
                } else {
                    FontWeight::NORMAL
                },
                style: if kind == SyntaxKind::Comment {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                },
                ..Default::default()
            };
            runs.push(TextRun {
                len,
                font,
                color: syntax_color(kind, theme).into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
        if line_idx < last_idx {
            runs.push(TextRun {
                len: 1,
                font: Font {
                    family: FONT_MONO.into(),
                    ..Default::default()
                },
                color: theme.prose_ink.into(),
                background_color: None,
                underline: None,
                strikethrough: None,
            });
        }
    }

    runs
}

/// Build a GPUI `StyledText` for highlighted code with `CommitMono`.
#[allow(dead_code)]
pub fn render_highlighted_code(code: &str, lang: Option<&str>, theme: StudioTheme) -> StyledText {
    StyledText::new(code.to_string()).with_runs(compute_highlighted_code_runs(code, lang, theme))
}
