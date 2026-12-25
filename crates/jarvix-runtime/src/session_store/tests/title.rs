use super::*;
use jarvix_session::TitleSource;

#[test]
fn title_rewrites_preserve_record_bytes_and_session_order() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("sessions"), dir.path().join("archive"));
    let session = store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "mock",
    );
    session
        .push(Message::User(UserMessage::text("initial preview")))
        .unwrap();
    session.switch_model("changed").unwrap();
    let path = store.dir.join(format!("{}.jsonl", session.id()));
    let original = fs::read(&path).unwrap();
    let before = fs::metadata(&path).unwrap().modified().unwrap();
    let meta = store
        .write_title(session.id(), "Generated".into(), false)
        .unwrap();
    assert_eq!(meta.title_source, Some(TitleSource::Auto));
    let bytes = fs::read(&path).unwrap();
    assert_eq!(
        original.splitn(2, |b| *b == b'\n').nth(1),
        bytes.splitn(2, |b| *b == b'\n').nth(1)
    );
    assert_eq!(before, fs::metadata(&path).unwrap().modified().unwrap());
    assert_eq!(store.open(session.id()).unwrap().model(), "changed");
    let fork = store
        .create_fork(
            &session.meta().project_id,
            "mock",
            session.messages(),
            session.id().to_owned(),
        )
        .unwrap();
    assert_eq!(fork.meta().title, None);
    assert_eq!(fork.meta().title_source, None);
}

#[test]
fn title_replacement_serializes_with_appends_and_moves() {
    let dir = tempdir().unwrap();
    let store = SessionStore::new(dir.path().join("sessions"), dir.path().join("archive"));
    let session = store.create(
        &store.registry().resolve(dir.path()).unwrap().project.id,
        "mock",
    );
    session
        .push(Message::User(UserMessage::text("preview")))
        .unwrap();
    let id = session.id();
    thread::scope(|scope| {
        scope.spawn(|| {
            for n in 0..12 {
                session
                    .push(Message::User(UserMessage::text(format!("append {n}"))))
                    .unwrap();
            }
        });
        for n in 0..8 {
            store.write_title(id, format!("title {n}"), false).unwrap();
        }
    });
    thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..6 {
                store.archive(id).unwrap();
                store.restore(id).unwrap();
            }
        });
        for n in 0..8 {
            store
                .write_title(id, format!("revised {n}"), false)
                .unwrap();
        }
    });
    let restored = store.open(id).unwrap();
    assert_eq!(restored.messages(), session.messages());
    assert_eq!(restored.meta().title.as_deref(), Some("revised 7"));
    store.archive(id).unwrap();
    let summary = store
        .list_archived_for_workspace(dir.path())
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(summary.preview, "preview");
    assert_eq!(summary.title.as_deref(), Some("revised 7"));
    store.delete_archived(id).unwrap();
    assert!(store.write_title(id, "late".into(), false).is_err());
}
