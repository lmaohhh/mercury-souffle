//! All local lists for one refresh come from the same validated catalog.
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
            route: self.chat.backend_route().cloned(),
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
            && self.chat.backend_route() == request.route.as_ref()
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
    fn read_catalog(&mut self) -> Option<CatalogSnapshot> {
        match self.library.as_ref()?.catalog_snapshot() {
            Ok(catalog) => Some(catalog),
            Err(error) => {
                self.error(crate::tr_format!(
                    "Could not list chats: {error:#}",
                    "无法列出聊天：{error:#}",
                    "無法列出聊天：{error:#}"
                ));
                None
            }
        }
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

    fn needs_archive_hint(&self) -> bool {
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
        self.has_archived_sessions = self.needs_archive_hint()
            && self
                .library
                .as_ref()
                .and_then(|lib| lib.catalog_snapshot().ok())
                .is_some_and(|catalog| self.has_archived(&catalog));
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
        let Some(library) = &self.library else {
            self.command_error = Some(tr("Local library is unavailable").into());
            return;
        };
        match library.catalog_snapshot() {
            Ok(catalog) => self.command_sessions_from(&catalog),
            Err(error) => {
                self.command_error = Some(crate::tr_format!(
                    "Could not list local sessions: {error:#}",
                    "无法列出本地会话：{error:#}",
                    "無法列出本機工作階段：{error:#}"
                ))
            }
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
}

#[cfg(test)]
mod tests;
