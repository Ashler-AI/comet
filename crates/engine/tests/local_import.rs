//! One-time local→synced profile import: correctness, chat2 lineage of
//! imported docs, journal carry-over, idempotence, and the uploads read-root
//! marker.

use std::sync::Arc;

use zeron_doc::{MessagePart, MessageRole, SessionDoc, SessionMessageEntry};

use zeron_engine::local_import::{ImportEvent, marker_grants_read_root};
use zeron_engine::run_journal::journal_paths;
use zeron_engine::{EngineCore, EngineProfile, HarnessId, default_registry};

fn assemble(profile: EngineProfile) -> EngineCore {
    EngineCore::assemble_with_profile(profile, Arc::new(default_registry()), HarnessId::Mock, None)
        .expect("assemble profile")
}

/// Seed a local profile with a space, two chats (one with a doc + journal,
/// one row-only), exactly as a local-first stretch leaves them on disk.
async fn seed_local(data_dir: &std::path::Path) -> (String, String, String) {
    let local = assemble(EngineProfile::local(data_dir).expect("local profile"));
    let device = local.device_id.clone();

    local
        .workspace
        .create_space(
            "space-1",
            &device,
            "/tmp/proj",
            Some("Project".into()),
            false,
        )
        .expect("create space");
    local
        .workspace
        .create_chat("chat-doc", Some("space-1"), None, None, None)
        .expect("create chat with doc");
    local
        .workspace
        .rename_chat("chat-doc", "Fix the flaky test")
        .expect("title");
    local
        .workspace
        .create_chat("chat-bare", Some("space-1"), None, None, None)
        .expect("create bare chat");

    // A real transcript doc, saved the way the local runtime saves it.
    let doc = SessionDoc::init("chat-doc").expect("init doc");
    doc.push_message(&SessionMessageEntry {
        id: "m1".into(),
        role: MessageRole::User,
        parts: vec![MessagePart::Text {
            id: "t1".into(),
            text: "hello from local mode".into(),
        }],
        created_at: 1_700_000_000_000,
        device_id: device.clone(),
        status: None,
        continuation_of: None,
        duration_ms: None,
    })
    .expect("push message");
    let bytes = doc.export_snapshot().expect("snapshot");
    let store = zeron_sync::DocsStore::open(data_dir.join("profiles").join("local"))
        .expect("open local store");
    store
        .save_snapshot_with_cursor("chat-doc", &bytes, 0, 2)
        .expect("save doc");
    drop(store);

    // Journal + resume budget as a run leaves them.
    let journals = data_dir.join("profiles").join("local").join("journals");
    std::fs::create_dir_all(&journals).expect("journals dir");
    let (journal, resume) = journal_paths(&journals, "chat-doc");
    std::fs::write(&journal, "{\"seq\":1,\"event\":{}}\n").expect("journal");
    std::fs::write(&resume, "1").expect("resume");

    // A committed attachment under the local uploads root.
    let uploads = data_dir.join("profiles").join("local").join("uploads");
    std::fs::create_dir_all(&uploads).expect("uploads dir");
    std::fs::write(uploads.join("ab12cd34-shot.png"), b"png").expect("attachment");

    local.shutdown().await;
    (device, "chat-doc".into(), "chat-bare".into())
}

fn run_import(core: &EngineCore) -> Vec<ImportEvent> {
    let importer = core.local_import.clone().expect("synced runtime importer");
    let mut events = Vec::new();
    importer.run(|event| events.push(event)).expect("import");
    events
}

fn summary(events: &[ImportEvent]) -> (usize, usize, usize, usize) {
    match events.last().expect("summary event") {
        ImportEvent::Summary {
            imported_chats,
            imported_spaces,
            skipped_chats,
            skipped_spaces,
            errors,
            ..
        } => {
            assert!(errors.is_empty(), "import errors: {errors:?}");
            (
                *imported_chats,
                *imported_spaces,
                *skipped_chats,
                *skipped_spaces,
            )
        }
        other => panic!("last event must be a summary, got {other:?}"),
    }
}

#[tokio::test]
async fn local_work_imports_into_synced_profile_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_device, chat_doc, chat_bare) = seed_local(dir.path()).await;

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));

    let status = synced
        .local_import
        .as_ref()
        .expect("importer")
        .status()
        .expect("status");
    assert_eq!(status.available_chats, 2);
    assert_eq!(status.available_spaces, 1);
    assert!(!status.imported_before);

    let events = run_import(&synced);
    let (imported_chats, imported_spaces, skipped_chats, skipped_spaces) = summary(&events);
    assert_eq!((imported_chats, imported_spaces), (2, 1));
    assert_eq!((skipped_chats, skipped_spaces), (0, 0));

    // Rows landed with chat2 lineage and their content intact.
    let row = synced
        .workspace
        .chat(&chat_doc)
        .expect("read chat")
        .expect("imported chat row");
    assert_eq!(row.title.as_deref(), Some("Fix the flaky test"));
    assert_eq!(row.room_gen, Some(2), "imported chats must be chat2-born");
    assert_eq!(row.space_id.as_deref(), Some("space-1"));
    assert!(
        synced
            .workspace
            .chat(&chat_bare)
            .expect("read bare")
            .is_some(),
        "row-only chats import too"
    );
    assert!(
        synced
            .workspace
            .space("space-1")
            .expect("read space")
            .is_some()
    );

    // Doc bytes present in the synced store in born-chat2 shape (cursor 0,
    // epoch 2) — the shape DocHost pushes from VV zero on first room join.
    let store = zeron_sync::DocsStore::open(dir.path().join("orgs").join("org1").join("user1"))
        .expect("open synced store");
    let (bytes, cursor, epoch) = store
        .load_snapshot_with_cursor(&chat_doc)
        .expect("load")
        .expect("imported doc row");
    assert_eq!((cursor, epoch), (0, 2));
    let source_store = zeron_sync::DocsStore::open(dir.path().join("profiles").join("local"))
        .expect("open source store");
    assert_eq!(
        source_store
            .load_snapshot(&chat_doc)
            .expect("source load")
            .expect("source doc bytes"),
        bytes,
        "imported doc bytes are a verbatim copy of the local snapshot"
    );
    drop((store, source_store));

    // Journal + resume budget carried over.
    let (journal, resume) = journal_paths(
        &dir.path()
            .join("orgs")
            .join("org1")
            .join("user1")
            .join("journals"),
        &chat_doc,
    );
    assert!(journal.is_file(), "journal copied");
    assert!(resume.is_file(), "resume budget copied");

    // Marker recorded, and it grants the local uploads root read-only.
    let granted = marker_grants_read_root(dir.path(), "org1", "user1")
        .expect("marker grants local uploads root");
    assert_eq!(
        granted,
        dir.path().join("profiles").join("local").join("uploads")
    );
    assert!(
        marker_grants_read_root(dir.path(), "org1", "other-user").is_none(),
        "grants are per (org, user)"
    );

    // Second run: structural idempotence — everything is skipped.
    let status = synced
        .local_import
        .as_ref()
        .expect("importer")
        .status()
        .expect("status");
    assert_eq!(status.available_chats, 0);
    assert!(status.imported_before);
    let events = run_import(&synced);
    let (imported_chats, imported_spaces, skipped_chats, skipped_spaces) = summary(&events);
    assert_eq!((imported_chats, imported_spaces), (0, 0));
    assert_eq!((skipped_chats, skipped_spaces), (2, 1));

    synced.shutdown().await;
}

#[tokio::test]
async fn import_without_local_profile_is_a_clean_no_op() {
    let dir = tempfile::tempdir().expect("tempdir");
    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));

    let status = synced
        .local_import
        .as_ref()
        .expect("importer")
        .status()
        .expect("status");
    assert_eq!((status.available_chats, status.available_spaces), (0, 0));

    let events = run_import(&synced);
    let (imported_chats, imported_spaces, ..) = summary(&events);
    assert_eq!((imported_chats, imported_spaces), (0, 0));

    synced.shutdown().await;
}

/// Read the summary WITHOUT asserting a clean run (the failure-injection tests
/// need the errors).
fn raw_summary(events: &[ImportEvent]) -> (usize, usize, Vec<String>) {
    match events.last().expect("summary event") {
        ImportEvent::Summary {
            imported_chats,
            skipped_chats,
            errors,
            ..
        } => (*imported_chats, *skipped_chats, errors.clone()),
        other => panic!("last event must be a summary, got {other:?}"),
    }
}

#[tokio::test]
async fn per_item_failures_surface_in_the_summary_and_leave_the_row_retryable() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (_device, chat_doc, chat_bare) = seed_local(dir.path()).await;

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));

    // Injected failure: the target journals DIRECTORY is replaced by a file,
    // so the journal copy fails for the one chat that has a journal
    // (chat-doc); the journal-less chat-bare is untouched.
    let target_journals = dir
        .path()
        .join("orgs")
        .join("org1")
        .join("user1")
        .join("journals");
    std::fs::remove_dir_all(&target_journals).expect("clear journals dir");
    std::fs::write(&target_journals, b"obstruction").expect("plant journals obstruction");

    let events = run_import(&synced);
    let (imported, _skipped, errors) = raw_summary(&events);
    assert_eq!(imported, 1, "the healthy chat still imports");
    assert_eq!(
        errors.len(),
        1,
        "the failure is reported, not swallowed: {errors:?}"
    );
    assert!(errors[0].contains(&chat_doc), "{errors:?}");

    // The failed chat's ROW must not exist — structural idempotence makes the
    // retry pick it up again instead of skipping a half-imported chat.
    assert!(
        synced
            .workspace
            .chat(&chat_doc)
            .expect("read chat")
            .is_none(),
        "failed chat must stay pending for retry"
    );
    assert!(
        synced
            .workspace
            .chat(&chat_bare)
            .expect("read chat")
            .is_some()
    );

    // Retry after clearing the obstruction: only the failed chat imports.
    std::fs::remove_file(&target_journals).expect("clear obstruction");
    let events = run_import(&synced);
    let (imported, skipped, errors) = raw_summary(&events);
    assert!(errors.is_empty(), "retry is clean: {errors:?}");
    assert_eq!((imported, skipped), (1, 1));

    synced.shutdown().await;
}

#[tokio::test]
async fn corrupt_marker_is_moved_aside_not_clobbered() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (..) = seed_local(dir.path()).await;

    std::fs::write(dir.path().join("local-import.json"), b"{ not json").expect("plant corrupt");

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    let events = run_import(&synced);
    let (_, _, errors) = raw_summary(&events);
    assert!(
        errors.is_empty(),
        "a corrupt OLD marker fails nothing: {errors:?}"
    );

    // Evidence preserved, fresh marker valid, grant re-armed.
    assert!(
        dir.path().join("local-import.json.corrupt").is_file(),
        "corrupt bytes moved aside"
    );
    assert!(
        marker_grants_read_root(dir.path(), "org1", "user1").is_some(),
        "rebuilt marker grants the uploads root"
    );
    synced.shutdown().await;
}

#[tokio::test]
async fn marker_persistence_failure_is_an_import_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (..) = seed_local(dir.path()).await;

    // The marker path itself is a directory: the atomic rename must fail and
    // the failure must reach the summary — a grant that only lives in memory
    // breaks imported attachments on the next restart.
    std::fs::create_dir_all(dir.path().join("local-import.json")).expect("plant marker dir");

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    let events = run_import(&synced);
    let (imported, _, errors) = raw_summary(&events);
    assert_eq!(imported, 2, "data still imports");
    assert!(
        errors.iter().any(|e| e.contains("import marker")),
        "marker failure must be reported: {errors:?}"
    );
    synced.shutdown().await;
}

#[tokio::test]
async fn spaces_only_profile_imports_its_spaces() {
    let dir = tempfile::tempdir().expect("tempdir");
    let local = assemble(EngineProfile::local(dir.path()).expect("local profile"));
    let device = local.device_id.clone();
    local
        .workspace
        .create_space(
            "space-only",
            &device,
            "/tmp/proj",
            Some("Project".into()),
            false,
        )
        .expect("create space");
    local.shutdown().await;
    drop(local);

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    let status = synced
        .local_import
        .as_ref()
        .expect("importer")
        .status()
        .expect("status");
    assert_eq!((status.available_chats, status.available_spaces), (0, 1));

    let events = run_import(&synced);
    match events.last().expect("summary") {
        ImportEvent::Summary {
            imported_spaces,
            errors,
            ..
        } => {
            assert!(errors.is_empty(), "{errors:?}");
            assert_eq!(*imported_spaces, 1);
        }
        other => panic!("expected summary, got {other:?}"),
    }
    assert!(
        synced
            .workspace
            .space("space-only")
            .expect("read space")
            .is_some()
    );
    synced.shutdown().await;
}

#[tokio::test]
async fn marker_keeps_one_entry_per_account() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (..) = seed_local(dir.path()).await;

    let first = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    run_import(&first);
    first.shutdown().await;
    drop(first);

    // A second account on the same device imports too; its marker entry must
    // not erase the first account's grant.
    let second = assemble(EngineProfile::synced(dir.path(), "org2", "user2"));
    run_import(&second);
    second.shutdown().await;

    assert!(marker_grants_read_root(dir.path(), "org1", "user1").is_some());
    assert!(marker_grants_read_root(dir.path(), "org2", "user2").is_some());
}

#[tokio::test]
async fn later_local_work_imports_as_a_delta() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (device, ..) = seed_local(dir.path()).await;

    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    let events = run_import(&synced);
    assert_eq!(summary(&events).0, 2);
    synced.shutdown().await;
    drop(synced);

    // A later signed-out stretch creates one more local chat…
    let local = assemble(EngineProfile::local(dir.path()).expect("local profile"));
    local
        .workspace
        .create_chat("chat-later", None, Some(&device), None, Some("/tmp".into()))
        .expect("create later chat");
    local.shutdown().await;
    drop(local);

    // …and signing back in imports exactly that delta.
    let synced = assemble(EngineProfile::synced(dir.path(), "org1", "user1"));
    let status = synced
        .local_import
        .as_ref()
        .expect("importer")
        .status()
        .expect("status");
    assert_eq!(status.available_chats, 1);
    assert!(status.imported_before);
    let events = run_import(&synced);
    let (imported_chats, _, skipped_chats, _) = summary(&events);
    assert_eq!(imported_chats, 1);
    assert_eq!(skipped_chats, 2);
    synced.shutdown().await;
}

/// A row as Crew's registry holds another host's (a devbox, a sandbox).
fn foreign_chat(id: &str, device: &str, space: Option<&str>) -> zeron_proto::Chat {
    serde_json::from_value(serde_json::json!({
        "id": id, "deviceId": device, "title": id, "archived": true, "cwd": "/home/dev/repo",
        "branch": null, "checkoutId": "their-checkout", "config": null,
        "lastMessagePreview": null, "lastMessageAt": null,
        "createdAt": "2026-11-01T00:00:00Z", "spaceId": space,
    }))
    .expect("chat row")
}

fn transcript(doc_id: &str, text: &str) -> Vec<u8> {
    let doc = SessionDoc::init(doc_id).expect("init doc");
    doc.push_message(&SessionMessageEntry {
        id: format!("{doc_id}-m1"),
        role: MessageRole::User,
        parts: vec![MessagePart::Text { id: "t1".into(), text: text.into() }],
        created_at: 1_700_000_000_000,
        device_id: "crew".into(),
        status: None,
        continuation_of: None,
        duration_ms: None,
    })
    .expect("push message");
    doc.export_snapshot().expect("snapshot")
}

fn copy_tree(from: &std::path::Path, to: &std::path::Path) {
    std::fs::create_dir_all(to).expect("mkdir");
    for entry in std::fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("type").is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy");
        }
    }
}

/// Crew: a copy of a Crew profile from this Mac, where Crew ran as another
/// device. Its chats and projects become this device's (onto the project
/// this device has at the same folder), another host's chat comes along as
/// history only with its transcript, a chat whose project is gone keeps
/// none (or this device's orphan sweep would delete it), subagent
/// transcripts follow their chat, and Crew's upload paths read from the copy.
#[tokio::test]
async fn a_crew_profile_copy_imports_onto_this_device() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crew_dir = dir.path().join("crew");
    let crew = assemble(EngineProfile::local(&crew_dir).expect("crew profile"));
    let crew_device = crew.device_id.clone();
    let ws = &crew.workspace;
    ws.create_space("crew-shared", &crew_device, "/tmp/shared", None, true).expect("space");
    ws.create_space("crew-own", &crew_device, "/tmp/crew-only", None, false).expect("space");
    ws.create_chat("chat-shared", Some("crew-shared"), None, None, Some("/tmp/shared".into())).expect("chat");
    ws.create_chat("chat-own", Some("crew-own"), None, None, None).expect("chat");
    ws.import_chat_row(&foreign_chat("chat-lost-project", &crew_device, Some("crew-deleted"))).expect("row");
    ws.import_space_row(
        &serde_json::from_value(serde_json::json!({
            "id": "devbox-space", "deviceId": "devbox-1", "path": "/home/dev/repo",
            "createdAt": "2026-11-01T00:00:00Z",
        }))
        .expect("space row"),
    )
    .expect("devbox space");
    ws.import_chat_row(&foreign_chat("chat-devbox", "devbox-1", Some("devbox-space"))).expect("row");
    ws.import_chat_row(&foreign_chat("chat-sandbox", "sandbox-1", None)).expect("row");
    let crew_root = crew_dir.join("profiles").join("local");
    let store = zeron_sync::DocsStore::open(&crew_root).expect("crew store");
    for (doc_id, text) in [
        ("chat-shared", "from Crew"),
        ("chat-shared--sub--t1", "a subagent"),
        ("chat-devbox", "on the devbox"),
    ] {
        store.save_snapshot_with_cursor(doc_id, &transcript(doc_id, text), 41, 2).expect("save doc");
    }
    drop(store);
    std::fs::create_dir_all(crew_root.join("uploads")).expect("uploads");
    std::fs::write(crew_root.join("uploads/ab12cd34-shot.png"), b"crew png").expect("attachment");
    crew.shutdown().await;

    // The copy, as `scripts/crew/import-crew-profile.mjs snapshot` makes it.
    let zgx_dir = dir.path().join("zgx");
    let copy = zgx_dir.join("imports").join("crew-staging");
    copy_tree(&crew_root, &copy);
    std::fs::write(
        copy.join("crew-source.json"),
        serde_json::to_vec(&serde_json::json!({
            "deviceId": crew_device, "uploadsRoot": crew_root.join("uploads"),
        }))
        .expect("json"),
    )
    .expect("crew-source.json");

    let synced = assemble(EngineProfile::synced(&zgx_dir, "org1", "user1"));
    let here = synced.device_id.clone();
    assert_ne!(here, crew_device);
    synced.workspace.create_space("mine-shared", &here, "/tmp/shared", None, true).expect("space");
    let importer = synced.local_import.clone().expect("importer");
    assert!(importer.for_crew(&crew_root).is_err(), "a copy must be in the data dir's imports/");

    let importer = importer.for_crew(&copy).expect("crew importer");
    let status = importer.status().expect("status");
    assert_eq!((status.available_chats, status.available_spaces), (4, 2));
    assert!(!status.imported_before);
    let mut events = Vec::new();
    importer.run(|event| events.push(event)).expect("import");
    assert_eq!(summary(&events), (4, 2, 1, 1));

    let chat = |id: &str| synced.workspace.chat(id).expect("read chat");
    let shared = chat("chat-shared").expect("chat-shared");
    assert_eq!(shared.device_id, here);
    assert_eq!(shared.space_id.as_deref(), Some("mine-shared"), "onto this device's project");
    assert_eq!(shared.room_gen, Some(2));
    let own = chat("chat-own").expect("chat-own");
    assert_eq!((own.device_id.as_str(), own.space_id.as_deref()), (here.as_str(), Some("crew-own")));
    let space = synced.workspace.space("crew-own").expect("read space").expect("crew-own");
    assert_eq!((space.device_id.as_str(), space.git_checked_at), (here.as_str(), None));
    assert!(synced.workspace.space("crew-shared").expect("read").is_none(), "no second project");
    let lost = chat("chat-lost-project").expect("chat-lost-project");
    assert_eq!((lost.device_id.as_str(), lost.space_id.as_deref(), lost.checkout_id.as_deref()), (here.as_str(), None, None));
    let devbox = chat("chat-devbox").expect("chat-devbox");
    assert_eq!((devbox.device_id.as_str(), devbox.space_id.as_deref()), ("devbox-1", Some("devbox-space")));
    assert_eq!(synced.workspace.space("devbox-space").expect("read").expect("devbox space").device_id, "devbox-1");
    assert!(chat("chat-sandbox").is_none(), "another host's chat without its transcript stays behind");

    let target = zeron_sync::DocsStore::open(zgx_dir.join("orgs").join("org1").join("user1")).expect("store");
    for doc_id in ["chat-shared", "chat-shared--sub--t1", "chat-devbox"] {
        let (_, cursor, epoch) = target.load_snapshot_with_cursor(doc_id).expect("load").expect(doc_id);
        assert_eq!((cursor, epoch), (0, 2), "{doc_id} is born chat2 here");
    }
    drop(target);
    let journals = zgx_dir.join("orgs").join("org1").join("user1").join("journals");
    assert!(!journal_paths(&journals, "chat-shared").0.exists(), "Crew's journals stay behind");

    // Crew's upload path reads from the copy, now and after a restart.
    let named = crew_root.join("uploads/ab12cd34-shot.png");
    std::fs::write(&named, b"changed after the copy").expect("crew keeps working");
    let read = |core: &EngineCore| {
        let chunk = core.uploads.read_chunk(named.to_str().unwrap(), 0, &[]).expect("read attachment");
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.decode(chunk.data).expect("base64")
    };
    assert_eq!(read(&synced), b"crew png");
    assert_eq!(
        zeron_engine::local_import::marker_crew_uploads(&zgx_dir, "org1", "user1"),
        vec![(crew_root.join("uploads"), std::fs::canonicalize(&copy).unwrap().join("uploads"))]
    );
    assert!(marker_grants_read_root(&zgx_dir, "org1", "user1").is_none(), "not a local-profile import");

    // Again: nothing more to bring, and it's on record.
    let status = importer.status().expect("status");
    assert_eq!((status.available_chats, status.available_spaces, status.imported_before), (0, 0, true));
    let mut events = Vec::new();
    importer.run(|event| events.push(event)).expect("import again");
    assert_eq!(summary(&events), (0, 0, 5, 3));
    synced.shutdown().await;
    drop((importer, synced)); // the data dir's lock

    let again = assemble(EngineProfile::synced(&zgx_dir, "org1", "user1"));
    assert_eq!(read(&again), b"crew png");
    again.shutdown().await;
}

/// One more message on a Crew chat's transcript, as Crew would add it.
fn add_message(store: &zeron_sync::DocsStore, doc_id: &str, text: &str) {
    let bytes = store.load_snapshot(doc_id).expect("load").expect("doc");
    let raw = loro::LoroDoc::new();
    raw.import(&bytes).expect("import");
    let doc = SessionDoc::from_doc(raw);
    doc.push_message(&SessionMessageEntry {
        id: format!("{doc_id}-{text}"),
        role: MessageRole::Assistant,
        parts: vec![MessagePart::Text { id: "t".into(), text: text.into() }],
        created_at: 1_700_000_100_000,
        device_id: "crew".into(),
        status: None,
        continuation_of: None,
        duration_ms: None,
    })
    .expect("push message");
    store.save_snapshot_with_cursor(doc_id, &doc.export_snapshot().expect("snapshot"), 42, 2).expect("save");
}

/// A copy of `crew_root` under `zgx_dir`'s imports, as the script makes it.
fn crew_copy(crew_root: &std::path::Path, crew_device: &str, zgx_dir: &std::path::Path, name: &str) -> std::path::PathBuf {
    let copy = zgx_dir.join("imports").join(name);
    copy_tree(crew_root, &copy);
    std::fs::write(
        copy.join("crew-source.json"),
        serde_json::to_vec(&serde_json::json!({ "deviceId": crew_device, "uploadsRoot": crew_root.join("uploads") }))
            .expect("json"),
    )
    .expect("crew-source.json");
    copy
}

/// Crew: Crew kept being used after a first copy came over. A later copy
/// brings the chats made since, and a chat already here takes exactly the
/// messages Crew added, queued in its chat outbox for the doc host to apply
/// and push, its row taking Crew's new title; run again, it adds nothing; a
/// chat open here is left for another run.
#[tokio::test]
async fn a_later_crew_copy_refreshes_what_an_earlier_one_brought() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crew_dir = dir.path().join("crew");
    let crew_root = crew_dir.join("profiles").join("local");
    let zgx_dir = dir.path().join("zgx");
    let crew_device;
    {
        let crew = assemble(EngineProfile::local(&crew_dir).expect("crew profile"));
        crew_device = crew.device_id.clone();
        crew.workspace.create_space("crew-p", &crew_device, "/tmp/p", None, false).expect("space");
        for id in ["chat-a", "chat-open"] {
            crew.workspace.create_chat(id, Some("crew-p"), None, None, None).expect("chat");
        }
        let store = zeron_sync::DocsStore::open(&crew_root).expect("crew store");
        for id in ["chat-a", "chat-open"] {
            store.save_snapshot_with_cursor(id, &transcript(id, "first"), 7, 2).expect("save");
        }
        drop(store);
        crew.shutdown().await;
    }
    let first = crew_copy(&crew_root, &crew_device, &zgx_dir, "crew-1");
    let synced = assemble(EngineProfile::synced(&zgx_dir, "org1", "user1"));
    let run = |copy: &std::path::Path| {
        let importer = synced.local_import.clone().expect("importer").for_crew(copy).expect("crew importer");
        let mut events = Vec::new();
        importer.run(|event| events.push(event)).expect("import");
        match events.pop().expect("summary") {
            ImportEvent::Summary { imported_chats, refreshed_chats, refresh_deferred, errors, .. } => {
                assert!(errors.is_empty(), "{errors:?}");
                (imported_chats, refreshed_chats, refresh_deferred)
            }
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(run(&first), (2, 0, 0));

    // Crew goes on: a reply, a rename, a new chat; and "chat-open" is open here.
    {
        let crew = assemble(EngineProfile::local(&crew_dir).expect("crew profile"));
        crew.workspace.rename_chat("chat-a", "Renamed in Crew").expect("rename");
        crew.workspace.create_chat("chat-later", Some("crew-p"), None, None, None).expect("chat");
        let store = zeron_sync::DocsStore::open(&crew_root).expect("crew store");
        add_message(&store, "chat-a", "later");
        add_message(&store, "chat-open", "later");
        store.save_snapshot_with_cursor("chat-later", &transcript("chat-later", "new"), 1, 2).expect("save");
        drop(store);
        crew.shutdown().await;
    }
    let _open = synced.doc_host.open("chat-open").expect("open");
    let second = crew_copy(&crew_root, &crew_device, &zgx_dir, "crew-2");
    assert_eq!(run(&second), (1, 1, 1));

    let row = synced.workspace.chat("chat-a").expect("read").expect("chat-a");
    assert_eq!(row.title.as_deref(), Some("Renamed in Crew"));
    assert_eq!((row.device_id.as_str(), row.space_id.as_deref()), (synced.device_id.as_str(), Some("crew-p")));
    let target = zeron_sync::DocsStore::open(zgx_dir.join("orgs").join("org1").join("user1")).expect("store");
    let pending = target.pending_chat_updates("chat-a").expect("outbox");
    assert_eq!(pending.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["crew-refresh:crew-2:chat-a"]);
    let raw = loro::LoroDoc::new();
    raw.import(&target.load_snapshot("chat-a").expect("load").expect("doc")).expect("import");
    raw.import(&pending[0].1).expect("delta");
    let texts: Vec<String> = SessionDoc::from_doc(raw)
        .read_entries()
        .expect("entries")
        .iter()
        .flat_map(|e| e.parts.iter().filter_map(|p| match p { MessagePart::Text { text, .. } => Some(text.clone()), _ => None }))
        .collect();
    assert_eq!(texts, ["first", "later"], "this device's transcript and Crew's reply, once each");
    assert!(target.pending_chat_updates("chat-open").expect("outbox").is_empty(), "an open chat is left");
    drop(target);

    // The same copy again: nothing more.
    assert_eq!(run(&second), (0, 0, 1));
    drop(_open);
    synced.shutdown().await;
}

/// Crew: a devbox's own zgx engine imports its Crew's copy (docs/crew/
/// crew-devboxes.md). The devbox's chats came earlier as history, with the
/// Mac's copy; now they and their project move onto this engine, even with
/// transcripts that haven't changed. Only the chats the owner's rule takes
/// come: made before the move, and not archived.
#[tokio::test]
async fn a_devbox_s_own_copy_moves_its_chats_and_takes_only_those_in_use() {
    let dir = tempfile::tempdir().expect("tempdir");
    let crew_dir = dir.path().join("crew");
    let crew_root = crew_dir.join("profiles").join("local");
    let zgx_dir = dir.path().join("zgx");
    let devbox;
    {
        // The devbox's Crew: a project, a chat in use, an archived one, and
        // one made after the move.
        let crew = assemble(EngineProfile::local(&crew_dir).expect("crew profile"));
        devbox = crew.device_id.clone();
        crew.workspace.create_space("devbox-p", &devbox, "/home/user/repo", None, true).expect("space");
        crew.workspace.create_chat("chat-in-use", Some("devbox-p"), None, None, None).expect("chat");
        crew.workspace.import_chat_row(&foreign_chat("chat-archived", &devbox, Some("devbox-p"))).expect("row");
        let mut later = foreign_chat("chat-later", &devbox, Some("devbox-p"));
        later.archived = false;
        later.created_at = "2031-01-01T00:00:00Z".parse().expect("time");
        crew.workspace.import_chat_row(&later).expect("row");
        // The Mac's chat, whose transcript this Crew holds too.
        let mut mac = foreign_chat("chat-mac", "crew-mac", None);
        mac.archived = false;
        crew.workspace.import_chat_row(&mac).expect("row");
        let store = zeron_sync::DocsStore::open(&crew_root).expect("crew store");
        for id in ["chat-in-use", "chat-archived", "chat-later", "chat-mac"] {
            store.save_snapshot_with_cursor(id, &transcript(id, "on the devbox"), 3, 2).expect("save");
        }
        drop(store);
        crew.shutdown().await;
    }
    let synced = assemble(EngineProfile::synced(&zgx_dir, "org1", "user1"));
    let here = synced.device_id.clone();
    let selection = zeron_engine::local_import::CrewSelection {
        created_before: Some("2030-01-01T00:00:00Z".parse().expect("time")),
        skip_archived: true,
    };
    let run = |copy: &std::path::Path| {
        let importer = synced.local_import.clone().expect("importer").for_crew(copy).expect("crew importer").selecting(selection.clone());
        let mut events = Vec::new();
        importer.run(|event| events.push(event)).expect("import");
        match events.pop().expect("summary") {
            ImportEvent::Summary { imported_chats, refreshed_chats, errors, .. } => {
                assert!(errors.is_empty(), "{errors:?}");
                (imported_chats, refreshed_chats)
            }
            other => panic!("{other:?}"),
        }
    };

    // The Mac's copy (Crew ran as another device there): history, on the
    // devbox; the Mac's own chat moves to the Mac's engine, here "mac-zgx".
    let from_mac = crew_copy(&crew_root, "crew-mac", &zgx_dir, "from-mac");
    assert_eq!(run(&from_mac), (2, 0));
    let mut mac = synced.workspace.chat("chat-mac").expect("read").expect("moved");
    mac.device_id = "mac-zgx".into();
    synced.workspace.import_chat_row(&mac).expect("on the Mac's engine");
    let row = synced.workspace.chat("chat-in-use").expect("read").expect("history");
    assert_eq!(row.device_id, devbox);
    assert_eq!(synced.workspace.space("devbox-p").expect("read").expect("space").device_id, devbox);

    // Crew went on with the Mac's chat, and the devbox's Crew has that too.
    {
        let store = zeron_sync::DocsStore::open(&crew_root).expect("crew store");
        add_message(&store, "chat-mac", "later");
    }
    // The devbox's own copy, transcripts unchanged: they move here. The Mac's
    // chat takes the news, and stays on the Mac's engine.
    let from_devbox = crew_copy(&crew_root, &devbox, &zgx_dir, "from-devbox");
    assert_eq!(run(&from_devbox), (0, 2));
    assert_eq!(synced.workspace.chat("chat-mac").expect("read").expect("chat-mac").device_id, "mac-zgx");
    let row = synced.workspace.chat("chat-in-use").expect("read").expect("moved");
    assert_eq!((row.device_id.as_str(), row.space_id.as_deref()), (here.as_str(), Some("devbox-p")));
    let space = synced.workspace.space("devbox-p").expect("read").expect("space");
    assert_eq!((space.device_id.as_str(), space.git_checked_at), (here.as_str(), None));
    for id in ["chat-archived", "chat-later"] {
        assert!(synced.workspace.chat(id).expect("read").is_none(), "{id} isn't taken");
    }
    // Again: nothing more to move.
    assert_eq!(run(&from_devbox), (0, 0));
    synced.shutdown().await;
}
