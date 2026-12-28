//! Only the store commit can produce these deltas. No provider runs under its lock.
use super::*;
use crate::settings::ProfileSettings;

pub(crate) struct Mutation {
    pub(crate) action: &'static str,
    pub(crate) target: &'static str,
    pub(crate) content: String,
    pub(crate) metadata: Value,
}

impl Mutation {
    pub(super) fn new(
        target: Target,
        op: &Operation,
        content: &str,
        previous: Option<&str>,
    ) -> Self {
        let mut metadata = json!({});
        if let Some(before) = previous {
            metadata["previous_content"] = json!(before);
            metadata["old_text"] = json!(op.old_text);
        }
        Self {
            action: if op.action == Action::Patch {
                "replace"
            } else {
                op.action.name()
            },
            target: target.name(),
            content: content.to_owned(),
            metadata,
        }
    }

    pub(crate) fn enabled(&self, settings: &ProfileSettings) -> bool {
        let config = settings.memory_config(false, false);
        match self.target {
            "memory" => config.memory_enabled,
            "user" => config.user_profile_enabled,
            _ => false,
        }
    }
}

pub(super) fn committed(mut items: Vec<Mutation>, body: &str) -> Vec<Mutation> {
    // Provider scope version: first 16 hex characters over the joined final entries.
    let hash = ring::digest::digest(&ring::digest::SHA256, body.as_bytes());
    let version: String = hash.as_ref()[..8]
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    for item in &mut items {
        item.metadata["scope_version"] = json!(version);
    }
    items
}

impl PreparedWrite {
    pub(crate) fn destructive(&self) -> bool {
        self.operations.iter().any(|op| op.action != Action::Add)
    }
}

impl MemoryStore {
    pub(crate) fn commit_or_stage(
        &mut self,
        prepared: PreparedWrite,
        stage: bool,
        generation: u64,
        protected: &[String],
        committed: &mut Vec<Mutation>,
    ) -> Result<Value> {
        if stage {
            pending::stage(self, prepared, generation, protected)
        } else {
            self.apply_observed(prepared, committed)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stale_reviews_never_overwrite_an_independent_change() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let notes = dir.path().join("memories");
        let mut store = MemoryStore::open(&notes)?;
        std::fs::write(notes.join("MEMORY.md"), "old entry")?;
        let write =
            store.prepare(&json!({"target":"memory","action":"remove","old_text":"old"}))?;
        let id = pending::stage(&store, write, 0, &[])?["pending_id"].clone();
        std::fs::write(notes.join("MEMORY.md"), "old entry with a new suffix")?;
        let resolve = |action: &str| {
            review::manage(
                dir.path(),
                false,
                &json!({"action":action,"target":"memory","id":id}),
            )
        };
        assert!(resolve("approve").is_err());
        assert_eq!(resolve("reject")?["approved"], false);
        assert_eq!(
            std::fs::read_to_string(notes.join("MEMORY.md"))?,
            "old entry with a new suffix"
        );
        Ok(())
    }
    #[test]
    fn no_notifications_for_unchanged_or_failed_batches() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = MemoryStore::open(dir.path())?;
        std::fs::write(dir.path().join("MEMORY.md"), "same")?;
        let mut sent = Vec::new();
        for operations in [
            json!([{"action":"add","content":"same"}]),
            json!([{"action":"add","content":"ephemeral"},{"action":"remove","old_text":"ephemeral"}]),
        ] {
            let prepared = store.prepare(&json!({"target":"memory","operations":operations}))?;
            assert_eq!(store.apply_observed(prepared, &mut sent)?["success"], true);
            assert!(sent.is_empty());
        }
        let prepared =
            store.prepare(&json!({"target":"memory","action":"remove","old_text":"same"}))?;
        std::fs::write(dir.path().join("MEMORY.md"), "changed")?;
        assert_eq!(store.apply_observed(prepared, &mut sent)?["success"], false);
        assert!(sent.is_empty());
        Ok(())
    }
}
