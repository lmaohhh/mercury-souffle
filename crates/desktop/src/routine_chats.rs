//! Read-only lookup of routine chats owned and published by the gateway.
use mercury_library::Library;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

/// The published index, parsed once per revision instead of once per frame while a routine
/// chat is open. The gateway rewrites routine-chats.json whenever a routine's chat changes,
/// so a changed modification time or length re-reads and re-parses it.
static INDEX: LazyLock<Mutex<Option<Cached>>> = LazyLock::new(|| Mutex::new(None));

struct Cached { path: PathBuf, modified: Option<SystemTime>, len: u64, sessions: BTreeMap<String, String> }

pub(super) fn job_of(library: &Library, session: &str) -> Option<String> {
    let path = library.root().join("routine-chats.json");
    let revised = std::fs::metadata(&path).map_or((None, 0), |file| (file.modified().ok(), file.len()));
    let mut cache = INDEX.lock().unwrap_or_else(|error| error.into_inner());
    if cache.as_ref().is_none_or(|cached| cached.path != path || (cached.modified, cached.len) != revised) {
        let sessions: BTreeMap<String, String> = std::fs::read(&path).ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        *cache = Some(Cached { path: path.clone(), modified: revised.0, len: revised.1, sessions });
    }
    cache.as_ref()
        .and_then(|cached| cached.sessions.iter().find(|(_, id)| id.as_str() == session))
        .map(|(job, _)| job.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    fn index_at(path: &Path, rows: &[(&str, &str)]) {
        let map: BTreeMap<String, String> = rows.iter().map(|&(job, id)| (job.to_owned(), id.to_owned())).collect();
        std::fs::write(path, serde_json::to_vec(&map).unwrap()).unwrap();
    }

    #[test]
    fn a_routine_chat_is_found_and_a_rewritten_index_is_read_again() {
        let home = tempfile::tempdir().unwrap();
        let library = Library::open(&home.path().join("library")).unwrap();
        let path = library.root().join("routine-chats.json");
        index_at(&path, &[("job-a", "session-1")]);
        assert_eq!(job_of(&library, "session-1"), Some("job-a".to_owned()), "the published index is read");
        assert_eq!(job_of(&library, "session-2"), None, "an unlisted session has no job");
        // The gateway's rewrite changes the file's length here, so the cached parse is dropped.
        index_at(&path, &[("job-a", "session-1"), ("job-b", "session-2")]);
        assert_eq!(job_of(&library, "session-2"), Some("job-b".to_owned()), "a rewritten index is re-read");
    }
}
