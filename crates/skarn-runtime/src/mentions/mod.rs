//! Workspace-scoped `@` mention discovery, skill frontmatter parsing, and
//! bounded, path-confined context resolution for agent turns.

use skarn_protocol::ContextMentionDto;

mod fs_guard;
mod resolve;
mod search;
mod skills;
#[cfg(test)]
mod tests;

pub(crate) use self::resolve::resolve_context_mentions;
pub(crate) use self::search::search_mentions;
pub(crate) use self::skills::discover_skills;

pub(crate) const MAX_CONTEXT_MENTIONS: usize = 12;
pub(crate) const MAX_MENTION_ITEM_BYTES: usize = 24 * 1024;
pub(crate) const MAX_TOTAL_MENTION_BYTES: usize = 64 * 1024;
pub(crate) const DEFAULT_MENTION_LIMIT: usize = 60;
pub(crate) const MAX_MENTION_LIMIT: usize = 200;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ResolvedMentions {
    pub(crate) prompt_block: String,
    pub(crate) badges: Vec<ContextMentionDto>,
}
