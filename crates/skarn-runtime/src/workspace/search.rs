//! Lock-free interactive workspace search mapped to protocol DTOs.

use std::path::Path;

use skarn_protocol::{SearchHitDto, SearchQueryDto, SearchResultsDto, WorkspacePath};

use super::{
    errors::{search_error, WsResult},
    paths::workspace_relative_to,
};

/// Maximum number of search hits returned to the frontend.
const MAX_SEARCH_HITS: usize = 500;

/// Search `root` without holding the workspace mutex.
///
/// The desktop state calls this after it has issued the cancel for the
/// previous interactive search, so a long scan never blocks the command
/// thread's workspace lock or a newer search.
pub fn search_root(root: &Path, query: &SearchQueryDto) -> WsResult<SearchResultsDto> {
    let fs_query = skarn_fs::search::SearchQuery {
        pattern: query.query.clone(),
        case_sensitive: query.case_sensitive,
        whole_word: query.whole_word,
    };
    let hits = if query.use_regex {
        skarn_fs::search::search_in_files_regex_interactive(root, &fs_query)
    } else {
        skarn_fs::search::search_in_files_interactive(root, &fs_query)
    }
    .map_err(search_error)?;
    let mut mapped = Vec::new();
    for hit in hits.into_iter().take(MAX_SEARCH_HITS) {
        let Some(rel) = workspace_relative_to(root, &hit.path) else {
            continue;
        };
        let Ok(path) = WorkspacePath::new(&rel) else {
            continue;
        };
        let line = u32::try_from(hit.line_number).unwrap_or(u32::MAX);
        let column = hit
            .spans
            .first()
            .map(|span| u32::try_from(span.start.saturating_add(1)).unwrap_or(u32::MAX))
            .unwrap_or(1);
        mapped.push(SearchHitDto {
            path,
            line,
            column,
            preview: hit.line_text,
        });
    }
    Ok(SearchResultsDto {
        request_id: None,
        query: query.clone(),
        hits: mapped,
    })
}

#[cfg(test)]
impl super::Workspace {
    /// Search workspace files, literal or regular-expression per the query.
    /// The interactive entry points supersede the previous search on this
    /// root, so a new query never waits behind a stale monorepo scan.
    ///
    /// The desktop now scans through [`search_root`] off the workspace lock;
    /// this in-place entry point stays for the workspace tests.
    pub fn search(&self, query: &SearchQueryDto) -> WsResult<SearchResultsDto> {
        search_root(&self.root, query)
    }
}
