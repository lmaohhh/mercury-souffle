use super::*;
use crate::catalog_metrics::{CatalogMetrics, take};
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

fn saved_document(library: &Library) -> db::Document {
    let mut conn = db::open(library.root()).unwrap();
    db::read_document(&mut conn, CATALOG).unwrap().unwrap()
}

fn payload_bytes(document: &db::Document) -> usize {
    document.body.len()
        + document
            .records
            .iter()
            .map(|(_, _, body)| body.len())
            .sum::<usize>()
}

fn assert_locked_work(metrics: &CatalogMetrics, sessions: usize, checks: usize) {
    assert_eq!(metrics.reads, 1);
    assert_eq!(
        metrics.row_json_parses,
        sessions + 1,
        "one JSON parse per project/session row"
    );
    assert_eq!(
        metrics.row_materializations,
        sessions + 1,
        "one typed materialization per project/session row"
    );
    assert_eq!(metrics.directory_checks, checks);
    assert_eq!(metrics.discarded_head_records, 0);
    assert_eq!(metrics.lock_holds, 1);
}

fn touch_fixture(library: &Library, count: usize) -> (SessionSummary, SessionSummary) {
    let project = library.add_project(library.root()).unwrap();
    let target = library.create_session(Some(&project.id), None).unwrap();
    let pinned = library
        .create_session(Some(&project.id), Some("Pinned"))
        .unwrap();
    let pinned = library.set_pinned(&pinned.id, true).unwrap();
    library
        .with_catalog(true, |catalog| {
            for _ in 2..count {
                let row = library.new_record(
                    Some(&project.id),
                    Some("Another chat"),
                    SessionSource::Native,
                );
                fs::create_dir(library.root().join("sessions").join(&row.id))?;
                catalog.sessions.push(row);
            }
            Ok(())
        })
        .unwrap();
    (target, pinned)
}

fn record_fixture_turn(target: &SessionSummary) {
    mercury_engine::Session::open(&target.directory)
        .unwrap()
        .record_turn(mercury_engine::Turn { guards: Default::default(),
            message_times: vec![],
            prompt: "Synthetic catalog title".into(),
            context: String::new(),
            attachments: vec![],
            model: "fixture".into(),
            entries: vec![],
            status: mercury_engine::Status::Complete,
        })
        .unwrap();
}

#[test]
fn list_and_touch_account_for_locked_work_on_small_and_large_catalogs() {
    for count in [3, 256] {
        let root = tempfile::tempdir().unwrap();
        let library = Library::open(root.path()).unwrap();
        let (target, pinned) = touch_fixture(&library, count);
        record_fixture_turn(&target);
        let revision = library.catalog_revision().unwrap();

        take();
        let listed = library.list_sessions(&SessionQuery::default()).unwrap();
        let list = take();
        assert_eq!(listed.len(), count);
        assert_eq!(listed[0], pinned);
        assert!(listed.iter().any(|row| row == &target));
        assert_locked_work(&list, count, count);
        assert_eq!((list.serialized_records, list.serialized_bytes), (0, 0));
        assert_eq!(library.catalog_revision(), Some(revision));

        let summary = library.touch_session(&target.id).unwrap();
        let touch = take();
        assert_eq!(summary.title, "Synthetic catalog title");
        assert!(summary.last_active.is_some());
        // Touch rechecks its target immediately before opening the transcript.
        assert_locked_work(&touch, count, count + 1);
        assert_eq!(touch.serialized_records, count + 1);
        assert_eq!(
            touch.serialized_bytes,
            payload_bytes(&saved_document(&library))
        );
        assert!(touch.serialized_bytes > 0);
        assert_eq!(library.catalog_revision(), Some(revision + 1));
        assert_eq!(library.sessions(None).unwrap()[..2], [pinned, summary]);
        eprintln!("{count} sessions: list {list:?}; touch {touch:?}");
    }
}

/// The previous codec: materialize the full catalog as a Value, discard both arrays,
/// then encode the row bodies separately. Compare the actual persisted bytes, not just JSON values.
fn previous_document(catalog: &Catalog) -> db::Document {
    let mut head = serde_json::to_value(catalog).unwrap();
    head.as_object_mut().unwrap().remove("projects");
    head.as_object_mut().unwrap().remove("sessions");
    let projects = catalog.projects.iter().map(|project| {
        (
            "project".into(),
            project.id.clone(),
            serde_json::to_string(project).unwrap(),
        )
    });
    let sessions = catalog.sessions.iter().map(|session| {
        (
            "session".into(),
            session.id.clone(),
            serde_json::to_string(session).unwrap(),
        )
    });
    db::Document {
        body: head.to_string(),
        records: projects.chain(sessions).collect(),
    }
}

#[test]
fn save_keeps_previous_codec_bytes_and_no_op_revision() {
    let root = tempfile::tempdir().unwrap();
    let library = Library::open(root.path()).unwrap();
    let project = library.add_project(root.path()).unwrap();
    let first = library
        .create_session(Some(&project.id), Some("First \"example\""))
        .unwrap();
    library.create_session(None, Some("Second")).unwrap();
    library.set_pinned(&first.id, true).unwrap();
    let expected = library
        .with_catalog(true, |catalog| {
            catalog.pending_import = Some("chat-pending".into());
            catalog.discovered_repos.push(DiscoveredRepo {
                root: root.path().to_owned(),
                label: "Fixture".into(),
            });
            Ok(previous_document(catalog))
        })
        .unwrap();
    assert_eq!(saved_document(&library), expected);
    let revision = library.catalog_revision().unwrap();

    take();
    library.set_pinned(&first.id, true).unwrap();
    let no_op = take();
    assert_locked_work(&no_op, 2, 2);
    assert_eq!(no_op.serialized_records, 3);
    assert_eq!(no_op.serialized_bytes, payload_bytes(&expected));
    assert_eq!(library.catalog_revision(), Some(revision));
    assert_eq!(saved_document(&library), expected);
}

#[test]
fn fresh_reads_quarantine_missing_and_unsafe_directories_without_losing_rows() {
    let root = tempfile::tempdir().unwrap();
    let library = Library::open(root.path().join("profile")).unwrap();
    let healthy = library.create_session(None, Some("Healthy")).unwrap();
    let missing = library.create_session(None, Some("Missing")).unwrap();
    let unsafe_row = library.create_session(None, Some("Unsafe")).unwrap();
    library.set_pinned(&missing.id, true).unwrap();
    library.set_pinned(&unsafe_row.id, true).unwrap();
    let saved = saved_document(&library);
    let old_snapshot = library.catalog_snapshot().unwrap();
    let revision = library.catalog_revision().unwrap();
    let missing_aside = root.path().join("missing-aside");
    let unsafe_aside = root.path().join("unsafe-aside");
    fs::rename(&missing.directory, &missing_aside).unwrap();
    fs::rename(&unsafe_row.directory, &unsafe_aside).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&unsafe_aside, &unsafe_row.directory).unwrap();
    #[cfg(not(unix))]
    fs::write(&unsafe_row.directory, b"not a directory").unwrap();

    assert_eq!(
        library.catalog_revision(),
        Some(revision),
        "folder changes have no revision"
    );
    assert_eq!(old_snapshot.active_session().unwrap().id, unsafe_row.id);
    assert!(library.active_session().unwrap().is_none());
    assert_eq!(library.sessions(None).unwrap(), [healthy.clone()]);
    for id in [&missing.id, &unsafe_row.id] {
        assert_eq!(
            library.touch_session(id).unwrap_err().to_string(),
            "This conversation's folder is missing or damaged"
        );
    }
    assert_eq!(library.catalog_revision(), Some(revision));
    library
        .rename_session(&healthy.id, "Still healthy")
        .unwrap();
    assert_eq!(library.catalog_revision(), Some(revision + 1));
    assert_eq!(saved_document(&library).records[1..], saved.records[1..]);

    fs::rename(missing_aside, &missing.directory).unwrap();
    fs::remove_file(&unsafe_row.directory).unwrap();
    fs::rename(unsafe_aside, &unsafe_row.directory).unwrap();
    let fresh = library.catalog_snapshot().unwrap();
    assert_eq!(fresh.active_session().unwrap().id, unsafe_row.id);
    let rows = fresh.list_sessions(&SessionQuery::default()).unwrap();
    assert_eq!(
        rows.iter().map(|r| r.title.as_str()).collect::<Vec<_>>(),
        ["Missing", "Unsafe", "Still healthy"]
    );
    assert_eq!(library.catalog_revision(), Some(revision + 1));
}

#[test]
fn a_failed_record_write_does_not_publish_catalog_head_or_revision() {
    let root = tempfile::tempdir().unwrap();
    let library = Library::open(root.path()).unwrap();
    let chat = library.create_session(None, Some("Unpinned")).unwrap();
    let revision = library.catalog_revision().unwrap();
    let before = saved_document(&library);
    let conn = db::open(library.root()).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER refuse_catalog_pin BEFORE UPDATE ON records
         WHEN new.document = 'catalog' AND new.kind = 'session'
         BEGIN SELECT RAISE(ABORT, 'fixture rejected catalog row'); END;",
    )
    .unwrap();
    let error = library.set_pinned(&chat.id, true).unwrap_err();
    assert!(format!("{error:#}").contains("fixture rejected catalog row"));
    conn.execute_batch("DROP TRIGGER refuse_catalog_pin")
        .unwrap();
    drop(conn);

    let reopened = Library::open(root.path()).unwrap();
    assert_eq!(reopened.catalog_revision(), Some(revision));
    assert_eq!(saved_document(&reopened), before);
    assert!(!reopened.session(&chat.id).unwrap().pinned);
    assert!(reopened.set_pinned(&chat.id, true).unwrap().pinned);
    assert_eq!(library.catalog_revision(), Some(revision + 1));
    assert!(library.session(&chat.id).unwrap().pinned);
}

const WRITER_ROOT: &str = "MERCURY_TEST_CATALOG_WRITER_ROOT";
const WRITER_READY: &str = "writer-saw-catalog-lock";

fn pin_in_other_process(root: PathBuf) {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.join("library.lock"))
        .unwrap();
    let error = lock
        .try_lock_exclusive()
        .expect_err("parent must hold the catalog lock");
    assert_eq!(
        error.raw_os_error(),
        fs2::lock_contended_error().raw_os_error()
    );
    drop(lock);
    fs::write(root.join(WRITER_READY), b"observed").unwrap();
    let library = Library::open(root).unwrap();
    let id = library.active_session().unwrap().unwrap().id;
    assert_eq!(library.set_pinned(&id, true).unwrap().title, "Parent edit");
}

fn wait_for_writer(root: &Path, child: &mut Child) -> Result<()> {
    let ready = root.join(WRITER_READY);
    let deadline = Instant::now() + Duration::from_secs(30);
    while !ready.try_exists()? {
        ensure!(
            child.try_wait()?.is_none(),
            "writer exited before checking contention"
        );
        ensure!(Instant::now() < deadline, "writer did not check contention");
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}

#[test]
fn two_processes_publish_fresh_catalog_updates_under_the_same_lock() {
    if let Some(root) = std::env::var_os(WRITER_ROOT) {
        pin_in_other_process(root.into());
        return;
    }
    let root = tempfile::tempdir().unwrap();
    let library = Library::open(root.path()).unwrap();
    let chat = library.create_session(None, Some("Original")).unwrap();
    let old_snapshot = library.catalog_snapshot().unwrap();
    let revision = library.catalog_revision().unwrap();

    let mut child = None;
    let commit = library.with_catalog(true, |catalog| {
        let worker = Command::new(std::env::current_exe()?)
            .args(["--exact", "catalog_hotpath_tests::two_processes_publish_fresh_catalog_updates_under_the_same_lock"])
            .env(WRITER_ROOT, library.root())
            .spawn()?;
        wait_for_writer(library.root(), child.insert(worker))?;
        find_session_mut(catalog, &chat.id)?.title = "Parent edit".into();
        Ok(())
    });
    if let Some(mut child) = child {
        if commit.is_err() {
            let _ = child.kill();
        }
        assert!(child.wait().unwrap().success() || commit.is_err());
    }
    commit.unwrap();
    assert_eq!(library.catalog_revision(), Some(revision + 2));
    assert_eq!(old_snapshot.active_session().unwrap(), chat);
    let fresh = library
        .catalog_snapshot()
        .unwrap()
        .active_session()
        .unwrap();
    assert_eq!(fresh.title, "Parent edit");
    assert!(fresh.pinned);
}
