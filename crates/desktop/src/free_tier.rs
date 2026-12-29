//! Nous guest access is created only by the explicit Accounts action.
//! Checking eligibility or refreshing status never opens an account.
use crate::i18n::tr;
use super::{Mercury, Message, Screen, settings};
use mercury_engine::{Config, free_tier::{FreeTier, Install, Status}, portal};
use iced::{Subscription, Task};
use serde_json::{Value, json};
use std::{fmt, time::Duration};

const NOTICE: &str = "Free Nous inference is now available. Sign in with a Nous account to unlock more models and tools.";

#[derive(Clone)]
pub enum Action {
    OptIn,
    Claimed(Result<Status, String>),
    Refresh,
    SignIn,
    /// While a free-tier turn runs: ask the gateway whether it is waiting on a browser check.
    Poll,
    Polled(Result<Value, String>),
}
impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OptIn => "FreeTierOptIn",
            Self::Claimed(_) => "FreeTierClaimed", Self::Refresh => "FreeTierRefresh", Self::SignIn => "FreeTierSignIn",
            Self::Poll => "FreeTierPoll", Self::Polled(_) => "FreeTierPolled",
        })
    }
}

#[derive(Default)]
pub struct State {
    pub(super) claiming: bool,
    pub status: Option<Status>,
    /// The check last put in front of the user, so each attempt opens once.
    opened: Option<(String, u32)>,
}

impl State {
    /// A signed-out user who should see the standing Sign in: the free tier carries inference, or an
    /// identity exists without it.
    pub fn sign_in_open(&self) -> bool { self.status.as_ref().is_some_and(|status| status.available || status.has_guest) }
    pub fn subscription(&self, running: bool) -> Subscription<Message> {
        if running && self.status.as_ref().is_some_and(|status| status.available) {
            iced::time::every(Duration::from_secs(2)).map(|_| Message::FreeTier(Action::Poll))
        } else {
            Subscription::none()
        }
    }
}

/// What the free tier needs to know about this window's provider.
pub fn install(config: &Config) -> Install {
    Install { signed_in: portal::is_available(), provider_configured: !portal::is_portal(&config.base_url) || !config.api_key.is_empty() }
}

/// This OS user's first launch (an empty data directory): reserve the trial before the app writes
/// anything there.
pub fn reserve_on_first_launch() {
    let Ok(dir) = mercury_engine::Session::default_dir() else { return };
    if std::fs::read_dir(&dir).map_or(true, |mut entries| entries.next().is_none())
        && let Ok(tier) = FreeTier::local() {
        let _ = tier.reserve();
    }
}

/// A saved reservation only means that the user may choose the trial.
pub fn boot(config: &Config) -> (State, Task<Message>) {
    let status = FreeTier::local().ok().map(|tier| tier.status(install(config)));
    (State { status, ..State::default() }, Task::none())
}

pub(super) fn offered(app: &Mercury) -> bool {
    app.free_tier.status.as_ref().is_some_and(|status| status.enabled && !status.has_guest)
        && !app.portal_connected && !app.portal_starting && app.portal_login.is_none()
        && app.is_portal() && app.config.api_key.is_empty()
}

fn opt_in(app: &mut Mercury) -> Task<Message> {
    if !offered(app) || app.free_tier.claiming || app.running || app.screen != Screen::Provider
        || app.settings_view != settings::View::Accounts { return Task::none(); }
    let Ok(tier) = FreeTier::local() else { return Task::none() };
    let current = install(&app.config);
    if tier.blocker(current).is_some() { return settle(app, tier.status(current)); }
    app.free_tier.claiming = true;
    Task::perform(async move { tier.claim(current, true).await.map_err(|e| e.to_string()) },
        |result| Message::FreeTier(Action::Claimed(result)))
}

#[test]
fn souffle_privacy_boot_never_registers_a_guest() {
    if !crate::interaction_tests::in_profile_with(&[("MERCURY_TEST_CAPTURE", "1")]) { return; }
    FreeTier::local().unwrap().reserve().unwrap();
    let config = Config { kind: Default::default(), commandcode_env_zdr: None, endpoint_protocol: None, cliproxyapi: None,
        base_url: portal::INFERENCE.into(), model: portal::AUTO_MODEL.into(), api_key: String::new() };
    let (state, task) = boot(&config);
    assert!(state.status.unwrap().enabled);
    assert!(iced_runtime::task::into_stream(task).is_none());
    assert!(!state.claiming);
}

pub fn update(app: &mut Mercury, action: Action) -> Task<Message> {
    match action {
        Action::OptIn => opt_in(app),
        Action::Claimed(result) => {
            app.free_tier.claiming = false;
            match result {
                Ok(status) => settle(app, status),
                Err(error) => { app.error(error); Task::none() }
            }
        }
        Action::Refresh => match FreeTier::local() {
            Ok(tier) => settle(app, tier.status(install(&app.config))),
            Err(_) => Task::none(),
        },
        Action::SignIn => {
            let _ = app.update(Message::Navigate(Screen::Provider));
            app.update(Message::SettingsView(settings::View::Accounts))
        }
        Action::Poll => match app.chat_connection() {
            Ok(conn) => Task::perform(async move { conn.request("free_tier.status", json!({})).await }, |result| Message::FreeTier(Action::Polled(result))),
            Err(_) => Task::none(),
        },
        Action::Polled(Ok(status)) => {
            let challenge = &status["challenge"];
            if let (Some(url), Some(attempt)) = (challenge["url"].as_str(), challenge["attempt"].as_u64()) {
                let key = (url.to_owned(), attempt as u32);
                if app.free_tier.opened.as_ref() != Some(&key) {
                    app.free_tier.opened = Some(key);
                    app.note(challenge["message"].as_str().unwrap_or(tr("Finish the quick check in your browser.")));
                    return app.update(Message::Link(url.to_owned()));
                }
            }
            Task::none()
        }
        Action::Polled(Err(_)) => Task::none(),
    }
}

/// Keep the answer, and show the availability notice once per identity.
fn settle(app: &mut Mercury, status: Status) -> Task<Message> {
    if status.notice_pending && FreeTier::local().and_then(|tier| tier.ack_notice()).unwrap_or(false) {
        app.note(tr(NOTICE));
    }
    app.free_tier.status = Some(Status { notice_pending: false, ..status });
    Task::none()
}

#[cfg(test)]
pub(super) fn assert_explicit_guest_request(app: &mut Mercury) {
    let _ = app.update(Message::Onboarding(super::onboarding::Action::Close));
    let _ = app.update(Message::SettingsView(settings::View::Accounts));
    assert!(crate::interaction_tests::element_texts(app.view()).iter().any(|label| label == "Create Nous guest account"));
    assert!(!app.free_tier.claiming);
    // Do not poll the request: this is an isolated UI test, never a live signup.
    let request = app.update(Message::FreeTier(Action::OptIn));
    assert!(app.free_tier.claiming && iced_runtime::task::into_stream(request).is_some());
    let duplicate = app.update(Message::FreeTier(Action::OptIn));
    assert!(iced_runtime::task::into_stream(duplicate).is_none());
    assert!(app.free_tier.claiming);
    assert!(iced_runtime::task::into_stream(update(app, Action::OptIn)).is_none());
}
