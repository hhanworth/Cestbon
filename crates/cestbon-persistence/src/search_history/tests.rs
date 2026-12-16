use super::*;

fn term(scope: SearchScope, query: &str) -> RecentSearch {
    RecentSearch::new(scope, query).unwrap()
}

#[test]
fn deduplicates_per_scope_and_limits_total_history_to_twenty() {
    let mut db = Database::open_in_memory().unwrap();
    for number in 0..25 {
        let scope = if number % 2 == 0 {
            SearchScope::Catalog
        } else {
            SearchScope::Library
        };
        db.remember_search(&term(scope, &format!("Term {number}")))
            .unwrap();
    }
    let entries = db.recent_searches().unwrap();
    assert_eq!(entries.len(), 20);
    assert_eq!(entries.first().unwrap().query(), "Term 24");
    assert_eq!(entries.last().unwrap().query(), "Term 5");
    db.remember_search(&term(SearchScope::Library, "  TERM 5  "))
        .unwrap();
    let entries = db.recent_searches().unwrap();
    assert_eq!(entries.len(), 20);
    assert_eq!(entries[0], term(SearchScope::Library, "TERM 5"));
    assert_eq!(entries[1].query(), "Term 24");
    db.remember_search(&term(SearchScope::Catalog, "TERM 5"))
        .unwrap();
    let entries = db.recent_searches().unwrap();
    assert_eq!(entries.len(), 20);
    assert_eq!(
        &entries[..2],
        &[
            term(SearchScope::Catalog, "TERM 5"),
            term(SearchScope::Library, "TERM 5")
        ]
    );
}

#[test]
fn clearing_one_scope_keeps_other_searches_and_playback_history() {
    let mut db = Database::open_in_memory().unwrap();
    let track = TrackId::new("local:history").unwrap();
    db.remember_track(&track).unwrap();
    db.remember_search(&term(SearchScope::Catalog, "花海"))
        .unwrap();
    let library = term(SearchScope::Library, "花海");
    db.remember_search(&library).unwrap();
    db.clear_recent_searches(SearchScope::Catalog).unwrap();
    db.clear_recent_searches(SearchScope::Catalog).unwrap();
    assert_eq!(db.recent_searches().unwrap(), [library]);
    assert_eq!(db.recent_tracks().unwrap(), [track]);
}

#[test]
fn migrates_version_four_and_preserves_existing_user_data() {
    let connection = Connection::open_in_memory().unwrap();
    connection.execute_batch(SCHEMA_SQL).unwrap();
    connection.execute_batch(PLAYLIST_SCHEMA_SQL).unwrap();
    connection.execute_batch(listening::SCHEMA).unwrap();
    connection.execute_batch(listening::DISPLAY_SCHEMA).unwrap();
    connection
        .execute(
            "INSERT INTO recent_track(track_identity) VALUES ('local:kept')",
            [],
        )
        .unwrap();
    let mut db = Database::initialize(connection, None).unwrap();
    assert_eq!(db.schema_version().unwrap(), 5);
    assert!(db.recent_searches().unwrap().is_empty());
    assert_eq!(
        db.recent_tracks().unwrap(),
        [TrackId::new("local:kept").unwrap()]
    );
    db.remember_search(&term(SearchScope::Catalog, "新搜索"))
        .unwrap();
    assert_eq!(
        db.recent_searches().unwrap(),
        [term(SearchScope::Catalog, "新搜索")]
    );
}

#[test]
fn failed_insert_rolls_back_deduplication_and_eviction() {
    let mut db = Database::open_in_memory().unwrap();
    let original = term(SearchScope::Catalog, "Enya");
    db.remember_search(&original).unwrap();
    db.connection.execute_batch("CREATE TRIGGER reject_search BEFORE INSERT ON recent_search BEGIN SELECT RAISE(ABORT, 'fixture write failure'); END;").unwrap();
    assert!(
        db.remember_search(&term(SearchScope::Catalog, "ENYA"))
            .is_err()
    );
    assert_eq!(db.recent_searches().unwrap(), [original]);
}
