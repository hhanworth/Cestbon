use super::*;
use cestbon_domain::{RECENT_SEARCH_LIMIT, RecentSearch, SearchScope};

pub(super) const SCHEMA: &str = "
CREATE TABLE recent_search (
    id INTEGER PRIMARY KEY,
    scope TEXT NOT NULL CHECK (scope IN ('catalog', 'library')),
    query TEXT NOT NULL CHECK (length(query) > 0),
    query_key TEXT NOT NULL,
    UNIQUE(scope, query_key)
);
INSERT INTO schema_migration(version) VALUES (5);
PRAGMA user_version=5;";

fn scope_name(scope: SearchScope) -> &'static str {
    match scope {
        SearchScope::Catalog => "catalog",
        SearchScope::Library => "library",
    }
}

impl Database {
    /// Saves a submitted term, moving duplicates to the front and retaining 20 in total.
    pub fn remember_search(&mut self, search: &RecentSearch) -> Result<()> {
        let err = |error| map_sqlite_error(self.path.as_deref(), error);
        let tx = self.connection.transaction().map_err(err)?;
        tx.execute(
            "INSERT OR REPLACE INTO recent_search(scope, query, query_key) VALUES (?1, ?2, ?3)",
            params![
                scope_name(search.scope()),
                search.query(),
                search.query().to_lowercase()
            ],
        )
        .map_err(err)?;
        tx.execute(
            "DELETE FROM recent_search WHERE id IN (SELECT id FROM recent_search ORDER BY id DESC LIMIT -1 OFFSET ?1)",
            [RECENT_SEARCH_LIMIT as i64],
        )
        .map_err(err)?;
        tx.commit().map_err(err)
    }

    /// Reads submitted terms in newest-first order without accessing a provider.
    pub fn recent_searches(&self) -> Result<Vec<RecentSearch>> {
        let mut statement = self
            .connection
            .prepare("SELECT scope, query FROM recent_search ORDER BY id DESC")
            .map_err(|e| self.map_sqlite(e))?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|e| self.map_sqlite(e))?;
        rows.map(|row| {
            let (scope, query) = row.map_err(|e| self.map_sqlite(e))?;
            let scope = match scope.as_str() {
                "catalog" => SearchScope::Catalog,
                "library" => SearchScope::Library,
                _ => {
                    return Err(Error::InvalidRecord {
                        message: "未知的最近搜索范围".into(),
                    });
                }
            };
            RecentSearch::new(scope, &query).map_err(|e| Error::InvalidRecord {
                message: e.to_string(),
            })
        })
        .collect()
    }

    /// Removes only the submitted terms belonging to the requested scope.
    pub fn clear_recent_searches(&mut self, scope: SearchScope) -> Result<()> {
        self.connection
            .execute(
                "DELETE FROM recent_search WHERE scope = ?1",
                [scope_name(scope)],
            )
            .map_err(|e| self.map_sqlite(e))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
