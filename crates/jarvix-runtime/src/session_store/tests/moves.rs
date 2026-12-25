use super::tempdir;
use crate::session_store::entry_exists;

#[test]
fn move_destination_probe_propagates_invalid_paths_and_counts_directories() {
    let dir = tempdir().unwrap();
    assert!(entry_exists(dir.path()).unwrap());
    assert!(!entry_exists(&dir.path().join("missing")).unwrap());
    let error = entry_exists(&dir.path().join("bad\0name")).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn child_listing_distinguishes_absence_from_an_unreadable_store() {
    let dir = tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    let store = super::SessionStore::new(sessions.clone(), dir.path().join("archive"));
    assert!(store.children("parent").unwrap().is_empty());
    std::fs::write(sessions, "file").unwrap();
    assert!(store.children("parent").is_err());
}

#[test]
fn archive_recovery_keeps_blank_lines_and_reports_the_physical_line_of_bad_records() {
    use std::fs;
    let dir = tempdir().unwrap();
    let sessions = dir.path().join("sessions");
    let archive = dir.path().join("archive");
    let store = super::SessionStore::new(sessions.clone(), archive.clone());
    let session = store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "mock",
    );
    session
        .push(super::Message::User(super::UserMessage::text("first")))
        .unwrap();
    let name = format!("{}.jsonl", session.id());
    let path = sessions.join(&name);
    let prefix = format!("{}  \n\n", fs::read_to_string(&path).unwrap());
    fs::write(&path, format!("{prefix}bad\n")).unwrap();
    assert!(
        matches!(store.open(session.id()), Err(super::SessionStoreError::InvalidFile{reason,..}) if reason.contains("line 5"))
    );
    fs::write(&path, format!("{prefix}{{")).unwrap();
    store.archive(session.id()).unwrap();
    let archived = archive.join(name);
    let text = fs::read_to_string(&archived).unwrap();
    assert!(text.starts_with(&prefix));
    let mut record: serde_json::Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    record["archived_at"] = "2020-01-01T00:00:00Z".into();
    store.mark_dirty(session.id()).unwrap();
    fs::write(archived, format!("{prefix}{record}\n")).unwrap();
    assert_eq!(
        store.list_archived_for_workspace(dir.path()).unwrap()[0]
            .archived_at
            .timestamp(),
        1577836800
    );
}
