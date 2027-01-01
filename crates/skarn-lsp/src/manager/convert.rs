use lsp_types::{CompletionItem, DiagnosticSeverity, HoverContents, MarkedString};

use super::{LspCompletionItem, LspLocation, LspPosition, LspRange, LspSeverity};
use crate::uri::uri_to_path;

pub(super) fn to_lsp_range(range: lsp_types::Range) -> LspRange {
    LspRange {
        start: LspPosition {
            line: range.start.line,
            character: range.start.character,
        },
        end: LspPosition {
            line: range.end.line,
            character: range.end.character,
        },
    }
}

pub(super) fn to_lsp_severity(severity: Option<DiagnosticSeverity>) -> LspSeverity {
    // An omitted severity is up to the client; Information is the honest
    // reading (not an error, not a warning).
    match severity {
        Some(severity) if severity == DiagnosticSeverity::ERROR => LspSeverity::Error,
        Some(severity) if severity == DiagnosticSeverity::WARNING => LspSeverity::Warning,
        Some(severity) if severity == DiagnosticSeverity::HINT => LspSeverity::Hint,
        _ => LspSeverity::Information,
    }
}

pub(super) fn definition_locations(
    response: lsp_types::GotoDefinitionResponse,
) -> Vec<LspLocation> {
    let uri_ranges: Vec<(String, lsp_types::Range)> = match response {
        lsp_types::GotoDefinitionResponse::Scalar(location) => {
            vec![(location.uri.as_str().to_owned(), location.range)]
        }
        lsp_types::GotoDefinitionResponse::Array(locations) => locations
            .into_iter()
            .map(|location| (location.uri.as_str().to_owned(), location.range))
            .collect(),
        lsp_types::GotoDefinitionResponse::Link(links) => links
            .into_iter()
            .map(|link| (link.target_uri.as_str().to_owned(), link.target_range))
            .collect(),
    };
    uri_ranges
        .into_iter()
        .filter_map(|(uri, range)| {
            Some(LspLocation {
                path: uri_to_path(&uri)?,
                range: to_lsp_range(range),
            })
        })
        .collect()
}

pub(super) fn completion_items(response: lsp_types::CompletionResponse) -> Vec<LspCompletionItem> {
    let items = match response {
        lsp_types::CompletionResponse::Array(items) => items,
        lsp_types::CompletionResponse::List(list) => list.items,
    };
    items
        .into_iter()
        .map(|item: CompletionItem| LspCompletionItem {
            label: item.label,
            // The kind is a newtype with a private field; re-read the wire
            // number (it serializes transparently) for the editor's tag
            // mapping.
            kind: item
                .kind
                .and_then(|kind| serde_json::to_value(kind).ok())
                .and_then(|value| value.as_i64())
                .map(|number| number as i32),
            detail: item.detail,
            sort_text: item.sort_text,
        })
        .collect()
}

/// Hover contents → one plain markdown block for the tooltip (the editor's
/// `shape_hover` then trims it for display).
pub(super) fn shape_hover(hover: lsp_types::Hover) -> Option<String> {
    let parts: Vec<String> = match hover.contents {
        HoverContents::Scalar(MarkedString::String(text)) => vec![text],
        HoverContents::Scalar(MarkedString::LanguageString(code)) => {
            vec![format!("```{}\n{}\n```", code.language, code.value)]
        }
        HoverContents::Array(parts) => parts
            .into_iter()
            .map(|part| match part {
                MarkedString::String(text) => text,
                MarkedString::LanguageString(code) => {
                    format!("```{}\n{}\n```", code.language, code.value)
                }
            })
            .collect(),
        HoverContents::Markup(markup) => vec![markup.value],
    };
    let text = parts.join("\n\n");
    (!text.trim().is_empty()).then_some(text)
}
