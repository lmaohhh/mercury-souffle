//! Cross-client sync: every window and process on one library (secondary
//! "Open in new window" windows, scheduled runs, webhooks, the quick-entry
//! window, a second launch) writes through the same catalog, so a chat made,
//! renamed, archived or advanced elsewhere shows up here. A 2-second tick
//! reloads the chat list when the catalog's revision moves, off the UI thread.
//! An open chat's transcript needs no polling: each conversation is
//! locked to the one window that has it open, so nobody else writes it.
use super::Mercury;

pub(super) fn subscription() -> iced::Subscription<super::Message> {
    iced::time::every(std::time::Duration::from_secs(2)).map(|_| super::Message::SyncTick)
}

pub(super) fn tick(app: &mut Mercury) -> iced::Task<super::Message> {
    if app.library.is_none() {
        return iced::Task::none();
    }
    super::notifications::refresh(app);
    // The catalog look opens the profile database, which a writer in another window can hold
    // briefly: it runs off the UI thread and skips while an earlier one is still out.
    app.tick_catalog()
}

#[cfg(test)]
mod tests {
    use super::super::*;
    #[test]
    fn a_chat_made_in_another_window_shows_up_here() {
        if !crate::interaction_tests::in_isolated_profile() {
            return;
        }
        let (mut app, _) = Mercury::new();
        let root = app.library.as_ref().unwrap().root().to_owned();
        // This window holds no chat, so the other process may reuse the empty one it made at launch.
        app.current = None; app.session = None;
        app.refresh_sessions();
        super::tick(&mut app);
        // Another process opens the same library and makes a chat.
        std::thread::sleep(std::time::Duration::from_millis(20));
        let other = mercury_library::Library::open(&root).unwrap();
        let made = other.create_session(None, None).unwrap();
        other.rename_session(&made.id, "Made elsewhere").unwrap();
        mercury_engine::Session::open(&made.directory).unwrap().record_turn(mercury_engine::Turn { guards: Default::default(), message_times: vec![], context: String::new(), attachments: vec![], prompt: "Hi".into(),
            model: "m".into(), entries: vec![mercury_engine::Entry::Assistant { continuation: None, text: "Hello".into(), calls: vec![] }], status: mercury_engine::Status::Complete }).unwrap();
        other.touch_session(&made.id).unwrap();
        assert!(!app.sessions.iter().any(|s| s.id == made.id));
        super::tick(&mut app);
        assert!(app.sessions.iter().any(|s| s.id == made.id && s.title == "Made elsewhere"), "the other window's chat is listed");
    }
}
