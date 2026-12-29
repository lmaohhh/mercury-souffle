//! A correction belongs to one already-running turn, never to prompt admission.
use super::*;

#[derive(Default)]
pub(super) struct State {
    pending: Option<Arc<Request>>,
    in_flight: bool,
}

struct Request {
    connection: Arc<remote::Connection>,
    epoch: u64,
    sid: String,
    generation: u64,
    id: String,
    text: String,
    draft: Option<super::super::slash::ComposerDraft>,
    cancel: CancellationToken,
}

#[derive(Clone)]
pub(crate) struct Reply(Arc<Request>, Result<Value, String>);

impl State {
    pub(super) fn cancel(&mut self) {
        if let Some(request) = &self.pending {
            request.cancel.cancel();
        }
        self.in_flight = false;
    }

    pub(super) fn observe(&mut self, generation: u64, running: bool) {
        if self
            .pending
            .as_ref()
            .is_some_and(|r| !running || r.generation != generation)
        {
            self.cancel();
        }
    }
}

impl Drop for State {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn selected_connection(app: &Mercury, connection: &remote::Connection) -> bool {
    let Some(library) = &app.library else {
        return false;
    };
    remote::Route::selected(library.root(), &app.connections)
        .is_ok_and(|route| connection.matches(library.root(), &route))
}

impl Request {
    fn current_view(&self, app: &Mercury) -> bool {
        self.epoch == app.run_id
            && app.chat.sid.as_deref() == Some(&self.sid)
            && app
                .chat
                .connection
                .as_ref()
                .is_some_and(|c| Arc::ptr_eq(c, &self.connection))
            && selected_connection(app, &self.connection)
    }
}

fn accepting_turn(app: &Mercury) -> bool {
    app.running
        && app.chat.ready
        && app
            .chat
            .terminal_status
            .as_ref()
            .is_none_or(|(generation, _)| *generation < app.chat.generation)
}

impl Mercury {
    pub(crate) fn steer_gateway(&mut self, text: String, from_composer: bool) -> Task<Message> {
        if text.trim().is_empty() {
            self.note(tr("Use /steer <message>."));
            return Task::none();
        }
        // The correction RPC takes text only. Never detach files or rewrite the command into
        // an ordinary send. A non-composer command owns none of the main editor's attachments.
        if from_composer
            && (!self.draft_files.files.is_empty()
                || self.draft_files.pending != 0
                || self.draft_files.picking.is_some())
        {
            self.note(tr("Steering accepts text only. Remove or finish attachments first; your draft was kept."));
            return Task::none();
        }
        if !accepting_turn(self) || self.chat.sid.is_none() {
            self.note(tr(
                "Steering needs a running reply in the selected chat. Your draft was kept.",
            ));
            return Task::none();
        }
        let Some(connection) = self.chat.connection() else {
            self.note(tr("Steering is unavailable on this connection. Your draft was kept; nothing was queued."));
            return Task::none();
        };
        if !selected_connection(self, &connection) || !connection.is_open() || connection.is_stock()
        {
            self.note(tr("Steering is unavailable on this connection. Your draft was kept; nothing was queued."));
            return Task::none();
        }
        let pending = self
            .chat
            .steering
            .pending
            .as_ref()
            .filter(|r| r.current_view(self) && r.generation == self.chat.generation);
        if self.chat.steering.in_flight && pending.is_some() {
            self.note(tr(
                "Waiting for the steering acknowledgement. Your draft was kept.",
            ));
            return Task::none();
        }
        // A lost acknowledgement can be retried without applying the same correction twice.
        // Receipts belong to the running generation, not to the following turn's queue.
        let id = pending
            .filter(|r| r.text == text)
            .map(|r| r.id.clone())
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        self.chat.steering.cancel();
        let request = Arc::new(Request {
            connection,
            epoch: self.run_id,
            sid: self
                .chat
                .sid
                .clone()
                .expect("a ready running chat has an ID"),
            generation: self.chat.generation,
            id,
            text,
            draft: from_composer.then(|| super::super::slash::ComposerDraft::capture(self)),
            cancel: CancellationToken::new(),
        });
        self.chat.steering.pending = Some(request.clone());
        self.chat.steering.in_flight = true;
        Task::perform(
            async move {
                let result = request
                    .connection
                    .steer_request(
                        &request.sid,
                        request.generation,
                        &request.text,
                        &request.id,
                        &request.cancel,
                    )
                    .await;
                Reply(request, result)
            },
            Message::Steered,
        )
    }

    pub(crate) fn finish_steering(&mut self, reply: Reply) -> Task<Message> {
        let Reply(request, result) = reply;
        if !self
            .chat
            .steering
            .pending
            .as_ref()
            .is_some_and(|r| Arc::ptr_eq(r, &request))
        {
            return Task::none();
        }
        self.chat.steering.in_flight = false;
        if !request.current_view(self) {
            return Task::none();
        }
        if request.cancel.is_cancelled()
            || !accepting_turn(self)
            || request.generation != self.chat.generation
        {
            self.note(tr("The reply or connection changed before steering was confirmed. Your draft was kept."));
            return Task::none();
        }
        let value = match result {
            Ok(value) => value,
            Err(error) => {
                self.error(error);
                return Task::none();
            }
        };
        if value["status"] != "accepted"
            || value["execution_generation"].as_u64() != Some(request.generation)
        {
            self.error(tr(
                "The gateway did not confirm steering. Your draft was kept; nothing was queued.",
            ));
            return Task::none();
        }
        self.chat.steering.pending = None;
        if request
            .draft
            .as_ref()
            .is_some_and(|draft| draft.current(self))
        {
            self.composer = text_editor::Content::new();
            self.advance_draft_epoch();
            self.slash.reset_picker();
            if let Err(error) = self.save_draft() {
                self.error(error);
                return Task::none();
            }
        }
        self.note(tr(
            "Steering accepted for the running reply. This is not a queued follow-up.",
        ));
        Task::none()
    }
}
