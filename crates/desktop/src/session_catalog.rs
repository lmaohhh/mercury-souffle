//! All local lists for one refresh come from the same validated catalog, and one cached
//! snapshot serves every read until the catalog's revision moves.
use super::*;
use mercury_library::CatalogSnapshot;

#[derive(Default)]
pub(super) struct LocalSearch {
    query_revision: u64,
    context_revision: u64,
    running: bool,
    pending: Option<LocalSearchJob>,
    #[cfg(test)]
    scans: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

struct LocalSearchJob {
    request: LocalSearchRequest,
    library: Library,
}

#[derive(Clone)]
pub(super) struct LocalSearchRequest {
    query_revision: u64,
    context_revision: u64,
    run_id: u64,
    root: std::path::PathBuf,
    route: Option<remote::Route>,
    project_id: Option<String>,
    archive: ArchiveFilter,
    query: String,
    command_center: bool,
}

#[derive(Clone)]
pub(super) struct LocalSearchResult {
    catalog_revision: Option<i64>,
    stable_snapshot: bool,
    sessions: Result<Vec<SessionSummary>, String>,
    has_archived: bool,
    command_sessions: Option<Result<Vec<SessionSummary>, String>>,
}

/// One cached view of the catalog behind every list, count and hint in the UI. The revision is
/// the last one this window observed; the snapshot answers every read until the revision
/// moves, so a burst of refreshes shares one parse. A generation guards off-thread reloads:
/// only the newest look at the same library is applied.
#[derive(Default)]
pub(super) struct CatalogCache {
    snapshot: Option<std::sync::Arc<CatalogSnapshot>>,
    /// The revision `snapshot` was taken at, read before its parse so the cache never claims a
    /// newer catalog than it holds.
    revision: Option<i64>,
    root: Option<std::path::PathBuf>,
    /// Bumped by every off-thread look; a reply that no longer matches is dropped.
    generation: u64,
    /// A look is in flight; the sync tick skips its next look until the reply lands.
    reloading: bool,
    #[cfg(test)]
    loads: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl CatalogCache {
    /// The cached snapshot while it still describes this library's catalog.
    fn current(&self, library: &Library) -> Option<std::sync::Arc<CatalogSnapshot>> {
        let cached = self.snapshot.as_ref()?;
        (self.root.as_deref() == Some(library.root())
            && library.catalog_revision() == self.revision)
            .then(|| cached.clone())
    }

    /// Cache one freshly parsed snapshot and share it.
    fn remember(
        &mut self,
        library: &Library,
        revision: Option<i64>,
        snapshot: CatalogSnapshot,
    ) -> std::sync::Arc<CatalogSnapshot> {
        #[cfg(test)]
        self.loads
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let snapshot = std::sync::Arc::new(snapshot);
        self.root = Some(library.root().to_owned());
        self.revision = revision;
        self.snapshot = Some(snapshot.clone());
        snapshot
    }

    /// Keep a reload's find, unless the UI has since read something at least as new.
    fn accept(
        &mut self,
        library: &Library,
        revision: Option<i64>,
        snapshot: std::sync::Arc<CatalogSnapshot>,
    ) {
        if revision >= self.revision {
            self.root = Some(library.root().to_owned());
            self.revision = revision;
            self.snapshot = Some(snapshot);
        }
    }
}

/// One off-thread catalog look, asked for by the sync tick or a finished import.
#[derive(Clone)]
pub(crate) struct CatalogLook {
    generation: u64,
    root: std::path::PathBuf,
    identity: Option<String>,
    /// The revision the look started from.
    known: Option<i64>,
    /// The tick's first look records the revision without refreshing: startup just listed.
    first: bool,
}

/// What a look found: the revision it stopped at, with a fresh snapshot when it moved.
#[derive(Clone)]
pub(crate) struct CatalogFound {
    revision: Option<i64>,
    snapshot: Option<std::sync::Arc<CatalogSnapshot>>,
}

/// The look's worker: one revision check, then a parse only when the revision moved. The
/// revision is read before the parse, so the cache it fills never claims a newer catalog than
/// it holds.
fn read_catalog_look(library: &Library, look: &CatalogLook) -> Result<CatalogFound, String> {
    let revision = library.catalog_revision();
    if revision == look.known {
        return Ok(CatalogFound {
            revision,
            snapshot: None,
        });
    }
    let snapshot = std::sync::Arc::new(
        library
            .catalog_snapshot()
            .map_err(|error| format!("{error:#}"))?,
    );
    Ok(CatalogFound {
        revision,
        snapshot: Some(snapshot),
    })
}

impl Mercury {
    pub(super) fn schedule_local_search(&mut self) -> Task<Message> {
        self.local_search.query_revision = self.local_search.query_revision.wrapping_add(1);
        let Some(library) = self.library.clone() else {
            return Task::none();
        };
        let request = LocalSearchRequest {
            query_revision: self.local_search.query_revision,
            context_revision: self.local_search.context_revision,
            run_id: self.run_id,
            root: library.root().to_owned(),
            route: self.local_search_route(),
            project_id: self.project.as_ref().map(|project| project.id.clone()),
            archive: self.archive_filter,
            query: self.search.clone(),
            command_center: matches!(self.screen, Screen::CommandCenter | Screen::Agents),
        };
        self.local_search.pending = Some(LocalSearchJob { request, library });
        self.start_local_search()
    }

    pub(super) fn invalidate_local_search(&mut self) {
        self.local_search.context_revision = self.local_search.context_revision.wrapping_add(1);
        self.local_search.pending = None;
    }

    fn local_search_request_is_current(&self, request: &LocalSearchRequest) -> bool {
        request.query_revision == self.local_search.query_revision
            && request.context_revision == self.local_search.context_revision
            && request.run_id == self.run_id
            && self.connections.config.mode == connections::Mode::Local
            && self
                .library
                .as_ref()
                .is_some_and(|library| library.root() == request.root)
            && self.local_search_route().as_ref() == request.route.as_ref()
            && self.project.as_ref().map(|project| project.id.clone()) == request.project_id
            && self.archive_filter == request.archive
            && self.search == request.query
    }

    fn start_local_search(&mut self) -> Task<Message> {
        if self.local_search.running {
            return Task::none();
        }
        let Some(job) = self.local_search.pending.take() else {
            return Task::none();
        };
        self.local_search.running = true;
        let LocalSearchJob { request, library } = job;
        #[cfg(test)]
        let scans = self.local_search.scans.clone();
        let reply = request.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || {
                    #[cfg(test)]
                    scans.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    load_local_search(&library, &request)
                })
                .await
                .map_err(|error| format!("{error:#}"))?
            },
            move |result| Message::LocalSearchFinished(reply, result),
        )
    }

    pub(super) fn finish_local_search(
        &mut self,
        request: LocalSearchRequest,
        result: Result<LocalSearchResult, String>,
    ) -> Task<Message> {
        self.local_search.running = false;
        if self.local_search_request_is_current(&request) {
            match result {
                Err(error) => self.error(crate::tr_format!(
                    "Could not list chats: {error}",
                    "无法列出聊天：{error}",
                    "無法列出聊天：{error}"
                )),
                Ok(result) => {
                    let current_revision = self
                        .library
                        .as_ref()
                        .and_then(|library| library.catalog_revision());
                    if result.stable_snapshot && current_revision == result.catalog_revision {
                        self.apply_local_search(&request, result);
                    } else if let Some(library) = self.library.clone() {
                        // A writer can commit during the worker snapshot or before its reply.
                        // Re-read off the UI thread instead of publishing a stale rename/archive.
                        self.local_search.pending = Some(LocalSearchJob { request, library });
                    }
                }
            }
        }
        self.start_local_search()
    }

    fn apply_local_search(&mut self, request: &LocalSearchRequest, result: LocalSearchResult) {
        match result.sessions {
            Ok(sessions) => self.sessions = sessions,
            Err(error) => self.error(crate::tr_format!(
                "Could not list chats: {error}",
                "无法列出聊天：{error}",
                "無法列出聊天：{error}"
            )),
        }
        self.has_archived_sessions = self.needs_archive_hint() && result.has_archived;
        for summary in &self.sessions {
            self.tabs.summary(summary);
        }
        if let Some(current) = &self.current {
            self.tabs.summary(current);
        }
        if request.command_center
            && matches!(self.screen, Screen::CommandCenter | Screen::Agents)
            && let Some(command_sessions) = result.command_sessions
        {
            match command_sessions {
                Ok(sessions) => {
                    self.command_sessions = sessions;
                    self.command_error = None;
                }
                Err(error) => {
                    self.command_error = Some(crate::tr_format!(
                        "Could not list local sessions: {error}",
                        "无法列出本地会话：{error}",
                        "無法列出本機工作階段：{error}"
                    ));
                }
            }
        }
    }
}

fn load_local_search(
    library: &Library,
    request: &LocalSearchRequest,
) -> Result<LocalSearchResult, String> {
    let before = library.catalog_revision();
    let catalog = library
        .catalog_snapshot()
        .map_err(|error| format!("{error:#}"))?;
    let sessions = catalog
        .list_sessions(&SessionQuery {
            project_id: request.project_id.clone(),
            archive: request.archive,
            pinned: None,
            search: request.query.clone(),
            hide_empty: true,
            include_hidden: false,
        })
        .map_err(|error| format!("{error:#}"));
    let has_archived = catalog
        .has_sessions(&SessionQuery {
            project_id: request.project_id.clone(),
            archive: ArchiveFilter::Archived,
            hide_empty: true,
            ..Default::default()
        })
        .unwrap_or(false);
    let command_sessions = request.command_center.then(|| {
        catalog
            .list_sessions(&SessionQuery {
                archive: ArchiveFilter::All,
                ..Default::default()
            })
            .map_err(|error| format!("{error:#}"))
    });
    let after = library.catalog_revision();
    Ok(LocalSearchResult {
        catalog_revision: after,
        stable_snapshot: before == after,
        sessions,
        has_archived,
        command_sessions,
    })
}

impl Mercury {
    /// One read through the shared snapshot: a revision check, then the cached view while the
    /// catalog has not changed it, or one parse when something has. `None` means no library
    /// is open.
    fn load_catalog(&mut self) -> Option<Result<std::sync::Arc<CatalogSnapshot>, String>> {
        let library = self.library.clone()?;
        if let Some(cached) = self.catalog.current(&library) {
            return Some(Ok(cached));
        }
        let revision = library.catalog_revision();
        match library.catalog_snapshot() {
            Ok(snapshot) => Some(Ok(self.catalog.remember(&library, revision, snapshot))),
            Err(error) => Some(Err(format!("{error:#}"))),
        }
    }

    fn read_catalog(&mut self) -> Option<std::sync::Arc<CatalogSnapshot>> {
        match self.load_catalog() {
            Some(Ok(catalog)) => Some(catalog),
            Some(Err(error)) => {
                self.error(crate::tr_format!(
                    "Could not list chats: {error}",
                    "无法列出聊天：{error}",
                    "無法列出聊天：{error}"
                ));
                None
            }
            None => None,
        }
    }

    /// The catalog for read-only hints: a failed read is simply absent, never an error banner.
    pub(super) fn cached_catalog(&mut self) -> Option<std::sync::Arc<CatalogSnapshot>> {
        self.load_catalog().and_then(Result::ok)
    }

    pub(super) fn startup_catalog(&mut self, requested: Option<&str>) -> Option<SessionSummary> {
        let catalog = self.read_catalog()?;
        let had_chats = catalog
            .has_sessions(&SessionQuery {
                hide_empty: true,
                ..Default::default()
            })
            .unwrap_or(false);
        self.onboarding = onboarding::State::load(catalog.root(), had_chats);
        self.project = catalog.selected_project().cloned();
        self.projects = catalog.projects().to_vec();
        if self.connections.config.mode != connections::Mode::Local {
            // A remote route restores its own tabs and reads its own last-session marker.
            return None;
        }
        self.tabs = tabs::State::load(&catalog);
        self.refresh_local_sessions(&catalog);
        // An explicit second window takes precedence over the reopen preference.
        if let Some(chat) = requested.and_then(|id| catalog.session(id)) {
            return Some(chat);
        }
        if !self.appearance.preferences.reopen_last_chat {
            return None;
        }
        self.tabs
            .active
            .as_deref()
            .and_then(|id| catalog.session(id))
            .or_else(|| catalog.active_session())
    }

    pub(super) fn restore_local_sidebar(
        &mut self,
        requested: Option<&SessionSummary>,
    ) -> Option<SessionSummary> {
        let catalog = self.read_catalog()?;
        if let Some(summary) = requested {
            self.projects = catalog.projects().to_vec();
            self.project = self
                .projects
                .iter()
                .find(|p| Some(&p.id) == summary.project_id.as_ref())
                .cloned();
        }
        self.tabs = tabs::State::load(&catalog);
        self.refresh_local_sessions(&catalog);
        catalog.active_session()
    }

    /// One catalog read serves the whole open when the archive hint needs one: the
    /// selection write in the chat open cannot change what the hint filters by, so
    /// the snapshot taken here answers it there instead of parsing again after the
    /// write.
    pub(super) fn catalog_for_hint(&mut self, remote: bool) -> Option<std::sync::Arc<CatalogSnapshot>> {
        (!remote && self.needs_archive_hint()).then(|| self.cached_catalog()).flatten()
    }

    /// Whether the empty visible list should advertise its archived chats. `pub(super)` for
    /// the chat open's one-read archive hint.
    pub(super) fn needs_archive_hint(&self) -> bool {
        self.connections.config.mode == connections::Mode::Local
            && self.archive_filter == ArchiveFilter::Active
            && self.sessions.iter().all(|s| !self.visible_session(s))
    }

    fn has_archived(&self, catalog: &CatalogSnapshot) -> bool {
        catalog
            .has_sessions(&SessionQuery {
                project_id: self.project.as_ref().map(|p| p.id.clone()),
                archive: ArchiveFilter::Archived,
                hide_empty: true,
                ..Default::default()
            })
            .unwrap_or(false)
    }

    pub(super) fn refresh_archived_availability(&mut self) {
        self.refresh_archived_availability_with(None);
    }

    /// The archive hint, answered by a snapshot an open already took when it has one: the
    /// selection write cannot change what the hint filters by, so its earlier read is the
    /// answer a second one would give, without another parse.
    pub(super) fn refresh_archived_availability_with(
        &mut self,
        catalog: Option<std::sync::Arc<CatalogSnapshot>>,
    ) {
        self.has_archived_sessions = self.needs_archive_hint()
            && match catalog {
                Some(catalog) => self.has_archived(&catalog),
                None => self
                    .cached_catalog()
                    .is_some_and(|catalog| self.has_archived(&catalog)),
            };
    }

    pub(super) fn refresh_sessions(&mut self) {
        self.invalidate_local_search();
        if self.connections.config.mode != connections::Mode::Local {
            self.has_archived_sessions = false;
            self.list_gateway_chats();
        } else if let Some(catalog) = self.read_catalog() {
            self.refresh_local_sessions(&catalog);
        } else {
            self.has_archived_sessions = false;
        }
    }

    fn refresh_local_sessions(&mut self, catalog: &CatalogSnapshot) {
        match catalog.list_sessions(&SessionQuery {
            project_id: self.project.as_ref().map(|p| p.id.clone()),
            archive: self.archive_filter,
            pinned: None,
            search: self.search.clone(),
            hide_empty: true,
            include_hidden: false,
        }) {
            Ok(sessions) => self.sessions = sessions,
            Err(error) => self.error(crate::tr_format!(
                "Could not list chats: {error:#}",
                "无法列出聊天：{error:#}",
                "無法列出聊天：{error:#}"
            )),
        }
        self.has_archived_sessions = self.needs_archive_hint() && self.has_archived(catalog);
        for summary in &self.sessions {
            self.tabs.summary(summary);
        }
        if let Some(current) = &self.current {
            self.tabs.summary(current);
        }
        if matches!(self.screen, Screen::CommandCenter | Screen::Agents) {
            self.command_sessions_from(catalog);
        }
    }

    pub(super) fn refresh_command_center(&mut self) {
        if self.chat.is_remote() {
            self.command_sessions.clear();
            self.command_error = None;
            return;
        }
        // One shared snapshot serves the command center's list and its counts; the sidebar
        // refresh that usually precedes this navigation already paid for it.
        match self.load_catalog() {
            Some(Ok(catalog)) => self.command_sessions_from(&catalog),
            Some(Err(error)) => self.command_error = Some(crate::tr_format!(
                "Could not list local sessions: {error}",
                "无法列出本地会话：{error}",
                "無法列出本機工作階段：{error}"
            )),
            None => self.command_error = Some(tr("Local library is unavailable").into()),
        }
    }

    fn command_sessions_from(&mut self, catalog: &CatalogSnapshot) {
        match catalog.list_sessions(&SessionQuery {
            archive: ArchiveFilter::All,
            ..Default::default()
        }) {
            Ok(sessions) => {
                self.command_sessions = sessions;
                self.command_error = None;
            }
            Err(error) => {
                self.command_error = Some(crate::tr_format!(
                    "Could not list local sessions: {error:#}",
                    "无法列出本地会话：{error:#}",
                    "無法列出本機工作階段：{error:#}"
                ))
            }
        }
    }

    /// The settings Sessions page lists the archive from the same shared snapshot the sidebar
    /// reads: one revision check, no parse while nothing changed.
    pub(super) fn refresh_archived_settings(&mut self) {
        if self.settings_view != settings::View::Sessions {
            return;
        }
        match self.load_catalog() {
            Some(Ok(catalog)) => self.profile_settings.archived(&catalog),
            Some(Err(error)) => self.profile_settings.feedback = Some(Err(error)),
            None => {}
        }
    }

    /// The 2-second sync tick's look at the catalog, off the UI thread: the revision check
    /// opens the profile database, which a writer in another window can hold briefly. One
    /// look runs at a time; its reply applies what it found.
    pub(super) fn tick_catalog(&mut self) -> Task<Message> {
        if self.catalog.reloading {
            return Task::none();
        }
        self.spawn_catalog_look(true)
    }

    /// Run one import-panel action. The catalog look Mercury spawned — an
    /// import completion or the first look — routes back through here to
    /// apply the refreshed snapshot off the UI thread.
    pub(super) fn import_message(&mut self, action: crate::imports::Message) -> Task<Message> {
        // Typing and filtering in the import panel never change the catalog; a finished
        // copy does, and its refresh leaves the UI thread with it.
        if let crate::imports::Message::CatalogReloaded(look, found) = action {
            return self.catalog_reloaded(look, found);
        }
        let copied = matches!(&action, crate::imports::Message::Imported(report) if report.is_ok());
        let (task, selected) = self.imports.update(action, self.library.clone(), self.project.as_ref().map(|p| p.id.clone()));
        if let Some(selected) = selected && !self.running { self.open_chat(selected); }
        if !copied { return task.map(Message::Import); }
        Task::batch([task.map(Message::Import), self.reload_catalog_after_import()])
    }

    /// An import that just copied a conversation asks for the same look, always refreshing.
    pub(super) fn reload_catalog_after_import(&mut self) -> Task<Message> {
        self.spawn_catalog_look(false)
    }

    fn spawn_catalog_look(&mut self, first_look: bool) -> Task<Message> {
        let Some(library) = self.library.clone() else {
            return Task::none();
        };
        self.catalog.reloading = true;
        self.catalog.generation = self.catalog.generation.wrapping_add(1);
        let look = CatalogLook {
            generation: self.catalog.generation,
            root: library.root().to_owned(),
            identity: library.identity().map(str::to_owned),
            known: self.catalog.revision,
            first: first_look && self.catalog.revision.is_none(),
        };
        #[cfg(test)]
        {
            // Tests drive the sync tick and the import panel directly and assert inline, so
            // the same look completes here instead of on the task runner.
            let found = read_catalog_look(&library, &look);
            return self.catalog_reloaded(look, found);
        }
        #[cfg(not(test))]
        {
            let reply = look.clone();
            Task::perform(
                async move {
                    tokio::task::spawn_blocking(move || read_catalog_look(&library, &look))
                        .await
                        .map_err(|error| format!("{error:#}"))?
                },
                move |found| crate::Message::Import(crate::imports::Message::CatalogReloaded(reply, found)),
            )
        }
    }

    /// Apply one landed catalog look: only the newest look at the same library is applied.
    pub(super) fn catalog_reloaded(
        &mut self,
        look: CatalogLook,
        found: Result<CatalogFound, String>,
    ) -> Task<Message> {
        self.catalog.reloading = false;
        let same_library = self.library.as_ref().is_some_and(|library| {
            library.root() == look.root && library.identity() == look.identity.as_deref()
        });
        if look.generation != self.catalog.generation || !same_library {
            return Task::none();
        }
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                self.error(crate::tr_format!(
                    "Could not list chats: {error}",
                    "无法列出聊天：{error}",
                    "無法列出聊天：{error}"
                ));
                return Task::none();
            }
        };
        // Nothing moved: keep the recorded revision and refresh nothing.
        let Some(snapshot) = found.snapshot else {
            return Task::none();
        };
        if found.revision >= self.catalog.revision
            && let Some(library) = self.library.as_ref()
        {
            self.catalog.accept(library, found.revision, snapshot);
        }
        // The rename box is open only while its own save flow refreshes the list.
        if !look.first && self.rename.is_none() {
            self.refresh_sessions();
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests;
