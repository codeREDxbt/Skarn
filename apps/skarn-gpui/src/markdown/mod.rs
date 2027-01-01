//! Rich GFM Markdown parser, multi-language syntax highlighter, and GPUI renderer.
//!
//! Uses `pulldown-cmark` with GFM tables, strikethrough, and task lists enabled.
//! Gracefully renders unclosed in-flight code fences while streaming so blocks
//! remain visually stable without flickering.

use std::sync::Arc;

mod cache;
mod code_block;
mod parser;
mod render_blocks;
mod selectable;
mod spans;
mod syntax;
mod table;
#[cfg(test)]
mod tests;

pub use self::cache::{split_top_level_blocks, unclosed_code_fence_marker, MarkdownBlockCache};
pub use self::parser::{
    extract_referenced_local_paths, normalize_local_file_candidate, parse_markdown,
};
pub use self::render_blocks::{
    render_cached_markdown_blocks, render_markdown_blocks, render_single_cached_markdown_block,
    MarkdownRenderOptions,
};
pub use self::selectable::{
    SelectableBlockGeometry, SelectableBlockRegistry, SelectableText, SelectionContext,
};
pub use self::spans::{
    clamp_to_char_boundary, estimate_rendered_block_byte_len, point_distance_px, TailFadeContext,
    SELECTION_DRAG_THRESHOLD_PX,
};
pub use self::syntax::{syntax_color, tokenize_code_line, SyntaxKind};
pub use self::table::extract_markdown_blocks_plain_text;

/// Inline text span carrying semantic formatting flags.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MdSpan {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strikethrough: bool,
    pub code: bool,
    pub link: bool,
    pub link_dest: Option<String>,
}

/// One item in an ordered, unordered, or GFM task list.
#[derive(Clone, Debug, PartialEq)]
pub struct MdListItem {
    pub task_checked: Option<bool>,
    pub blocks: Vec<MdBlock>,
}

/// Parsed Markdown block node ready for GPUI rendering.
#[derive(Clone, Debug, PartialEq)]
pub enum MdBlock {
    Heading {
        level: u8,
        spans: Vec<MdSpan>,
    },
    Paragraph(Vec<MdSpan>),
    BlockQuote(Vec<MdBlock>),
    CodeBlock {
        lang: Option<String>,
        code: String,
        unclosed: bool,
    },
    List {
        ordered: bool,
        start: u64,
        items: Vec<MdListItem>,
    },
    Table {
        headers: Vec<Vec<MdSpan>>,
        rows: Vec<Vec<Vec<MdSpan>>>,
    },
    Rule,
}

pub type CopyCodeCallback =
    Arc<dyn Fn(String, String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type RunCodeCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type ToggleWrapCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type ResolveFileChipCallback = Arc<dyn Fn(&str) -> Option<String> + 'static>;

pub type OpenFileChipCallback = Arc<dyn Fn(String, &mut gpui::Window, &mut gpui::App) + 'static>;

pub type CodeBlockContextMenuCallback = Arc<
    dyn Fn(Option<String>, String, gpui::Point<gpui::Pixels>, &mut gpui::Window, &mut gpui::App)
        + 'static,
>;
