//! Reconcile copied-source receipts from the committed native record.
use super::*;
use mercury_engine::memory_capture::CapturedReasoningSummary;
use mercury_library::{
    SessionSource,
    memory_plugin::{MemorySources, MemoryStore},
};

#[derive(Deserialize)]
pub(super) struct CommittedRecord {
    #[serde(flatten)]
    pub(super) history: History,
    pub(super) authority: Option<Authority>,
}

/// Written in the same native record as the shortened transcript.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct CommittedRewind {
    request_id: String,
    event_id: String,
    kept_turns: usize,
    // Older rewinds used contiguous row IDs. Keep those IDs until the next rewind.
    #[serde(default)]
    removed_rows: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    through_turn_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    removed_turns: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    authority_epoch: Option<u64>,
    generation: u64,
    revision: u64,
    preceding_head: Option<[u8; 32]>,
    last_surviving_message_uid: Option<String>,
    #[serde(default)]
    surviving_capture_generation: u64,
    removed_message_uids: Vec<String>,
    #[serde(default)]
    acknowledged: bool,
    #[serde(default)]
    resulting_head: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    protected: Option<ProtectedSourceActor>,
}

#[derive(Clone, Deserialize, Serialize)]
struct ProtectedSourceActor {
    route: governed_memory::ProtectedRoute,
    login: auth::mercury::VerifiedLogin,
}

#[derive(Deserialize, Serialize)]
pub(super) struct ProtectedDeletion {
    actor: ProtectedSourceActor,
    preceding_head: Option<[u8; 32]>,
}

impl CommittedRewind {
    pub(super) fn process_epoch(&self) -> Option<u64> {
        self.authority_epoch.map(|_| self.generation)
    }
}

enum RewindTarget<'a> {
    Keep(usize),
    Through(&'a str),
}

impl<'a> RewindTarget<'a> {
    fn read(params: &'a Value) -> Result<Self, RpcError> {
        match (params.get("keep_turns"), params.get("through_turn_id")) {
            (Some(count), None) => count.as_u64()
                .and_then(|count| usize::try_from(count).ok())
                .map(Self::Keep)
                .ok_or_else(|| RpcError::invalid("keep_turns must be a non-negative integer")),
            (None, Some(id)) => id.as_str().filter(|id| !id.is_empty() && id.len() <= 256)
                .map(Self::Through)
                .ok_or_else(|| RpcError::invalid("through_turn_id must contain 1-256 bytes")),
            _ => Err(RpcError::invalid("Specify exactly one of keep_turns or through_turn_id")),
        }
    }

    fn matches(&self, receipt: &CommittedRewind) -> bool {
        match self {
            Self::Keep(count) => receipt.through_turn_id.is_none() && *count == receipt.kept_turns,
            Self::Through(id) => receipt.through_turn_id.as_deref() == Some(*id),
        }
    }

    fn resolve(&self, session_id: &str, view: &View) -> Result<usize, RpcError> {
        let total = view.history.turns.len();
        let kept = match self {
            Self::Keep(count) => *count,
            Self::Through(id) => {
                let receipts: HashMap<_, _> = view.authority.receipts.iter()
                    .filter_map(|receipt| receipt.turn_index.map(|index| (index, receipt)))
                    .collect();
                (0..total)
                    .find(|index| transcript_turn_id(session_id, *index, receipts.get(index).copied()) == *id)
                    .map(|index| index + 1)
                    .ok_or_else(|| RpcError::fenced(
                        "turn_not_found", "Turn is unavailable; resume before rewinding", view,
                    ))?
            }
        };
        if kept >= total {
            return Err(RpcError::invalid("Rewind must remove at least one committed turn"));
        }
        Ok(kept)
    }
}

impl CommittedRewind {
    fn response(&self, session_id: &str) -> Value {
        let mut response = json!({
            "session_id":session_id, "operation":"rewind", "revision":self.revision,
            "execution_generation":self.generation, "kept_turns":self.kept_turns,
            "memory_synced":self.acknowledged, "ok":true,
        });
        if let Some(epoch) = self.authority_epoch {
            response["authority_epoch"] = json!(epoch);
        }
        if let Some(removed) = self.removed_turns {
            response["removed_turns"] = json!(removed);
        }
        response
    }
}

pub(super) fn retention_handler(
    session: &Arc<LiveSession>,
    memory: Arc<dyn MemoryStore>,
    binding: CaptureBinding,
    session_id: &str,
    admission: &Receipt,
) -> Arc<dyn Fn() -> Result<String> + Send + Sync> {
    let session = Arc::downgrade(session);
    let id = admission.id.clone();
    let generation = admission.generation;
    let key = mercury_engine::memory_capture::retention_turn_key(session_id, &id, generation);
    Arc::new(move || {
        let session = session.upgrade().context("Memory source is unavailable")?;
        let summary = lock(&session.summary);
        ensure!(!summary.archived && !source_ended(&session.dir), "Memory source is unavailable");
        drop(summary);
        ensure!(lock(&session.settings).memory_binding.as_ref() == Some(&binding),
            "Memory source binding changed");
        let mut view = lock(&session.view);
        ensure!(view.running && view.current_admission.as_deref() == Some(id.as_str())
                && view.generation == generation, "Memory turn is unavailable");
        let mut authority = view.authority.clone();
        let receipt = authority.receipts.iter_mut().find(|row| row.id == id && row.generation == generation)
            .filter(|row| row.ordinary_chat).context("Memory turn was not admitted")?;
        let retention = match receipt.memory_retention {
            Some(retention) => retention,
            None => {
                let retention = memory.prepare_memory_retention(&binding, key)?
                    .context("Memory creation is unavailable")?;
                receipt.memory_retention = Some(retention);
                authority.persist(&session.writer, None)?;
                view.authority = authority;
                retention
            }
        };
        Ok(retention.request_id.iter().map(|byte| format!("{byte:02x}")).collect())
    })
}

impl Shared {
    pub(super) async fn rewind_preview(
        &self,
        session: &LiveSession,
        params: &Value,
        peer: &Peer,
    ) -> RpcResult {
        require_recovery_owner(peer)?;
        let target = RewindTarget::read(params)?;
        let _order = self.catalog_edits.lock().await;
        let id = Self::rewind_source(session)?;
        let view = lock(&session.view);
        self.check_rewind_idle(session, &view)?;
        let _engine = session.engine.try_lock().map_err(|_| {
            RpcError::fenced("session_busy", "Owner is still using the engine", &view)
        })?;
        let kept = target.resolve(&id, &view)?;
        Ok(json!({
            "session_id":id, "kept_turns":kept, "removed_turns":view.history.turns.len() - kept,
            "revision":view.revision, "execution_generation":view.generation, "authority_epoch":self.authority_epoch,
        }))
    }

    fn rewind_source(session: &LiveSession) -> Result<String, RpcError> {
        let summary = lock(&session.summary);
        let settings = lock(&session.settings);
        if !operator_conversation(&summary, &settings) {
            return Err(RpcError::unsupported("Rewind requires an unarchived native conversation owned by this profile"));
        }
        Ok(summary.id.clone())
    }

    fn check_rewind_idle(&self, session: &LiveSession, view: &View) -> Result<(), RpcError> {
        if self.shutdown.is_cancelled() {
            return Err(RpcError::fenced("shutdown", "Gateway is shutting down", view));
        }
        if view.running
            || view.authority.receipts.iter().any(|row| row.status != "terminal")
            || view.history.turns.iter().any(|turn| turn.status == Status::Running)
            || !view.approvals.is_empty()
            || !view.clarifications.is_empty()
            || session.processes.has_running_jobs()
        {
            return Err(RpcError::fenced(
                "session_busy", "Finish or cancel outstanding work before rewinding", view,
            ));
        }
        if view.authority.receipts.iter().any(|row| {
            row.capture.as_ref().is_some_and(|marker| marker.staging && marker.receipt.is_none())
        }) {
            self.memory.wake.notify_one();
            return Err(RpcError::fenced(
                "memory_capture_pending",
                "Memory is staging a copied turn. Retry the rewind after it is recorded.",
                view,
            ));
        }
        Ok(())
    }

    pub(super) async fn rewind_committed(
        &self,
        session: &LiveSession,
        params: &Value,
        peer: &Peer,
    ) -> RpcResult {
        let locality = peer.local_native || peer.member.is_some() || peer.verified_identity.as_ref()
            .is_some_and(|login| self.auth.is_oauth_owner(login.identity()));
        if !locality { return Err(teams::denied()); }
        let request = required_string(params, "request_id")?;
        if request.is_empty() || request.len() > 256 {
            return Err(RpcError::invalid("request_id must contain 1-256 bytes"));
        }
        let target = RewindTarget::read(&params["payload"])?;
        let from_preview = matches!(target, RewindTarget::Through(_));
        if from_preview {
            require_recovery_owner(peer)?;
        }
        let _order = self.catalog_edits.lock().await;
        let summary = lock(&session.summary).clone();
        if !matches!(summary.source, SessionSource::Native) {
            return Err(RpcError::unsupported("Rewind requires a native conversation"));
        }
        let id = summary.id.clone();
        let mut settings = lock(&session.settings);
        if from_preview && !operator_conversation(&summary, &settings) {
            return Err(RpcError::unsupported("Rewind requires an unarchived native conversation owned by this profile"));
        }
        let protected = self.protected_source_actor(&summary, &settings, peer, false)?;
        if !peer.local_native && peer.member.is_none() && protected.is_none() {
            return Err(teams::denied());
        }
        if let Some(actor) = &protected && settings.governed_memory.as_ref() != Some(&actor.route) {
            let mut planned = settings.clone();
            planned.governed_memory = Some(actor.route.clone());
            planned.save(&session.dir).map_err(RpcError::internal)?;
            *settings = planned;
        }
        let bound_source = settings.memory_binding.is_some() || settings.governed_memory.is_some();
        drop(settings);
        let response = {
            let mut view = lock(&session.view);
            if let Some(old) = view
                .authority
                .source_rewinds
                .iter()
                .find(|old| old.request_id == request)
            {
                if !target.matches(old) {
                    return Err(RpcError::new(
                        4001,
                        "request_conflict",
                        "Rewind request identity was reused",
                    ));
                }
                return Ok(old.response(&id));
            }
            let expected_epoch = params.get("expected_authority_epoch");
            if expected_epoch.is_some() || matches!(target, RewindTarget::Through(_)) {
                let epoch = expected_epoch.and_then(Value::as_u64).ok_or_else(|| {
                    RpcError::invalid("expected_authority_epoch must be a non-negative integer")
                })?;
                if epoch != self.authority_epoch {
                    let mut error = RpcError::fenced("owner_changed", "The gateway restarted; preview before rewinding", &view);
                    error.data["authority_epoch"] = json!(self.authority_epoch);
                    return Err(error);
                }
            }
            view.authority.route.require_unhosted_maintenance()?;
            if params["expected_revision"].as_u64() != Some(view.revision)
                || params["expected_generation"].as_u64() != Some(view.generation)
            {
                let mut error = RpcError::fenced(
                    "revision_conflict",
                    "Session changed; resume before rewinding",
                    &view,
                );
                error.data["authority_epoch"] = json!(self.authority_epoch);
                return Err(error);
            }
            self.check_rewind_idle(session, &view)?;
            // The open conversation has its own copy of the transcript.
            let mut engine = session.engine.try_lock().map_err(|_| {
                RpcError::fenced("session_busy", "Owner is still using the engine", &view)
            })?;
            let kept = target.resolve(&id, &view)?;
            let generation = view
                .generation
                .checked_add(1)
                .ok_or_else(|| RpcError::internal("generation overflow"))?;
            let revision = view
                .revision
                .checked_add(1)
                .ok_or_else(|| RpcError::internal("revision overflow"))?;
            let mut authority = view.authority.clone();
            let previous_generation = authority.source_rewinds.last().map_or(0, |row| row.generation)
                .max(authority.move_generation());
            let mut change = CommittedRewind {
                request_id: request.to_owned(),
                event_id: format!("rewind-{}", new_id()),
                kept_turns: kept,
                removed_rows: view.history.turns[kept..].iter().map(|turn| 1 + turn.entries.len()).sum(),
                through_turn_id: match target {
                    RewindTarget::Keep(_) => None,
                    RewindTarget::Through(id) => Some(id.to_owned()),
                },
                removed_turns: Some(view.history.turns.len() - kept),
                authority_epoch: Some(self.authority_epoch),
                generation,
                revision,
                preceding_head: authority.move_head_after_rewinds(),
                last_surviving_message_uid: None,
                surviving_capture_generation: 0,
                removed_message_uids: Vec::new(),
                acknowledged: !bound_source,
                resulting_head: None,
                protected,
            };
            for admission in &mut authority.receipts {
                let Some(index) = admission.turn_index else {
                    continue;
                };
                if let Some(marker) = &admission.capture {
                    let original = view.history.turns.get(index).ok_or_else(|| {
                        RpcError::internal("capture points outside committed transcript")
                    })?;
                    let rows = marker.verified_rows(original).map_err(RpcError::internal)?;
                    if let Some(receipt) = &marker.receipt {
                        if admission.generation > previous_generation {
                            change.preceding_head = Some(receipt.source_sha256);
                        }
                        if index < kept {
                            change.last_surviving_message_uid =
                                rows.last().map(|row| row.message_uid.clone());
                            change.surviving_capture_generation = admission.generation;
                        } else {
                            change
                                .removed_message_uids
                                .extend(rows.into_iter().map(|row| row.message_uid));
                        }
                    }
                }
                if index >= kept {
                    // Retain submission identity so an old delivery cannot regenerate a removed turn.
                    admission.turn_index = None;
                    admission.capture = None;
                    // There is no turn left to deliver.
                    if admission.python_delivery == Some(python_memory::PythonDelivery::Pending) {
                        admission.python_delivery = Some(python_memory::PythonDelivery::Ineligible);
                    }
                    admission.redact_rewound_payload().map_err(RpcError::internal)?;
                    admission.outcome = Some("rewound".into());
                    admission.result = Some(json!({"status":"rewound"}));
                }
            }
            authority.restored_times.retain(|index, _| *index < kept);
            authority.generation = generation;
            let response = change.response(&id);
            let protected = change.protected.clone();
            authority.source_rewinds.push(change);
            let mut history = view.history.clone();
            history.rewind(kept);
            self.source_publication(peer.member, &summary, "rewind_session", protected.as_ref(), || {
                authority.persist(&session.writer, Some(&history)).map_err(RpcError::internal)
            })?;
            engine.accept_committed_history(history.clone());
            engine.set_process_rewind_epoch(generation);
            view.history = history;
            view.authority = authority;
            view.generation = generation;
            view.revision = revision;
            view.replay.clear();
            view.replay_bytes = 0;
            self.emit_locked(session, &id, &mut view, "session.updated", response.clone());
            view.evicted_through = view.sequence;
            response
        };
        self.memory.wake.notify_one();
        self.emit(session, "session.info", self.info(session));
        Ok(response)
    }

    fn protected_source_actor(
        &self, summary: &SessionSummary, settings: &Settings, peer: &Peer, delete: bool,
    ) -> Result<Option<ProtectedSourceActor>, RpcError> {
        let route = if let Some(saved) = &settings.governed_memory {
            Some(saved.clone())
        } else if self.requires_governed_memory().map_err(RpcError::internal)? && settings.memory_binding.is_some() {
            Some(self.protected_route(summary, settings.memory_binding.as_ref()).map_err(|_| teams::denied())?
                .ok_or_else(teams::denied)?)
        } else {
            None
        };
        let Some(route) = route else {
            if !peer.local_native && settings.memory_binding.is_some() {
                return Err(teams::denied());
            }
            return Ok(None);
        };
        let login = peer.verified_identity.clone().ok_or_else(teams::denied)?;
        { let _ = (route, login, delete); Err(teams::denied()) }
    }

    fn source_publication<T>(
        &self,
        member: Option<teams::PolicyActor>,
        summary: &SessionSummary,
        action: &str,
        protected: Option<&ProtectedSourceActor>,
        commit: impl FnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        let Some(protected) = protected else {
            return self.member_session_publication(member, summary, &[action], commit);
        };
        { let _ = protected; Err(teams::denied()) }
    }

    pub(super) fn publish_deletion<T>(
        &self,
        member: Option<teams::PolicyActor>,
        summary: &SessionSummary,
        protected: Option<&ProtectedDeletion>,
        commit: impl FnOnce() -> Result<T, RpcError>,
    ) -> Result<T, RpcError> {
        self.source_publication(member, summary, "delete_session", protected.map(|source| &source.actor), commit)
    }

    pub(super) fn plan_protected_deletion(
        &self, summary: &SessionSummary, peer: &Peer,
    ) -> Result<Option<ProtectedDeletion>, RpcError> {
        let settings = Settings::read(&summary.directory).map_err(RpcError::internal)?;
        let Some(actor) = self.protected_source_actor(summary, &settings, peer, true)? else {
            return Ok(None);
        };
        let authority = read_record(&summary.directory).map_err(RpcError::internal)?.authority;
        let preceding_head = if let Some(authority) = authority {
            if authority.source_rewinds.iter().any(|change| !change.acknowledged)
                || authority.receipts.iter().any(|receipt| receipt.capture.as_ref().is_some_and(|mark| mark.staging && mark.receipt.is_none()))
            {
                return Err(RpcError::new(4001, "memory_capture_pending", "Wait for the committed memory source update before deletion"));
            }
            authority.current_source_head()
        } else { None };
        Ok(Some(ProtectedDeletion { actor, preceding_head }))
    }

    pub(super) fn pending_memory_capture(
        &self,
        session: &LiveSession,
        admission: &Receipt,
        index: usize,
        history: &History,
        reasoning_summaries: Vec<CapturedReasoningSummary>,
    ) -> Option<PendingMemoryCapture> {
        if !admission.ordinary_chat
            || admission.turn_index != Some(index)
            || source_ended(&session.dir)
        {
            return None;
        }
        let turn = history.turns.get(index)?;
        if !turn.attachments.is_empty() || !turn.context.is_empty() {
            return None;
        }
        let summary = lock(&session.summary);
        if summary.archived {
            return None;
        }
        let settings = lock(&session.settings);
        let binding = match &admission.governed_memory {
            Some(route) => {
                { let _ = route; return None; }
            }
            None => settings.memory_binding.clone()?,
        };
        drop(settings);
        let committed_ns = chrono::Utc::now()
            .timestamp_nanos_opt()?
            .max(admission.admitted_ns);
        let mut capture = PendingMemoryCapture::new(
            &binding,
            &summary.id,
            &admission.id,
            admission.generation,
            index,
            admission.admitted_ns,
            committed_ns,
            turn,
        )
        .ok()?
        .with_reasoning_summaries(turn, reasoning_summaries)
        .ok()?;
        capture.memory_retention = lock(&session.view).authority.receipts.iter()
            .find(|row| row.id == admission.id && row.generation == admission.generation)
            .and_then(|row| row.memory_retention);
        let config = lock(&session.config);
        let has_credentials = config.credential_values().next().is_some();
        if has_credentials
            && capture
                .verified_rows(turn)
                .ok()?
                .iter()
                .any(|row| config.contains_credential(&row.content))
        {
            return None;
        }
        if has_credentials
            && capture.verified_echo(turn).ok()?.iter().any(|event| {
                [&event.content, &event.name, &event.correlation_id]
                    .iter()
                    .any(|value| config.contains_credential(value))
            })
        {
            return None;
        }
        Some(capture)
    }

    pub(super) async fn run_memory_capture(self: Arc<Self>) {
        let mut interval = tokio::time::interval(Duration::from_secs(5));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                biased;
                _ = self.shutdown.cancelled() => break,
                _ = self.memory.wake.notified() => {},
                _ = interval.tick() => {},
            }
            let owner = self.clone();
            let summaries = match tokio::task::spawn_blocking(move || -> Result<_> {
                if owner.requires_governed_memory()? {
                    if owner.memory.any_active() { owner.memory.shutdown(); }
                    let pending = owner.library.pending_memory_deletions()?;
                    for id in &pending {
                        if owner.terminal_memory_source(id).unwrap_or(false) {
                            owner.library.acknowledge_memory_deletion(id)?;
                        }
                    }
                    return owner.library.authority_sessions();
                }
                owner.memory.refresh_projects(false)?;
                let pending = owner.library.pending_memory_deletions()?;
                for id in &pending {
                    if owner.terminal_memory_source(id).unwrap_or(false) {
                        owner.library.acknowledge_memory_deletion(id)?;
                    }
                }
                let summaries = owner.library.authority_sessions()?;
                // Chats deleted before deletions were journaled have only their fence.
                let unfinished = owner.memory.with_selected(|memory| memory.unfinished_removals());
                for id in unfinished.transpose()?.unwrap_or_default() {
                    if !pending.contains(&id)
                        && !summaries.iter().any(|summary| summary.id == id)
                        && owner.library.session(&id).is_err()
                    {
                        let _ = owner
                            .memory
                            .with_selected(|memory| memory.terminal_source(&id, &owner.provider()));
                    }
                }
                Ok(summaries)
            })
            .await
            {
                Ok(Ok(summaries)) => summaries,
                _ => continue,
            };
            for summary in summaries {
                if self.shutdown.is_cancelled() {
                    break;
                }
                let config = self
                    .sessions
                    .lock()
                    .await
                    .get(&summary.id)
                    .map(|session| lock(&session.config).clone())
                    .unwrap_or_else(|| self.provider());
                let owner = self.clone();
                let library = self.library.clone();
                let id = summary.id.clone();
                let staged = tokio::task::spawn_blocking(move || -> Result<_> {
                    let summary = library.session(&id)?;
                    let Some(record) = read_committed(&summary)? else {
                        return Ok(None);
                    };
                    let Some(authority) = record.authority.as_ref() else {
                        return Ok(None);
                    };
                    let Some(slot) = owner.native_slot_for(&summary)? else { return Ok(None) };
                    Ok(slot.with_selected(|memory| {
                            stage_next(
                                memory.as_ref(),
                                &summary,
                                &record.history,
                                authority,
                                &config,
                                library.root(),
                            )
                        })
                        .transpose()?
                        .flatten())
                })
                .await;
                let Ok(Ok(Some(outcome))) = staged else {
                    #[cfg(test)]
                    if let Ok(Err(error)) = staged {
                        eprintln!("Could not advance test memory capture: {error:#}");
                    }
                    continue;
                };

                // Serialize receipt installation with catalog moves, including
                // the short-lived writer for a closed session.
                let _order = self.catalog_edits.lock().await;
                if memory_move::pending(&summary.directory).unwrap_or(true) {
                    continue;
                }
                // Re-read the owner after staging. If it is live, the receipt
                // merges into the latest authority under the same mutex as admission.
                let sessions = self.sessions.lock().await;
                let persisted = if let Some(session) = sessions.get(&summary.id).cloned() {
                    drop(sessions);
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        let mut view = lock(&session.view);
                        let mut next = view.authority.clone();
                        install_source_update(&mut next, outcome)?;
                        next.persist(&session.writer, None)?;
                        view.authority = next;
                        Ok(())
                    })
                    .await
                } else {
                    // Briefly acquire the native writer while the session map
                    // fences a concurrent open. Root staging has already finished.
                    let Ok((writer, _)) = ConversationWriter::open(&summary.directory) else {
                        continue;
                    };
                    drop(sessions);
                    tokio::task::spawn_blocking(move || -> Result<()> {
                        let value = writer.authority().context("Committed memory authority was removed")?;
                        let mut authority: Authority = serde_json::from_value(value)?;
                        install_source_update(&mut authority, outcome)?;
                        authority.persist(&writer, None)
                    })
                    .await
                };
                if matches!(persisted, Ok(Ok(()))) {
                    // A saved update can unblock the next transition or receipt.
                    // Failed attempts still wait for an external wake or the retry poll.
                    self.memory.wake.notify_one();
                }
            }
        }
        let slot = self.memory.clone();
        let _ = tokio::task::spawn_blocking(move || slot.shutdown()).await;
    }
}

pub(super) fn read_committed(summary: &SessionSummary) -> Result<Option<CommittedRecord>> {
    let settings = Settings::read(&summary.directory)?;
    if settings.memory_binding.is_none() && settings.governed_memory.is_none() {
        return Ok(None);
    }
    CommittedRecord::read(&summary.directory)
}

impl CommittedRecord {
    pub(super) fn read(directory: &Path) -> Result<Option<Self>> {
        mercury_engine::saved_conversation(directory)?.map(|(history, authority)| {
            Ok(Self { history, authority: authority.map(serde_json::from_value).transpose()? })
        }).transpose()
    }
}


/// A surviving import must replay against its original parent, even when a
/// later rewind now identifies the import itself as the surviving head.

impl Shared {
    /// Establish the current head locally. Multiple unstarted turns remain in
    /// the transcript behind the one open import and follow its new binding.
    pub(super) fn stage_before_move(
        &self,
        summary: &SessionSummary,
        history: &History,
        authority: &mut Authority,
        writer: &ConversationWriter,
        selected: &profile_memory::Selected,
        protected: bool,
    ) -> Result<()> {
        loop {
            let rewinding = authority.source_rewinds.iter().any(|r| !r.acknowledged);
            if !rewinding {
                let next = authority
                    .receipts
                    .iter()
                    .filter_map(|r| r.capture.as_ref())
                    .find(|m| !m.settled || m.receipt.is_none());
                if next.is_none_or(|m| m.receipt.is_some())
                    || authority.source_moves.iter().any(|m| m.work.is_some())
                {
                    return Ok(());
                }
            }
            let update = if protected {
                {
                    anyhow::bail!("Protected owner unavailable")
                }
            } else {
                let memory = selected
                    .native
                    .as_deref()
                    .context("Memory owner unavailable")?;
                stage_next(
                    memory,
                    summary,
                    history,
                    authority,
                    &self.provider(),
                    self.library.root(),
                )?
            }
            .context("Committed capture or rewind could not be staged")?;
            install_source_update(authority, update)?;
            authority.persist(writer, None)?;
        }
    }
}

fn stage_next(
    memory: &dyn MemoryStore,
    summary: &SessionSummary,
    history: &History,
    authority: &Authority,
    config: &Config,
    home: &std::path::Path,
) -> Result<Option<SourceUpdate>> {
    if !matches!(summary.source, mercury_library::SessionSource::Native) {
        return Ok(None);
    }
    let Some(binding) = Settings::read(&summary.directory)?.memory_binding else {
        return Ok(None);
    };
    // An archive made directly by the desktop app left a fence without the marker.
    let ended = source_ended(&summary.directory);
    if (ended || authority.receipts.iter().any(|row| row.capture.is_some()))
        && !release_legacy_archive_fence(memory, &binding, summary, history, authority)?
    {
        return Ok(None);
    }
    if ended {
        match fs::remove_file(summary.directory.join(ENDED)) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    let latest_rewind = authority
        .source_rewinds
        .iter()
        .rev()
        .find(|row| row.acknowledged);
    if let Some(rewind) = authority
        .source_rewinds
        .iter()
        .find(|row| !row.acknowledged)
    {
        let resulting_head = match rewind
            .preceding_head
            .or(latest_rewind.and_then(|row| row.resulting_head))
        {
            Some(head) if !rewind.removed_message_uids.is_empty() => Some(memory.rewind_source(
                &binding,
                &summary.id,
                &rewind.event_id,
                head,
                rewind.last_surviving_message_uid.as_deref(),
                config,
            )?),
            head => head,
        };
        return Ok(Some(SourceUpdate::Rewind {
            event_id: rewind.event_id.clone(),
            resulting_head,
        }));
    }
    if let Some(m) = authority
        .source_moves
        .iter()
        .find(|m| m.work.is_some() && m.protected.is_none())
    {
        let work = m.work.as_ref().unwrap();
        let source = work.source_work;
        let target = if source {
            m.from.as_ref()
        } else {
            m.binding.as_ref()
        }
        .context("Missing move work owner")?;
        let route = authority
            .receipts
            .iter()
            .rev()
            .find(|r| r.generation <= m.generation && r.capture.is_some())
            .context("Missing original capture")?
            .bound_route(home, config.clone())?;
        return Ok(memory
            .resume_move(
                target,
                if source { None } else { work.work_phy },
                &m.id,
                &route,
            )?
            .then(|| SourceUpdate::Moved(m.id.clone(), source)));
    }
    let mut previous = authority
        .move_head_after_rewinds()
        .or_else(|| latest_rewind.and_then(|row| row.resulting_head));
    let surviving_capture_generation =
        latest_rewind.map_or(0, |row| row.surviving_capture_generation);
    for admission in &authority.receipts {
        let Some(marker) = &admission.capture else {
            continue;
        };
        if let Some(moved) = authority.source_moves.last()
            && admission.generation <= moved.generation
        {
            ensure!(
                moved.binding.as_ref() == Some(&binding)
                    && marker.session_id == summary.id
                    && marker.receipt.is_some(),
                "Moved capture does not match its accepted transfer"
            );
            if !marker.settled {
                if marker
                    .receipt
                    .as_ref()
                    .is_some_and(|r| r.source_sha256 == moved.head)
                {
                    let route = admission.bound_route(home, config.clone())?;
                    if !memory.ensure_processing_on_route(
                        &binding,
                        &summary.id,
                        marker.receipt.as_ref().unwrap(),
                        &route,
                    )? {
                        return Ok(None);
                    }
                }
                return Ok(Some(SourceUpdate::Capture(
                    marker.clone(),
                    CaptureUpdate::Settled,
                )));
            }
            continue;
        }
        // A surviving copy that was not processed yet still has to be.
        if latest_rewind.is_some()
            && admission.generation <= surviving_capture_generation
            && marker.settled
        {
            continue;
        }
        let redirected = authority.source_moves.last().is_some_and(|m| {
            m.binding.as_ref() == Some(&binding) && admission.generation <= m.admitted_through
        });
        ensure!(
            (marker.binding == binding || redirected)
                && marker.session_id == summary.id
                && marker.admission_id == admission.id
                && marker.generation == admission.generation
                && Some(marker.turn_index) == admission.turn_index
                && admission.status == "terminal",
            "saved memory capture does not match the native admission"
        );
        let turn = history
            .turns
            .get(marker.turn_index)
            .context("memory capture has no native turn")?;
        marker.verified_rows(turn)?;
        if let Some(receipt) = &marker.receipt {
            if !marker.settled {
                let route = admission.bound_route(home, config.clone())?;
                return Ok(memory
                    .ensure_processing_on_route(&binding, &summary.id, receipt, &route)?
                    .then(|| SourceUpdate::Capture(marker.clone(), CaptureUpdate::Settled)));
            }
            previous = Some(receipt.source_sha256);
        } else {
            if !marker.staging {
                if summary.archived
                    || !release_legacy_archive_fence(memory, &binding, summary, history, authority)?
                {
                    return Ok(None);
                }
                return Ok(Some(SourceUpdate::Capture(
                    marker.clone(),
                    CaptureUpdate::Staging,
                )));
            }
            let staging;
            let input = if redirected && marker.binding != binding {
                let retention = marker
                    .memory_retention
                    .map(|r| -> Result<_> {
                        let key = mercury_engine::memory_capture::retention_turn_key(
                            &marker.session_id,
                            &marker.admission_id,
                            marker.generation,
                        );
                        let mut next = memory
                            .prepare_memory_retention(&binding, key)?
                            .context("Retention owner unavailable")?;
                        next.request_id = r.request_id;
                        Ok(next)
                    })
                    .transpose()?;
                staging = marker.staging_after_move(turn, &binding, retention)?;
                &staging
            } else {
                marker
            };
            let receipt = memory.stage(input, turn, previous)?;
            return Ok(Some(SourceUpdate::Capture(
                marker.clone(),
                CaptureUpdate::Staged(receipt),
            )));
        }
    }
    Ok(None)
}

fn release_legacy_archive_fence(
    memory: &dyn MemoryStore,
    binding: &CaptureBinding,
    summary: &SessionSummary,
    history: &History,
    authority: &Authority,
) -> Result<bool> {
    for capture in authority
        .receipts
        .iter()
        .filter_map(|row| row.capture.as_ref())
    {
        if let Some(receipt) = &capture.receipt {
            let turn = history
                .turns
                .get(capture.turn_index)
                .context("copied turn is unavailable")?;
            let rows = capture.verified_rows(turn)?;
            return memory.release_legacy_archive_fence(
                binding,
                &summary.id,
                rows.first().map(|row| (receipt, row.message_uid.as_str())),
            );
        }
    }
    memory.release_legacy_archive_fence(binding, &summary.id, None)
}

enum SourceUpdate {
    Moved(String, bool),
    Capture(PendingMemoryCapture, CaptureUpdate),
    Rewind {
        event_id: String,
        resulting_head: Option<[u8; 32]>,
    },
}

fn install_source_update(authority: &mut Authority, update: SourceUpdate) -> Result<()> {
    match update {
        SourceUpdate::Moved(id, source) => {
            let row = authority
                .source_moves
                .iter_mut()
                .find(|m| m.id == id)
                .context("Move was removed")?;
            if let Some(work) = row.work.as_mut() {
                if source {
                    work.source_work = false;
                } else {
                    work.destination_work = false;
                }
                if !work.source_work && !work.destination_work {
                    row.work = None;
                }
            }
            Ok(())
        }
        SourceUpdate::Capture(marker, update) => install_capture_update(authority, &marker, update),
        SourceUpdate::Rewind {
            event_id,
            resulting_head,
        } => {
            let pending = authority
                .source_rewinds
                .iter_mut()
                .find(|row| !row.acknowledged)
                .filter(|row| row.event_id == event_id)
                .context("committed rewind changed")?;
            pending.acknowledged = true;
            pending.resulting_head = resulting_head;
            Ok(())
        }
    }
}

enum CaptureUpdate {
    Staging,
    Staged(mercury_engine::memory_capture::CaptureReceipt),
    Settled,
}

fn install_capture_update(
    authority: &mut Authority,
    marker: &PendingMemoryCapture,
    update: CaptureUpdate,
) -> Result<()> {
    let saved = authority
        .receipts
        .iter_mut()
        .find(|admission| admission.id == marker.admission_id)
        .and_then(|admission| admission.capture.as_mut())
        .context("committed memory marker was removed")?;
    ensure!(
        saved == marker,
        "committed memory marker changed during staging"
    );
    match update {
        CaptureUpdate::Staging => saved.staging = true,
        CaptureUpdate::Staged(receipt) => {
            saved.receipt = Some(receipt);
            saved.staging = false;
        }
        CaptureUpdate::Settled => saved.settled = true,
    }
    Ok(())
}

const ENDED: &str = "gateway-memory-ended";

/// Keep the terminal capture fence even when the plugin is disabled.
pub(super) fn source_ended(directory: &Path) -> bool {
    directory.join(ENDED).try_exists().unwrap_or(true)
}

impl Shared {
    fn terminal_memory_source(&self, id: &str) -> Result<bool> {
        let deletion = self.library.memory_deletion_source(id)?;
        if self.requires_governed_memory()? {
            return Ok(false);
        }
        let Some(slot) = self.memory.slot_for_audience(deletion.roster.as_ref())? else { return Ok(false) };
        Ok(slot.with_selected(|memory| memory.terminal_source(id, &self.provider())).transpose()?.unwrap_or(false))
    }

    pub(super) async fn deliver_memory_deletion(
        self: &Arc<Self>,
        session_id: &str,
    ) -> Result<bool> {
        let shared = self.clone();
        let session_id = session_id.to_owned();
        tokio::task::spawn_blocking(move || -> Result<bool> {
            if !shared
                .library
                .pending_memory_deletions()?
                .contains(&session_id)
            {
                return Ok(true);
            }
            let synced = shared.terminal_memory_source(&session_id)?;
            if synced {
                shared.library.acknowledge_memory_deletion(&session_id)?;
            }
            Ok(synced)
        })
        .await?
    }
}

pub(super) struct CaptureSources(pub Library);

fn eligible_source(summary: &SessionSummary, binding: Option<&CaptureBinding>) -> bool {
    !summary.archived
        && !source_ended(&summary.directory)
        && matches!(summary.source, SessionSource::Native)
        && binding.is_none_or(|binding| summary.project_id == binding.project_id)
}

impl MemorySources for CaptureSources {
    fn check_session(&self, session_id: &str, binding: &CaptureBinding) -> Result<()> {
        use mercury_engine::settings::{MemoryProvider, ProfileSettings};
        let summary = self.0.session(session_id)?;
        let profile = match self.0.active_roster_audience(&summary)? {
            Some(mercury_library::RosterAudience::Bot { profile_name, .. }) => self.0.bot_profile(&profile_name)?,
            Some(mercury_library::RosterAudience::Group { .. }) => anyhow::bail!("Group memory uses its registered protected owner"),
            None => self.0.root().to_owned(),
        };
        let settings = ProfileSettings::load(&profile)?;
        ensure!(
            settings.memory_tool
                && settings.memory_provider.resolve(true) == MemoryProvider::Reliquary,
            "Native memory is disabled"
        );
        ensure!(
            eligible_source(&summary, Some(binding))
                && Settings::read(&summary.directory)?.memory_binding.as_ref() == Some(binding),
            "Native session binding is unavailable"
        );
        Ok(())
    }

    fn check_ego_session(&self, session_id: &str, binding: Option<&CaptureBinding>) -> Result<()> {
        let summary = self.0.session(session_id)?;
        ensure!(
            summary.bot.is_none() && eligible_source(&summary, binding)
                && Settings::read(&summary.directory)?.memory_binding.as_ref() == binding,
            "Native Ego session binding is unavailable"
        );
        Ok(())
    }

    fn copied_source_change_pending(&self, session_id: &str) -> Result<bool> {
        if self
            .0
            .pending_memory_deletions()?
            .iter()
            .any(|id| id == session_id)
        {
            return Ok(true);
        }
        let Ok(summary) = self.0.session(session_id) else {
            return Ok(false);
        };
        Ok(read_committed(&summary)?
            .and_then(|record| record.authority)
            .is_some_and(|authority| {
                authority
                    .source_rewinds
                    .iter()
                    .any(|change| !change.acknowledged)
            }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A rewind applies to the open conversation, not only to its saved copy.
    #[tokio::test]
    async fn the_next_turn_after_a_rewind_neither_sends_nor_restores_removed_turns() {
        let requests = Arc::new(StdMutex::new(Vec::<String>::new()));
        let captured = requests.clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, Router::new().route("/v1/chat/completions", post(move |body: String| {
                lock(&captured).push(body);
                async {
                    ([(header::CONTENT_TYPE, "text/event-stream")],
                        "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
                }
            }))).await.unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        let gateway = Gateway::start(GatewayConfig::new(directory.path(), Config {
            kind: Default::default(),
            commandcode_env_zdr: None, endpoint_protocol: None,
            cliproxyapi: None,
            base_url: format!("http://{address}/v1"), model: "fixture".into(), api_key: String::new(),
        })).await.unwrap();
        let shared = &gateway.shared;
        let peer = Peer { id: "rewinder".into(), events: Arc::default(), stop: CancellationToken::new(), canonical: true, local_native: true, provider_admin: true, verified_identity: None, member: None, principal: None, allow_unattached: false };
        let created = shared.create(&json!({"source":"gui"}), &peer).await.unwrap_or_else(|e| panic!("{}", e.message));
        let sid = created["session_id"].as_str().unwrap().to_owned();
        let session = shared.session(&sid).await.unwrap_or_else(|e| panic!("{}", e.message));
        peer.subscribe(&session, &sid);
        let say = async |text: &str| {
            shared.submit(&json!({"session_id":sid,"text":text,"submission_id":text}), &peer).await.unwrap_or_else(|e| panic!("{}", e.message));
            tokio::time::timeout(Duration::from_secs(10), async {
                while lock(&session.view).running { tokio::time::sleep(Duration::from_millis(10)).await; }
            }).await.unwrap();
        };
        for text in ["kept-turn", "removed-turn-one", "removed-turn-two"] { say(text).await; }
        // A Python memory provider had not received the last turn yet.
        {
            let mut view = lock(&session.view);
            let mut next = view.authority.clone();
            next.receipts.back_mut().unwrap().python_delivery = Some(python_memory::PythonDelivery::Pending);
            next.persist(&session.writer, None).unwrap();
            view.authority = next;
        }
        let before = shared.snapshot(&session, &peer, false);
        shared.mutate(&json!({"session_id":sid,"operation":"rewind","request_id":"once","payload":{"keep_turns":1},
            "expected_revision":before["revision"],"expected_generation":before["execution_generation"]}), &peer, true)
            .await.unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(lock(&session.view).authority.receipts.back().unwrap().python_delivery, Some(python_memory::PythonDelivery::Ineligible));
        lock(&requests).clear();
        say("after-rewind").await;
        assert!(!lock(&requests).iter().any(|body| body.contains("removed-turn")), "{requests:?}");
        let saved = mercury_engine::conversation_json(&session.dir).unwrap().unwrap();
        let prompts: Vec<_> = saved["turns"].as_array().unwrap().iter().map(|turn| turn["prompt"].as_str().unwrap()).collect();
        assert_eq!(prompts, ["kept-turn", "after-rewind"]);
        // Each turn has a prompt and an answer. Rows 3 through 6 belonged to removed turns.
        let url = format!("{}/api/sessions/{sid}/messages", gateway.http_url());
        let client = reqwest::Client::new();
        let read = async |suffix: &str| client.get(format!("{url}{suffix}"))
            .bearer_auth(gateway.token()).send().await.unwrap();
        assert_eq!(read("/3").await.status(), StatusCode::NOT_FOUND);
        let current = read("").await.json::<Value>().await.unwrap();
        let ids = |rows: &[Value]| rows.iter().map(|row| row["row_id"].as_u64().unwrap()).collect::<Vec<_>>();
        assert_eq!(ids(current["messages"].as_array().unwrap()), [1, 2, 7, 8]);
        assert_eq!(read("/7").await.json::<Value>().await.unwrap()["message"]["content"], "after-rewind");
        assert_eq!(read("/6").await.status(), StatusCode::NOT_FOUND);
        let newest = read("?order=latest&limit=2").await.json::<Value>().await.unwrap();
        assert_eq!(ids(newest["messages"].as_array().unwrap()), [7, 8]);
        let cursor = newest["pagination"]["next_cursor"].as_str().unwrap();
        let older = read(&format!("?order=latest&limit=2&before_cursor={cursor}"))
            .await.error_for_status().unwrap().json::<Value>().await.unwrap();
        assert_eq!(ids(older["messages"].as_array().unwrap()), [1, 2]);
        assert_eq!(older["pagination"]["has_more"], false);

        // Replay the last admission as the active run with an out-of-date epoch.
        let admission = {
            let mut view = lock(&session.view);
            let id = view.authority.receipts.back().unwrap().id.clone();
            view.running = true;
            view.current_admission = Some(id.clone());
            id
        };
        let replay = shared.http_run_snapshot(&sid, &admission, 0, Some("stale")).await.unwrap();
        assert_eq!(ids(replay["messages"].as_array().unwrap()), [7, 8]);
        {
            let mut view = lock(&session.view);
            view.running = false;
            view.current_admission = None;
        }

        // Crossing the first rewind must carry its gap forward even after reopening.
        let before = shared.snapshot(&session, &peer, false);
        shared.mutate(&json!({"session_id":sid,"operation":"rewind","request_id":"again","payload":{"keep_turns":0},
            "expected_revision":before["revision"],"expected_generation":before["execution_generation"]}), &peer, true)
            .await.unwrap_or_else(|e| panic!("{}", e.message));
        say("replacement").await;
        let saved = read_record(&session.dir).unwrap();
        assert_eq!(ids(&transcript(&sid, &saved.history, saved.authority.as_ref())), [9, 10]);
        assert_eq!(read("/7").await.status(), StatusCode::NOT_FOUND);
        assert_eq!(read("/9").await.json::<Value>().await.unwrap()["message"]["content"], "replacement");
        assert_eq!(read(&format!("?order=latest&limit=2&before_cursor={cursor}")).await.status(), StatusCode::BAD_REQUEST);
        gateway.shutdown().await.unwrap();
        server.abort();
    }
}

impl Authority {
    /// Never reuse row IDs cached by Show all or Copy. If a later rewind cuts
    /// past an earlier gap, both sets of retired IDs precede the next new turn.
    pub(super) fn transcript_gaps(&self) -> BTreeMap<usize, usize> {
        let mut gaps = BTreeMap::new();
        let mut boundary = usize::MAX;
        for rewind in self.source_rewinds.iter().rev() {
            boundary = boundary.min(rewind.kept_turns);
            *gaps.entry(boundary).or_default() += rewind.removed_rows;
        }
        gaps
    }

    pub(super) fn moved_capture(&self, generation: u64) -> bool {
        self.source_moves
            .last()
            .is_some_and(|m| generation <= m.generation.max(m.admitted_through))
    }

    pub(super) fn move_generation(&self) -> u64 {
        self.source_moves.last().map_or(0, |m| m.generation)
    }

    fn move_head_after_rewinds(&self) -> Option<[u8; 32]> {
        self.source_moves.last().filter(|m| self.source_rewinds.last().is_none_or(|r|r.generation <= m.generation)).map(|m|m.head)
    }

    pub(super) fn current_source_head(&self) -> Option<[u8; 32]> {
        let rewind=self.source_rewinds.iter().rev().find(|r| r.acknowledged && r.generation>self.move_generation());
        let after=self.move_generation().max(rewind.map_or(0, |r|r.generation));
        self.receipts.iter().rev().filter(|r|r.generation>after)
            .find_map(|r|Some(r.capture.as_ref()?.receipt.as_ref()?.source_sha256))
            .or_else(||rewind.and_then(|r|r.resulting_head))
            .or_else(||self.source_moves.last().map(|m|m.head))
    }

    pub(super) fn unsettled_source(&self) -> bool {
        self.source_rewinds.iter().any(|r|!r.acknowledged) ||
            self.receipts.iter().any(|r|r.capture.as_ref().is_some_and(|c| !c.settled || c.receipt.is_none()))
    }
}
