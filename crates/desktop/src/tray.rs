//! The rail's bell and its tray (discovery/notification-tray.tsx, tray-items.tsx, Figma E6
//! 18677:29931): what the app has to tell you, one row per item in one card, then the introduction's
//! way back and Mark all read. A dot on the bell while an item has news you have not seen; opening
//! the tray sees it, and the rows that were new say so until it closes or Mark all read clears them.
//! A row's × clears it until it has news again. Seen and cleared news are kept in the data folder.
//!
//! The native tray shows updates, the introduction and an unanswered check-in.
use crate::i18n::tr;
mod anchor;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod anchor_tests;
use super::{Mercury, Message, Session, onboarding, settings, updates};
use crate::appearance::text;
use crate::portal_shell::roles;
use crate::ui::{icon, medium};
use iced::{
    Alignment, Border, Color, Element, Event, Fill, Padding, Shadow, Subscription, Task, Vector,
    widget::{Scrollable, Space, button, column, container, mouse_area, row, scrollable, stack, tooltip},
};
use serde::{Deserialize, Serialize};
use std::{collections::{BTreeMap, HashSet}, path::PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Item { AppUpdate, Introduction, CheckIn }

impl Item {
    const ALL: [Self; 3] = [Self::AppUpdate, Self::Introduction, Self::CheckIn];
    fn id(self) -> &'static str { match self { Self::AppUpdate => "app-update", Self::Introduction => "first-time-splash", Self::CheckIn => "check-in" } }
}

#[derive(Clone, Debug)]
pub(super) enum Action { Toggle, Close, Anchor(u64, Option<iced::Rectangle>), Relayout, WindowChanged(iced::window::Id), Run(Item), Clear(Item), MarkAllRead, /** A press on the tray itself, which keeps it open. */ Hold }

/// What has been seen and cleared, by item id: the news each was at.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    seen: BTreeMap<String, String>,
    #[serde(default)]
    cleared: BTreeMap<String, String>,
}

#[derive(Default)]
pub(super) struct State {
    pub open: bool,
    anchor: Option<iced::Rectangle>,
    revision: u64,
    /// What was new when the tray opened: seeing it clears the bell, not the rows' marks.
    new_on_open: HashSet<Item>,
    saved: Saved,
}

fn path() -> Option<PathBuf> { Session::default_dir().ok().map(|dir| dir.join("notification-tray.json")) }

impl State {
    pub fn load() -> Self {
        let saved = path().and_then(|path| std::fs::read(path).ok()).and_then(|bytes| serde_json::from_slice(&bytes).ok()).unwrap_or_default();
        Self { saved, ..Self::default() }
    }
    fn close(&mut self) {
        self.open = false;
        self.anchor = None;
        self.revision = self.revision.wrapping_add(1);
    }
    fn save(&self) {
        let Some(path) = path() else { return };
        if let Some(folder) = path.parent() && std::fs::create_dir_all(folder).is_ok()
            && let Ok(file) = tempfile::NamedTempFile::new_in(folder)
            && serde_json::to_writer(file.as_file(), &self.saved).is_ok() {
            let _ = file.persist(path);
        }
    }
}

const SIDEBAR: &str = "reading.sidebar";

pub(crate) fn sidebar_scroll<'a>(
    body: impl Into<Element<'a, Message>>,
    reading: bool,
) -> Scrollable<'a, Message> {
    let body = scrollable(body).height(iced::Fill);
    if reading {
        body.id(SIDEBAR)
            .on_scroll(|_| Message::Tray(Action::Relayout))
    } else {
        body
    }
}

pub(crate) fn subscription(app: &Mercury) -> Subscription<Message> {
    if app.reading && app.tray.open {
        iced::event::listen_with(window_event)
    } else {
        Subscription::none()
    }
}

pub(super) fn window_event(
    event: Event,
    _: iced::event::Status,
    window: iced::window::Id,
) -> Option<Message> {
    match event {
        Event::Window(iced::window::Event::Resized(_) | iced::window::Event::Rescaled(_)) => {
            Some(Message::Tray(Action::WindowChanged(window)))
        }
        _ => None,
    }
}

pub(crate) fn before_update(app: &mut Mercury, message: &Message) {
    if !app.reading || !app.tray.open {
        return;
    }
    let changed = match message {
        Message::WindowFrame(crate::window_frame::Action::Resized(id))
        | Message::Tray(Action::WindowChanged(id)) => Some(*id) == app.webview.window,
        Message::Tray(Action::Relayout)
        | Message::FlipPanes
        | Message::ToggleSidebar
        | Message::ToggleLayout
        | Message::Reading(_)
        | Message::Appearance(_)
        | Message::PortalLayout { .. }
        | Message::PortalArtwork(_)
        | Message::Navigate(_)
        | Message::Hud(_)
        | Message::WindowId(_) => true,
        _ => false,
    };
    if changed {
        app.tray.close();
    }
}

pub(super) fn close_on_toggle(app: &Mercury) -> bool {
    app.tray.open || (app.reading && app.hud.on)
}

pub(super) fn apply(app: &mut Mercury, revision: u64, bounds: Option<iced::Rectangle>) {
    if app.reading && !app.hud.on && app.tray.open && revision == app.tray.revision {
        app.tray.anchor = bounds;
    }
}

/// Each item's news while it has any: a newer update is news again.
fn news(app: &Mercury, item: Item) -> Option<String> {
    match item {
        Item::AppUpdate => app.updates.update.as_ref().map(|update| update.version.clone()),
        Item::Introduction => (!app.onboarding.open && onboarding::completed(app)).then(|| "v1".to_owned()),
        // The check-in Dismiss put away, until it is answered.
        Item::CheckIn => super::starter::check_in_reopenable(app).then(|| "v1".to_owned()),
    }
}

/// The rows the tray lists, in order: items with news the person has not cleared.
fn listed(app: &Mercury) -> Vec<(Item, String)> {
    Item::ALL.into_iter().filter_map(|item| {
        let news = news(app, item)?;
        (app.tray.saved.cleared.get(item.id()) != Some(&news)).then_some((item, news))
    }).collect()
}

fn unseen(app: &Mercury) -> HashSet<Item> {
    listed(app).into_iter().filter(|(item, news)| app.tray.saved.seen.get(item.id()) != Some(news)).map(|(item, _)| item).collect()
}

/// The dot on the bell.
pub(super) fn has_news(app: &Mercury) -> bool { !unseen(app).is_empty() }

pub(super) const TRIGGER: &str = "notifications.trigger";

pub(super) fn update(app: &mut Mercury, action: Action) -> Task<Message> {
    match action {
        Action::Toggle if close_on_toggle(app) => app.tray.close(),
        Action::Toggle => {
            app.tray.new_on_open = unseen(app);
            for (item, news) in listed(app) { app.tray.saved.seen.insert(item.id().into(), news); }
            app.tray.save();
            app.tray.open = true;
            app.tray.anchor = None;
            app.tray.revision = app.tray.revision.wrapping_add(1);
            if app.reading {
                let revision = app.tray.revision;
                return iced::advanced::widget::operate(anchor::FindTrigger::new(TRIGGER))
                    .map(move |bounds| Message::Tray(Action::Anchor(revision, bounds)));
            }
        }
        Action::Anchor(revision, bounds) => apply(app, revision, bounds),
        Action::Close => app.tray.close(),
        // The app-level pre-update hook invalidates these before dispatch.
        Action::Relayout | Action::WindowChanged(_) => {},
        Action::MarkAllRead => app.tray.new_on_open.clear(),
        Action::Hold => {}
        Action::Clear(item) => {
            if let Some(news) = news(app, item) {
                app.tray.saved.cleared.insert(item.id().into(), news);
                app.tray.save();
            }
            app.tray.new_on_open.remove(&item);
        }
        Action::Run(item) => {
            app.tray.close();
            return match item {
                // About shows the update; the download starts at once, as upstream's Update does.
                Item::AppUpdate => {
                    let _ = app.update(Message::Navigate(super::Screen::Provider));
                    let _ = app.update(Message::SettingsView(settings::View::About));
                    app.update(Message::Updates(updates::Action::Download))
                }
                Item::Introduction => { app.onboarding.open = true; Task::none() }
                Item::CheckIn => app.update(Message::Starter(super::starter::Action::CheckInReopen)),
            };
        }
    }
    Task::none()
}

/// The rail's bell: the tray's trigger, with the news dot.
pub(super) fn bell<'a>(app: &Mercury, face: Element<'a, Message>) -> Element<'a, Message> {
    let face = container(face).id(TRIGGER).into();
    if !has_news(app) { return face; }
    let (brand, ring) = (crate::shell_art::accent().fill(), roles::Discovery::new(app.reading, app.dark).background());
    let dot = container(Space::new().width(8).height(8)).style(move |_| container::Style {
        background: Some(brand.into()), border: Border { radius: 4.0.into(), width: 1.5, color: ring }, ..Default::default()
    });
    stack![face, container(dot).width(Fill).align_right(Fill).padding(Padding { top: 5.0, right: 5.0, ..Padding::ZERO })].into()
}

/// One row (TrayCard): the glyph, the title with its New badge and its line, the action with its
/// chevron, then the × that clears it.
fn card<'a>(item: Item, unseen: bool, renamed: bool, surface: roles::Discovery) -> Element<'a, Message> {
    let (glyph, title, line, action) = match item {
        Item::AppUpdate => ("zap", tr("Update available"), tr("Install when you’re ready"), tr("Update")),
        Item::Introduction if renamed => ("sparkle", tr("Mercury got a new look"), tr("New names, familiar concepts."), tr("Open")),
        Item::Introduction => ("sparkle", tr("Meet Mercury"), tr("See what your agent can do."), tr("Open")),
        Item::CheckIn => ("comment-discussion", tr("How’s Mercury going so far?"), tr("Keep going with what works, or try something new."), tr("Open")),
    };
    let mut heading = row![text(title).size(14).color(surface.ink(0.95))].spacing(8).align_y(Alignment::Center);
    if unseen {
        let brand = crate::shell_art::accent().fill();
        heading = heading.push(container(text(tr("New")).size(10).font(medium()).color(Color::WHITE)).padding([1, 6])
            .style(move |_| crate::ui::panel(brand, 3.0, None)));
    }
    let run = button(row![text(action).size(13).font(medium()), icon("chevron-right", 11, surface.ink(0.7))].spacing(3).align_y(Alignment::Center))
        .padding([4, 6]).on_press(Message::Tray(Action::Run(item)))
        .style(move |_, status| button::Style { background: matches!(status, button::Status::Hovered).then(|| surface.ink(0.06).into()),
            text_color: surface.ink(0.95), border: Border { radius: 3.0.into(), ..Default::default() }, ..Default::default() });
    let clear = tooltip(button(container(icon("close", 11, surface.ink(0.55))).center_x(22).center_y(22)).padding(0)
        .on_press(Message::Tray(Action::Clear(item)))
        .style(move |_, status| button::Style { background: matches!(status, button::Status::Hovered).then(|| surface.ink(0.07).into()),
            border: Border { radius: 3.0.into(), ..Default::default() }, ..Default::default() }), text(tr("Dismiss")).size(11), tooltip::Position::Top);
    row![
        icon(glyph, 16, surface.ink(0.6)),
        column![heading, text(line).size(12).color(surface.ink(0.55))].spacing(3).width(Fill),
        run, clear,
    ].spacing(16).align_y(Alignment::Center).padding([12, 0]).into()
}

#[test]
fn introduction_distinguishes_an_upgrade_from_a_fresh_install() {
    for (renamed, title) in [(true, "Mercury got a new look"), (false, "Meet Mercury")] {
        let labels = crate::interaction_tests::element_texts(card(Item::Introduction, false, renamed, roles::Discovery::new(false, false)));
        assert!(labels.iter().any(|label| label == title), "{labels:?}");
    }
}

/// The open tray. Reading measures its visible sidebar trigger; the portal rail keeps its
/// established bottom anchor. Command-palette opens without a visible trigger keep that fallback.
pub(super) fn popover(app: &Mercury, left: f32, bottom: f32) -> Option<Element<'_, Message>> {
    if !app.tray.open { return None; }
    let backdrop = mouse_area(container(Space::new().width(Fill).height(Fill)).width(Fill).height(Fill)).on_press(Message::Tray(Action::Close));
    let placed: Element<'_, Message> = if let Some(anchor) = app.tray.anchor.filter(|_| app.reading) {
        iced::widget::responsive(move |size| {
            let bounds = reading_popup_bounds(anchor, size);
            let panel = mouse_area(container(panel(app)).width(bounds.width)).on_press(Message::Tray(Action::Hold));
            container(container(iced::widget::scrollable(panel).height(iced::Length::Shrink)).max_height(bounds.height))
                .width(Fill).height(Fill).padding(Padding { left: bounds.x, top: bounds.y, right: 8.0, bottom: 8.0 }).into()
        }).into()
    } else {
        container(mouse_area(container(panel(app)).width(432)).on_press(Message::Tray(Action::Hold)))
            .width(Fill).height(Fill).align_bottom(Fill).padding(Padding { left, bottom, ..Padding::ZERO }).into()
    };
    Some(stack![backdrop, placed].into())
}

/// Beside the actual Inbox trigger, with viewport-limited width and scrollable height.
fn reading_popup_bounds(anchor: iced::Rectangle, size: iced::Size) -> iced::Rectangle {
    let width = 432.0_f32.min((size.width - 16.0).max(0.0));
    let right = anchor.x + anchor.width + 8.0;
    let preferred = if right + width <= size.width - 8.0 { right } else { anchor.x - width - 8.0 };
    let x = preferred.clamp(8.0, (size.width - width - 8.0).max(8.0));
    let y = anchor.y.clamp(8.0, (size.height - 8.0).max(8.0));
    iced::Rectangle { x, y, width, height: (size.height - y - 8.0).max(0.0) }
}

fn panel(app: &Mercury) -> Element<'_, Message> {
    let dark = app.dark;
    let surface = roles::Discovery::new(app.reading, dark);
    let rows = listed(app);
    let title = text(tr("Notifications & updates")).size(30).font(surface.title_font()).line_height(1.1);
    let title = if app.reading { title.color(surface.ink(0.95)) } else { title };
    let mut body = column![container(title).padding([0, 16])].spacing(24);
    if rows.is_empty() {
        body = body.push(container(text(tr("Nothing new right now.")).size(13).color(surface.ink(0.7))).padding([0, 16]));
    } else {
        let mut list = column![];
        for (index, (item, _)) in rows.iter().enumerate() {
            if index > 0 { list = list.push(container(Space::new().height(1)).width(Fill).style(move |_| crate::ui::panel(surface.ink(0.08), 0.0, None))); }
            list = list.push(card(*item, app.tray.new_on_open.contains(item), app.onboarding.kind == onboarding::Kind::Rename, surface));
        }
        body = body.push(container(list).padding([8, 16]).width(Fill).style(move |_| crate::ui::panel(surface.ink(0.04), 15.0, None)));
        let introduction = rows.iter().any(|(item, _)| *item == Item::Introduction);
        if introduction || !app.tray.new_on_open.is_empty() {
            let mut actions = row![].spacing(12);
            if introduction {
                let brand = crate::shell_art::accent().fill();
                actions = actions.push(button(container(text(tr("Open introduction")).size(14).font(medium())).center_y(44)).padding([0, 16])
                    .on_press(Message::Tray(Action::Run(Item::Introduction)))
                    .style(move |_, status| button::Style {
                        background: Some(if matches!(status, button::Status::Hovered) { crate::appearance::srgb_mix(brand, Color::WHITE, 0.12) } else { brand }.into()),
                        text_color: Color::WHITE, border: Border { radius: 6.0.into(), ..Default::default() }, ..Default::default() }));
            }
            if !app.tray.new_on_open.is_empty() {
                actions = actions.push(button(container(text(tr("Mark all read")).size(14).font(medium())).center_y(44)).padding([0, 16])
                    .on_press(Message::Tray(Action::MarkAllRead))
                    .style(move |_, status| button::Style { background: Some(surface.ink(if matches!(status, button::Status::Hovered) { 0.1 } else { 0.06 }).into()),
                        text_color: surface.ink(0.95), border: Border { radius: 6.0.into(), ..Default::default() }, ..Default::default() }));
            }
            body = body.push(container(actions).padding([0, 16]));
        }
        body = body.push(container(text(tr("Updates stay here until you clear them.")).size(12).font(surface.caption_font()).color(surface.ink(0.45))).padding([0, 16]));
    }
    container(body).width(Fill).padding([24, 16]).style(move |_| container::Style {
        background: Some(surface.background().into()),
        border: Border { radius: 8.0.into(), width: 1.0, color: surface.ink(0.1) },
        shadow: Shadow { color: Color { a: if dark { 0.45 } else { 0.16 }, ..Color::BLACK }, offset: Vector::new(0.0, 8.0), blur_radius: 28.0 },
        ..Default::default()
    }).into()
}
