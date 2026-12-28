//! The built-in memory tool: validation -> optional review -> atomic edit -> optional notification.
use super::*;
use crate::{
    Event, ToolCall, hosted_effects, plugins::PluginRuntime, python_memory::TurnMemory,
    request_approval, settings::ProfileSettings,
};
use async_channel::Sender;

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
    // Same content version as Hermes: first 16 hex characters over the joined final entries.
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

fn needs_review(settings: &ProfileSettings) -> bool {
    settings.memory_write_approval || settings.approval_mode == "manual"
}

impl crate::Session {
    pub(crate) async fn write_notes(
        &mut self,
        call: &ToolCall,
        events: &Sender<Event>,
        unattended: bool,
        observer: Option<(&TurnMemory, &PluginRuntime)>,
        protected: &[String],
    ) -> Result<(bool, String)> {
        let unavailable = || (false, crate::unavailable_tool().to_string());
        let Some(store) = self.memory.as_mut() else {
            return Ok(unavailable());
        };
        let args = serde_json::from_str::<Value>(&call.arguments).unwrap_or_default();
        let prepared = match store.prepare(&args) {
            Ok(write) => write,
            Err(err) => return Ok((false, error_result(&err).to_string())),
        };
        let review = needs_review(&self.settings);
        let stage = unattended
            && (review
                || prepared
                    .operations
                    .iter()
                    .any(|op| op.action != Action::Add));
        if review && !stage {
            let prompt = ToolCall {
                arguments: prepared.review_payload().to_string(),
                ..call.clone()
            };
            if !request_approval(prompt, events, self.settings.approval_timeout).await? {
                return Ok(crate::denied());
            }
        }
        let mut result = None;
        let mut committed = Vec::new();
        // Never hold settings or file locks across the approval or a plugin callback.
        let outcome = ProfileSettings::transact_at(self.profile_root.as_path(), |_, current| {
            ensure!(
                current.memory_tool
                    && current.memory_provider_revision == self.settings.memory_provider_revision
                    && current.memory_config(false, self.native_enrolled) == self.notes_config
                    && (review || !needs_review(current)),
                "Memory permissions changed; no write applied"
            );
            let _effect = hosted_effects::enter()?;
            result = Some(if stage {
                pending::stage(store, prepared, current.memory_provider_revision, protected)?
            } else {
                store.apply_observed(prepared, &mut committed)?
            });
            Ok(current.clone())
        });
        if let Err(error) = outcome {
            return Ok((false, error_result(&error).to_string()));
        }
        let Some(result) = result else {
            return Ok(unavailable());
        };
        if !committed.is_empty()
            && let Some((provider, runtime)) = observer
        {
            provider
                .notify_writes(&self.profile_root, runtime, protected, committed)
                .await;
        }
        Ok((true, result.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Session;
    #[tokio::test]
    async fn unattended_destructive_batches_require_private_review_and_cannot_replay() -> Result<()>
    {
        let dir = tempfile::tempdir()?;
        let home = dir.path();
        let notes = home.join("memories");
        std::fs::create_dir_all(&notes)?;
        std::fs::write(notes.join("USER.md"), "Green tea")?;
        let mut session = Session::open_for_profile(&home.join("sessions/test"), None, home)?;
        let (events, rx) = async_channel::unbounded();
        let call = ToolCall {
            id: "memory-1".into(),
            name: "memory".into(),
            arguments: json!({"target":"user","operations":[
                {"action":"patch","old_text":"Green","content":"Black"},
                {"action":"add","content":"Coffee"}
            ]})
            .to_string(),
        };
        let (_, body) = session.write_notes(&call, &events, true, None, &[]).await?;
        let result: Value = serde_json::from_str(&body)?;
        assert_eq!(result["staged"], true);
        assert!(rx.is_empty());
        assert_eq!(std::fs::read_to_string(notes.join("USER.md"))?, "Green tea");
        let manage = |action: &str| {
            review::manage(
                home,
                false,
                &json!({"action":action,"target":"user","id":result["pending_id"]}),
            )
        };
        let list = || review::manage(home, false, &json!({"action":"pending","target":"user"}));
        assert_eq!(list()?["pending"][0]["id"], result["pending_id"]);
        assert_eq!(manage("approve")?["approved"], true);
        assert!(manage("approve").is_err());
        assert_eq!(list()?["pending"], json!([]));
        assert_eq!(
            std::fs::read_to_string(notes.join("USER.md"))?,
            "Black tea\n§\nCoffee"
        );
        Ok(())
    }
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
