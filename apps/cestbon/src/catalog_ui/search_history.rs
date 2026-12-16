use crate::AppWindow;
use cestbon_application::{ApplicationService, ApplicationSnapshot, LocalCommand};
use cestbon_domain::{RecentSearch, SearchHistoryError, SearchScope};
use slint::ComponentHandle;
use std::sync::Arc;

pub(super) struct HistoryPresentation {
    searches: Arc<[RecentSearch]>,
    scope: i32,
    error: Option<String>,
}

fn scope(value: i32) -> SearchScope {
    if value == 1 {
        SearchScope::Library
    } else {
        SearchScope::Catalog
    }
}

impl HistoryPresentation {
    pub fn wire(ui: &AppWindow, application: &ApplicationService) -> Self {
        let service = application.clone();
        let weak = ui.as_weak();
        ui.on_remember_search(move |query, source| {
            let result = match RecentSearch::new(scope(source), &query) {
                Ok(search) => service
                    .try_dispatch(LocalCommand::RememberSearch(search))
                    .map_err(|e| e.to_string()),
                Err(SearchHistoryError::Empty) => return,
                Err(error) => Err(error.to_string()),
            };
            if let Err(error) = result
                && let Some(ui) = weak.upgrade()
            {
                ui.set_search_history_error(error.into());
            }
        });
        let service = application.clone();
        let weak = ui.as_weak();
        ui.on_clear_recent_searches(move |source| {
            if let Err(error) =
                service.try_dispatch(LocalCommand::ClearRecentSearches(scope(source)))
                && let Some(ui) = weak.upgrade()
            {
                ui.set_search_history_error(error.to_string().into());
            }
        });
        Self {
            searches: Arc::default(),
            scope: -1,
            error: None,
        }
    }

    pub fn refresh(&mut self, ui: &AppWindow, snapshot: &ApplicationSnapshot) {
        let source = ui.get_search_scope();
        let changed = !Arc::ptr_eq(&self.searches, &snapshot.recent_searches);
        if self.scope != source || changed {
            ui.set_recent_search_queries(crate::library_ui::update_rows(
                ui.get_recent_search_queries(),
                snapshot
                    .recent_searches
                    .iter()
                    .filter(|entry| entry.scope() == scope(source))
                    .map(|entry| entry.query().into())
                    .collect(),
            ));
            self.searches = snapshot.recent_searches.clone();
            self.scope = source;
        }
        if self.error != snapshot.search_history_error || changed {
            ui.set_search_history_error(
                snapshot
                    .search_history_error
                    .as_deref()
                    .unwrap_or("")
                    .into(),
            );
            self.error.clone_from(&snapshot.search_history_error);
        }
    }
}
