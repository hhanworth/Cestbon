//! Explicitly submitted search terms, independent of catalog availability.

/// Maximum number of saved searches across all scopes.
pub const RECENT_SEARCH_LIMIT: usize = 20;

/// Search source retained with each submitted term.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchScope {
    /// Remote music catalog.
    Catalog,
    /// Locally available library metadata.
    Library,
}

/// A trimmed, nonempty query submitted by the user.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RecentSearch {
    scope: SearchScope,
    query: String,
}

impl RecentSearch {
    /// Accepts at most 4096 UTF-8 bytes, matching the catalog input bound.
    pub fn new(scope: SearchScope, query: &str) -> Result<Self, SearchHistoryError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(SearchHistoryError::Empty);
        }
        if query.len() > 4096 {
            return Err(SearchHistoryError::TooLong);
        }
        Ok(Self {
            scope,
            query: query.to_owned(),
        })
    }

    /// Source in which the term was submitted.
    pub fn scope(&self) -> SearchScope {
        self.scope
    }

    /// Display spelling from the most recent submission.
    pub fn query(&self) -> &str {
        &self.query
    }
}

/// Invalid search history input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchHistoryError {
    /// An empty query is not a search history entry.
    Empty,
    /// Query exceeds the supported input size.
    TooLong,
}

impl std::fmt::Display for SearchHistoryError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "搜索关键词为空",
            Self::TooLong => "搜索关键词过长，无法保存最近搜索",
        })
    }
}

impl std::error::Error for SearchHistoryError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_terms_trim_whitespace_and_reject_empty_or_oversized_input() {
        let entry = RecentSearch::new(SearchScope::Library, "  花海 Enya\n").unwrap();
        assert_eq!(entry.query(), "花海 Enya");
        assert_eq!(entry.scope(), SearchScope::Library);
        assert_eq!(
            RecentSearch::new(SearchScope::Catalog, " \n"),
            Err(SearchHistoryError::Empty)
        );
        assert!(RecentSearch::new(SearchScope::Catalog, &"a".repeat(4096)).is_ok());
        assert_eq!(
            RecentSearch::new(SearchScope::Catalog, &"海".repeat(1366)),
            Err(SearchHistoryError::TooLong)
        );
    }
}
