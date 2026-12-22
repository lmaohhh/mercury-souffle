use super::*;
use cap_std::{ambient_authority, fs::Dir};
use std::fs;
use tempfile::TempDir;

fn fixture() -> (TempDir, ProfileStorageCapability) {
    let root = TempDir::new().unwrap();
    for directory in ["sessions", "subagents", "runs"] {
        fs::create_dir(root.path().join(directory)).unwrap();
    }
    let directory = Dir::open_ambient_dir(root.path(), ambient_authority()).unwrap();
    (root, ProfileStorageCapability::from_dir(directory))
}

fn storage_name(value: &str) -> StorageName {
    StorageName::new(value).unwrap()
}

#[test]
fn capability_debug_output_redacts_directory_authority() {
    let (root, profile) = fixture();
    let debug = format!("{profile:?}");
    assert_eq!(
        debug,
        "ProfileStorageCapability { directory: StorageDirectory { .. } }"
    );
    assert!(!debug.contains(root.path().to_str().unwrap()));
}

#[test]
fn storage_components_and_typed_selectors_reject_unsafe_values() {
    let too_long = "a".repeat(MAX_STORAGE_COMPONENT_BYTES + 1);
    for value in ["", ".", "..", "nested/file", r"nested\file", "C:drive", "nul\0byte"] {
        assert!(StorageName::new(value).is_err(), "accepted {value:?}");
    }
    assert!(StorageName::new(too_long).is_err());
    assert_eq!(StorageName::new("draft").unwrap().as_str(), "draft");

    for value in ["", "../session", "session id", "session.name"] {
        assert!(SessionId::new(value).is_err(), "accepted {value:?}");
    }
    assert_eq!(SessionId::new("chat_01").unwrap().as_str(), "chat_01");
    assert_eq!(SubagentId::new("0123abcd-0").unwrap().as_str(), "0123abcd-0");
    assert_eq!(RunId::new("001122aabb").unwrap().as_str(), "001122aabb");
    assert!(SubagentId::new("child/id").is_err());
    assert!(RunId::new("run/id").is_err());
}

#[test]
fn scoped_ordinary_file_operations_and_typed_child_handles_work() {
    let (root, profile) = fixture();
    let name = storage_name("draft");
    let renamed = storage_name("renamed");

    profile
        .create_new(&name, b"first", ByteLimit::new(64))
        .unwrap();
    assert!(profile.exists(&name).unwrap());
    assert_eq!(profile.read(&name, ByteLimit::new(5)).unwrap(), b"first");
    let metadata = profile.metadata(&name).unwrap();
    assert!(metadata.is_file());
    assert!(!metadata.is_dir());
    assert!(!metadata.is_symlink());
    assert_eq!(metadata.len(), 5);
    assert_eq!(
        profile.list(EntryLimit::new(4)).unwrap(),
        vec![
            name.clone(),
            storage_name("runs"),
            storage_name("sessions"),
            storage_name("subagents"),
        ]
    );

    profile.rename(&name, &renamed).unwrap();
    assert!(!profile.exists(&name).unwrap());
    assert!(profile.exists(&renamed).unwrap());
    profile.remove(&renamed).unwrap();
    assert!(!profile.exists(&renamed).unwrap());

    fs::create_dir(root.path().join("sessions").join("chat_01")).unwrap();
    let session = profile
        .open_session(&SessionId::new("chat_01").unwrap())
        .unwrap();
    let session_file = storage_name("history");
    session
        .create_new(&session_file, b"session bytes", ByteLimit::new(32))
        .unwrap();
    assert_eq!(
        session
            .read(&session_file, ByteLimit::new(32))
            .unwrap(),
        b"session bytes"
    );
}

#[test]
fn create_new_refuses_replacement_and_atomic_replace_publishes_new_bytes() {
    let (_root, profile) = fixture();
    let name = storage_name("state");

    profile
        .create_new(&name, b"before", ByteLimit::new(64))
        .unwrap();
    let duplicate = profile
        .create_new(&name, b"must not replace", ByteLimit::new(64))
        .unwrap_err();
    assert_eq!(duplicate.kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(profile.read(&name, ByteLimit::new(64)).unwrap(), b"before");

    profile
        .atomic_replace(&name, b"after", ByteLimit::new(64))
        .unwrap();
    assert_eq!(profile.read(&name, ByteLimit::new(64)).unwrap(), b"after");
    assert_eq!(
        profile.list(EntryLimit::new(4)).unwrap(),
        vec![
            storage_name("runs"),
            storage_name("sessions"),
            name,
            storage_name("subagents"),
        ]
    );
}

#[test]
fn bounded_reads_reject_oversized_files_before_returning_bytes() {
    let (_root, profile) = fixture();
    let name = storage_name("large");
    profile
        .create_new(&name, b"12345", ByteLimit::new(8))
        .unwrap();
    let too_large = storage_name("too-large");
    let write_error = profile
        .create_new(&too_large, b"12345", ByteLimit::new(4))
        .unwrap_err();
    assert_eq!(write_error.kind(), std::io::ErrorKind::InvalidInput);
    assert!(!profile.exists(&too_large).unwrap());

    let error = profile.read(&name, ByteLimit::new(4)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    let error = profile.open_existing(&name, ByteLimit::new(4)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn bounded_list_rejects_more_entries_than_admitted() {
    let (_root, profile) = fixture();
    profile
        .create_new(&storage_name("a"), b"a", ByteLimit::new(8))
        .unwrap();
    profile
        .create_new(&storage_name("b"), b"b", ByteLimit::new(8))
        .unwrap();

    let error = profile.list(EntryLimit::new(1)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}
