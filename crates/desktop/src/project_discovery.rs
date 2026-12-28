//! Native stock repository discovery: 0284ce17 electron/git-repo-scan.ts,
//! store/projects.ts and settings/constants.ts. Filesystem traversal runs only
//! on a bounded blocking worker after the user opens Projects or chooses Scan.
//! Empty configured roots use registered projects; no implicit home traversal.
use crate::i18n::tr;
use crate::{Mercury, Message, appearance::text, settings::View, ui};
use fs2::FileExt;
use mercury_library::Project;
use iced::{
    Alignment, Element, Fill, Font, Length, Task,
    widget::{Space, button, checkbox, column, container, row, scrollable, text_editor},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeSet, VecDeque},
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

const MAX_DEPTH: usize = 3;
const MAX_DIRECTORIES: usize = 5_000;
const MAX_ENTRIES: usize = 50_000;
const MAX_CANDIDATES: usize = 256;
const MAX_DURATION: Duration = Duration::from_secs(6);
const MAX_PATHS: usize = 64;
const JUNK: &[&str] = &[
    "Applications",
    "Library",
    "node_modules",
    "site-packages",
    "vendor",
    "venv",
];

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub(super) struct Policy {
    #[serde(rename = "repo_scan_enabled")]
    enabled: bool,
    #[serde(rename = "repo_scan_roots")]
    roots: Vec<PathBuf>,
    #[serde(rename = "repo_scan_exclude_paths")]
    exclude_paths: Vec<PathBuf>,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            roots: vec![],
            exclude_paths: vec![],
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Settings {
    version: u32,
    desktop: Policy,
}
#[derive(Clone)]
struct Candidate {
    path: PathBuf,
    label: String,
}
pub(super) struct Report {
    candidates: Vec<Candidate>,
    directories: usize,
    unreadable: usize,
    roots: usize,
    limited: bool,
}

#[derive(Clone)]
pub(super) enum Action {
    Enabled(bool),
    Roots(text_editor::Action),
    Exclusions(text_editor::Action),
    BrowseRoot,
    RootChosen(Result<Option<PathBuf>, String>),
    Apply,
    Saved(Result<Policy, String>),
    Scan,
    Cancel,
    Scanned(u64, Result<Arc<Report>, String>),
    Select(PathBuf),
}
impl fmt::Debug for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Enabled(_) => "RepositoryDiscoveryEnabled",
            Self::Roots(_) => "RepositoryDiscoveryRoots",
            Self::Exclusions(_) => "RepositoryDiscoveryExclusions",
            Self::BrowseRoot => "ChooseRepositoryDiscoveryRoot",
            Self::RootChosen(_) => "RepositoryDiscoveryRootChosen",
            Self::Apply => "SaveRepositoryDiscovery",
            Self::Saved(_) => "RepositoryDiscoverySaved",
            Self::Scan => "ScanRepositories",
            Self::Cancel => "CancelRepositoryScan",
            Self::Scanned(..) => "RepositoriesScanned",
            Self::Select(_) => "SelectDiscoveredProject",
        })
    }
}

pub(super) struct State {
    path: Option<PathBuf>,
    saved: Policy,
    enabled: bool,
    roots: text_editor::Content,
    exclusions: text_editor::Content,
    dirty: bool,
    saving: bool,
    scanning: bool,
    generation: u64,
    cancel: Option<Arc<AtomicBool>>,
    report: Option<Arc<Report>>,
    signature: Option<String>,
    running_signature: Option<String>,
    error: Option<String>,
    note: Option<String>,
}
impl Default for State {
    fn default() -> Self {
        Self {
            path: None,
            saved: Policy::default(),
            enabled: true,
            roots: text_editor::Content::new(),
            exclusions: text_editor::Content::new(),
            dirty: false,
            saving: false,
            scanning: false,
            generation: 0,
            cancel: None,
            report: None,
            signature: None,
            running_signature: None,
            error: None,
            note: None,
        }
    }
}
#[test]
fn selected_workspace_is_added_to_roots_and_cancellation_leaves_it_intact() {
    let mut state = State::default();
    let _ = state.update(Action::RootChosen(Ok(Some("work space".into()))), vec![]);
    assert!(state.dirty);
    let _ = state.update(Action::RootChosen(Ok(None)), vec![]);
    assert_eq!(state.roots.text().trim(), "work space");
}

impl Drop for State {
    fn drop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}
impl State {
    pub(super) fn load(root: &Path) -> Self {
        let mut state = Self::default();
        state.path = Some(root.join("project-discovery.json"));
        match load_settings(state.path.as_ref().unwrap()) {
            Ok(Some(policy)) => state.install(policy),
            Ok(None) => {}
            Err(error) => {
                state.saved.enabled = false;
                state.enabled = false;
                state.error = Some(error);
            }
        }
        state
    }
    fn install(&mut self, policy: Policy) {
        self.enabled = policy.enabled;
        self.roots = text_editor::Content::with_text(&paths_text(&policy.roots));
        self.exclusions = text_editor::Content::with_text(&paths_text(&policy.exclude_paths));
        self.saved = policy;
        self.dirty = false;
    }
    pub(super) fn stop(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.scanning = false;
        self.generation = self.generation.wrapping_add(1);
        self.running_signature = None;
    }
    pub(super) fn refresh(&mut self, projects: Vec<Project>, force: bool) -> Task<Action> {
        if !self.saved.enabled {
            self.stop();
            self.report = None;
            self.note = Some(tr("Automatic repository discovery is disabled.").into());
            return Task::none();
        }
        if self.saving {
            return Task::none();
        }
        if self.saved.roots.is_empty() && projects.is_empty() {
            self.note=Some(tr("Choose repository discovery roots in Settings → Workspace, or add a project folder.").into());
            return Task::none();
        }
        let paths = projects
            .iter()
            .map(|project| project.path.clone())
            .collect::<Vec<_>>();
        let signature = serde_json::to_string(&(&self.saved, paths)).unwrap_or_default();
        if !force
            && (self.signature.as_ref() == Some(&signature)
                || self.running_signature.as_ref() == Some(&signature))
        {
            return Task::none();
        }
        self.stop();
        let generation = self.generation;
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        self.scanning = true;
        self.running_signature = Some(signature);
        self.error = None;
        self.note = None;
        let policy = self.saved.clone();
        Task::perform(
            async move {
                tokio::task::spawn_blocking(move || scan(policy, projects, cancel).map(Arc::new))
                    .await
                    .map_err(|_| tr("Repository discovery worker stopped").to_owned())
                    .and_then(|result| result)
            },
            move |result| Action::Scanned(generation, result),
        )
    }
    pub(super) fn update(
        &mut self,
        action: Action,
        projects: Vec<Project>,
    ) -> (Task<Action>, Option<PathBuf>) {
        match action {
            Action::Enabled(enabled) if !self.saving => {
                self.enabled = enabled;
                self.dirty = true;
            }
            Action::Roots(action) if !self.saving => {
                let edit = action.is_edit();
                self.roots.perform(action);
                self.dirty |= edit;
            }
            Action::Exclusions(action) if !self.saving => {
                let edit = action.is_edit();
                self.exclusions.perform(action);
                self.dirty |= edit;
            }
            Action::BrowseRoot if !self.saving => {
                return (
                    Task::perform(
                        async {
                            tokio::task::spawn_blocking(|| super::choose_folder(super::picker::choose))
                                .await
                                .map_err(|_| tr("Could not open the folder picker").to_owned())
                                .and_then(|result| result)
                        },
                        Action::RootChosen,
                    ),
                    None,
                );
            }
            Action::RootChosen(result) => match result {
                Ok(Some(path)) => {
                    let mut roots = self.roots.text();
                    if !roots.trim().is_empty() {
                        roots.push('\n');
                    }
                    roots.push_str(&path.to_string_lossy());
                    self.roots = text_editor::Content::with_text(&roots);
                    self.dirty = true;
                }
                Ok(None) => {}
                Err(error) => self.error = Some(error),
            },
            Action::Apply if !self.saving => {
                let policy =
                    match parse_policy(self.enabled, &self.roots.text(), &self.exclusions.text()) {
                        Ok(policy) => policy,
                        Err(error) => {
                            self.error = Some(error);
                            return (Task::none(), None);
                        }
                    };
                let Some(path) = self.path.clone() else {
                    self.error = Some(tr("Native profile is unavailable").into());
                    return (Task::none(), None);
                };
                self.stop();
                self.saving = true;
                self.error = None;
                self.note = None;
                return (
                    Task::perform(
                        async move {
                            tokio::task::spawn_blocking(move || {
                                save_settings(&path, &policy)?;
                                Ok(policy)
                            })
                            .await
                            .map_err(|_| tr("Could not save repository discovery settings").to_owned())
                            .and_then(|result| result)
                        },
                        Action::Saved,
                    ),
                    None,
                );
            }
            Action::Saved(result) => {
                self.saving = false;
                match result {
                    Ok(policy) => {
                        self.install(policy);
                        self.signature = None;
                        self.report = None;
                        self.note = Some(tr("Repository discovery settings saved.").into());
                        return (self.refresh(projects, true), None);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            Action::Scan => {
                if self.dirty {
                    self.error = Some(tr("Apply discovery settings before scanning.").into());
                } else {
                    return (self.refresh(projects, true), None);
                }
            }
            Action::Cancel => {
                self.stop();
                self.note = Some(tr("Repository discovery stopped.").into());
            }
            Action::Scanned(generation, result) if generation == self.generation => {
                self.scanning = false;
                self.cancel = None;
                match result {
                    Ok(report) => {
                        self.signature = self.running_signature.take();
                        self.report = Some(report);
                    }
                    Err(error) => {
                        self.running_signature = None;
                        self.error = Some(error)
                    }
                }
            }
            Action::Select(path) => {
                if self.report.as_ref().is_some_and(|report| {
                    report
                        .candidates
                        .iter()
                        .any(|candidate| candidate.path == path)
                }) {
                    return (Task::none(), Some(path));
                }
            }
            _ => {}
        }
        (Task::none(), None)
    }
}

pub(super) fn view(app: &Mercury) -> Element<'_, Message> {
    let state = &app.project_discovery;
    let p = ui::palette(app.dark);
    let enabled = row![
        column![
            text(tr("Automatic Repository Discovery")).size(13),
            text(tr("Scan local folders for Git repositories to show in Projects."))
                .size(12)
                .color(p.muted)
        ]
        .spacing(3)
        .width(Fill),
        checkbox(state.enabled)
            .on_toggle(|enabled| Message::ProjectDiscovery(Action::Enabled(enabled)))
    ]
    .spacing(16)
    .align_y(Alignment::Center);
    let mut body = column![
        text(tr("Repository discovery")).size(16).font(semibold()),
        enabled,
        row![
            column![
                text(tr("Repository Discovery Roots")).size(13),
                text(tr("Folders to scan, one per line. Empty uses only registered projects."))
                    .size(12)
                    .color(p.muted)
            ]
            .spacing(3)
            .width(Fill),
            button(text(tr("Browse…")).size(12))
                .on_press_maybe(
                    (!state.saving).then_some(Message::ProjectDiscovery(Action::BrowseRoot))
                )
                .padding([5, 10])
                .style(button::secondary)
        ]
        .spacing(16),
        text_editor(&state.roots)
            .on_action(|action| Message::ProjectDiscovery(Action::Roots(action)))
            .height(76)
            .size(12)
            .padding(8),
        column![
            text(tr("Excluded Repository Paths")).size(13),
            text(
                tr("Folders and their descendants to skip during repository discovery, one per line.")
            )
            .size(12)
            .color(p.muted)
        ]
        .spacing(3),
        text_editor(&state.exclusions)
            .on_action(|action| Message::ProjectDiscovery(Action::Exclusions(action)))
            .height(64)
            .size(12)
            .padding(8),
        row![
            button(
                text(if state.scanning {
                    tr("Stop scan")
                } else {
                    tr("Rescan")
                })
                .size(12)
            )
            .on_press_maybe((!state.saving).then_some(Message::ProjectDiscovery(
                if state.scanning {
                    Action::Cancel
                } else {
                    Action::Scan
                }
            )))
            .padding([6, 10])
            .style(button::secondary),
            Space::new().width(Fill),
            button(text(if state.saving { tr("Applying…") } else { tr("Apply") }).size(12))
                .on_press_maybe(
                    (state.dirty && !state.saving)
                        .then_some(Message::ProjectDiscovery(Action::Apply))
                )
                .padding([6, 12])
        ]
        .spacing(8),
    ]
    .spacing(12);
    if let Some(status) = status(state) {
        body = body.push(text(status).size(12).color(p.muted));
    }
    if let Some(error) = &state.error {
        body = body.push(
            text(error)
                .size(12)
                .color(iced::Color::from_rgb8(190, 70, 70)),
        );
    }
    body.into()
}
pub(super) fn suggestions(app: &Mercury) -> Element<'_, Message> {
    let p = ui::palette(app.dark);
    let state = &app.project_discovery;
    let header = row![
        text(tr("Repositories")).size(12).font(semibold()).width(Fill),
        button(ui::icon(
            if state.scanning { "close" } else { "refresh" },
            13,
            p.muted
        ))
        .on_press(Message::ProjectDiscovery(if state.scanning {
            Action::Cancel
        } else {
            Action::Scan
        }))
        .padding(4)
        .style(button::text)
    ]
    .align_y(Alignment::Center);
    let mut rows = column![].spacing(4);
    let mut count = 0;
    if let Some(report) = &state.report {
        for candidate in &report.candidates {
            if app
                .projects
                .iter()
                .any(|project| project.path == candidate.path)
            {
                continue;
            }
            count += 1;
            let path = candidate.path.clone();
            rows = rows.push(
                button(
                    row![
                        ui::icon("folder", 14, p.muted),
                        column![
                            text(&candidate.label).size(12),
                            text(candidate.path.to_string_lossy().into_owned())
                                .size(10)
                                .color(p.muted)
                        ]
                        .spacing(2)
                        .width(Fill),
                        ui::icon("add", 12, p.muted)
                    ]
                    .spacing(8)
                    .align_y(Alignment::Center),
                )
                .on_press_maybe(
                    (!app.running).then_some(Message::ProjectDiscovery(Action::Select(path))),
                )
                .padding([6, 8])
                .width(Fill)
                .style(button::text),
            );
        }
    }
    let mut body = column![header].spacing(6);
    if count > 0 {
        body = body.push(scrollable(rows).height(Length::Shrink).height(160));
    }
    if let Some(status) = status(state) {
        body = body.push(text(status).size(11).color(p.muted));
    }
    if !state.scanning && count == 0 && state.report.is_some() {
        body = body.push(text(tr("No new repositories found.")).size(12).color(p.muted));
    }
    if let Some(error) = &state.error {
        body = body.push(text(error).size(11).color(p.muted));
    }
    body = body.push(
        button(text(tr("Discovery settings")).size(11))
            .on_press(Message::SettingsView(View::Workspace))
            .padding([2, 0])
            .style(button::text),
    );
    container(body).width(Fill).into()
}
fn status(state: &State) -> Option<String> {
    if state.scanning {
        return Some(tr("Scanning configured folders…").into());
    }
    if let Some(report) = &state.report {
        return Some(crate::tr_format!(
            "{} repositories · {} folders across {} roots{}{}", "{} 个仓库 · {} 个文件夹，分布在 {} 个根目录中{}{}", "{} 個存放庫 · {} 個資料夾，分布在 {} 個根目錄中{}{}",
            report.candidates.len(),
            report.directories,
            report.roots,
            if report.limited {
                tr(" · scan limit reached")
            } else {
                ""
            },
            if report.unreadable > 0 {
                crate::tr_format!(" · {} folders unreadable", " · {} 个文件夹无法读取", " · {} 個資料夾無法讀取", report.unreadable)
            } else {
                String::new()
            }
        ));
    }
    state.note.clone()
}
fn semibold() -> Font {
    Font {
        weight: iced::font::Weight::Semibold,
        ..crate::appearance::font()
    }
}
fn paths_text(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.to_string_lossy())
        .collect::<Vec<_>>()
        .join("\n")
}
fn parse_policy(enabled: bool, roots: &str, exclusions: &str) -> Result<Policy, String> {
    Ok(Policy {
        enabled,
        roots: parse_paths(roots)?,
        exclude_paths: parse_paths(exclusions)?,
    })
}
fn parse_paths(value: &str) -> Result<Vec<PathBuf>, String> {
    let mut paths = BTreeSet::new();
    for line in value.lines().map(str::trim).filter(|line| !line.is_empty()) {
        let path = normalize(line)?;
        paths.insert(path);
        if paths.len() > MAX_PATHS {
            return Err(tr("Choose up to 64 discovery roots or excluded folders.").into());
        }
    }
    Ok(paths.into_iter().collect())
}
fn normalize(value: &str) -> Result<PathBuf, String> {
    let value = value.trim();
    if value.len() > 4096 || value.chars().any(char::is_control) {
        return Err(tr("Discovery paths must be full folder paths without control characters.").into());
    }
    let path = if value == "~" || value.starts_with("~/") {
        let home = std::env::var_os("HOME").ok_or(tr("Enter an absolute discovery path"))?;
        PathBuf::from(home).join(value.trim_start_matches('~').trim_start_matches('/'))
    } else {
        PathBuf::from(value)
    };
    if !path.is_absolute() {
        return Err(tr("Enter full discovery paths, one per line.").into());
    }
    let mut normalized = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                normalized.pop();
            }
            Component::CurDir => {}
            part => normalized.push(part.as_os_str()),
        }
    }
    Ok(normalized)
}
fn load_settings(path: &Path) -> Result<Option<Policy>, String> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.to_string()),
    };
    if !metadata.file_type().is_file() || metadata.len() > 128 * 1024 {
        return Err(
            tr("Repository discovery settings must be a regular file smaller than 128 KiB.").into(),
        );
    }
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(128 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|error| error.to_string())?;
    let settings: Settings = serde_json::from_slice(&bytes)
        .map_err(|_| tr("Could not read repository discovery settings").to_owned())?;
    if settings.version != 1 {
        return Err(tr("Unsupported repository discovery settings version").into());
    }
    parse_policy(
        settings.desktop.enabled,
        &paths_text(&settings.desktop.roots),
        &paths_text(&settings.desktop.exclude_paths),
    )
    .map(Some)
}
fn save_settings(path: &Path, policy: &Policy) -> Result<(), String> {
    let parent = path.parent().ok_or(tr("Native profile has no folder"))?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join("project-discovery.lock"))
        .map_err(|error| error.to_string())?;
    lock.lock_exclusive().map_err(|error| error.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
    serde_json::to_writer(
        file.as_file_mut(),
        &Settings {
            version: 1,
            desktop: policy.clone(),
        },
    )
    .map_err(|error| error.to_string())?;
    file.write_all(b"\n")
        .and_then(|_| file.as_file().sync_all())
        .map_err(|error| error.to_string())?;
    file.persist(path)
        .map_err(|_| tr("Could not save repository discovery settings").to_owned())?;
    #[cfg(unix)]
    File::open(parent)
        .and_then(|folder| folder.sync_all())
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Filesystem-only detector: never launches Git, reads repository source,
/// follows child symlinks or traverses beyond the explicitly selected roots.
fn scan(policy: Policy, projects: Vec<Project>, cancel: Arc<AtomicBool>) -> Result<Report, String> {
    let mut report = Report {
        candidates: vec![],
        directories: 0,
        unreadable: 0,
        roots: 0,
        limited: false,
    };
    if !policy.enabled {
        return Ok(report);
    }
    let requested = if policy.roots.is_empty() {
        projects
            .iter()
            .map(|project| project.path.clone())
            .collect()
    } else {
        policy.roots
    };
    let mut roots = BTreeSet::new();
    for path in requested {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr("Repository discovery stopped").into());
        }
        match path.canonicalize() {
            Ok(path) if path.is_dir() => {
                roots.insert(path);
            }
            _ => report.unreadable += 1,
        }
    }
    report.roots = roots.len();
    let exclusions = policy
        .exclude_paths
        .into_iter()
        .map(|path| path.canonicalize().unwrap_or(path))
        .collect::<Vec<_>>();
    let registered = projects
        .into_iter()
        .map(|project| project.path.canonicalize().unwrap_or(project.path))
        .collect::<BTreeSet<_>>();
    let mut queue = roots
        .into_iter()
        .map(|root| (root, 0))
        .collect::<VecDeque<_>>();
    let mut visited = BTreeSet::new();
    let mut entries_seen = 0;
    let started = Instant::now();
    while let Some((directory, depth)) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            return Err(tr("Repository discovery stopped").into());
        }
        if report.directories >= MAX_DIRECTORIES
            || entries_seen >= MAX_ENTRIES
            || started.elapsed() >= MAX_DURATION
            || report.candidates.len() >= MAX_CANDIDATES
        {
            report.limited = true;
            break;
        }
        if depth > MAX_DEPTH
            || exclusions
                .iter()
                .any(|excluded| directory.starts_with(excluded))
            || !visited.insert(directory.clone())
        {
            continue;
        }
        report.directories += 1;
        if !fs::symlink_metadata(&directory).is_ok_and(|metadata| metadata.file_type().is_dir()) {
            report.unreadable += 1;
            continue;
        }
        let git = directory.join(".git");
        if fs::symlink_metadata(&git).is_ok_and(|metadata| metadata.file_type().is_dir())
            && fs::symlink_metadata(git.join("HEAD"))
                .is_ok_and(|metadata| metadata.file_type().is_file())
            && File::open(git.join("HEAD")).is_ok()
        {
            if !registered.contains(&directory) {
                report.candidates.push(Candidate {
                    label: directory
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| directory.display().to_string()),
                    path: directory,
                });
            }
            continue;
        }
        if depth == MAX_DEPTH {
            continue;
        }
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(_) => {
                report.unreadable += 1;
                continue;
            }
        };
        let mut children = Vec::new();
        for entry in entries {
            if cancel.load(Ordering::Relaxed) {
                return Err(tr("Repository discovery stopped").into());
            }
            entries_seen += 1;
            if entries_seen >= MAX_ENTRIES || started.elapsed() >= MAX_DURATION {
                report.limited = true;
                break;
            }
            let entry = match entry {
                Ok(entry) => entry,
                Err(_) => {
                    report.unreadable += 1;
                    continue;
                }
            };
            let kind = match entry.file_type() {
                Ok(kind) => kind,
                Err(_) => {
                    report.unreadable += 1;
                    continue;
                }
            };
            if !kind.is_dir() {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with('.') || JUNK.contains(&name.as_ref()) {
                continue;
            }
            #[cfg(target_os = "macos")]
            {
                let lower = name.to_lowercase();
                if depth == 0 && ["Movies", "Music", "Pictures", "Public"].contains(&name.as_ref())
                    || [
                        ".photoslibrary",
                        ".musiclibrary",
                        ".tvlibrary",
                        ".aplibrary",
                    ]
                    .iter()
                    .any(|suffix| lower.ends_with(suffix))
                {
                    continue;
                }
            }
            children.push(entry.path());
        }
        children.sort();
        queue.extend(children.into_iter().map(|child| (child, depth + 1)));
    }
    report.candidates.sort_by(|a, b| {
        a.label
            .to_lowercase()
            .cmp(&b.label.to_lowercase())
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(report)
}

// The project browser is separate from the folder picker and repository scanner.
// Neither browsing nor editing the scratch composer selects a workspace or a chat.
#[cfg(test)]
mod browser_tests;
#[cfg(test)]
pub(crate) use browser_tests::saved as sample_project_chat;

#[derive(Clone)]
pub(crate) enum Browse {
    Index,
    Detail(String),
    Pick(u64, String),
    Manage(u64),
    Scope(u64, Option<String>),
    Act(u64, Intent),
    Checked(u64, Option<Verified>),
    HidePreview(u64),
    Filter(u64, String),
    Edit(u64, text_editor::Action),
    Loaded(u64, Option<Vec<Recent>>),
}

impl fmt::Debug for Browse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Index => "ProjectsIndex",
            Self::Detail(_) | Self::Pick(..) => "ProjectDetail",
            Self::Manage(_) => "ManageProjects",
            Self::Scope(..) => "GatewayProjectScope",
            Self::Act(..) => "ProjectAction",
            Self::Checked(..) => "ProjectActionChecked",
            Self::HidePreview(_) => "CloseProjectPreview",
            Self::Filter(..) => "FilterProjects",
            Self::Edit(..) => "EditProjectDraft",
            Self::Loaded(..) => "ProjectRecentsLoaded",
        })
    }
}

#[derive(Clone)]
pub(crate) struct Recent {
    id: String,
    title: String,
    date: String,
}

#[derive(Clone, PartialEq, Eq)]
struct Owner {
    machine: crate::ProjectOwner,
    identity: Option<String>,
    gateway: Option<(String, String)>,
}

impl Owner {
    fn current(app: &Mercury) -> Option<Self> {
        let library = app.library.as_ref()?;
        if app.chat.connection.as_ref().is_some_and(|connection| {
            !connection.matches(library.root(), &connection.route)
        }) {
            return None;
        }
        Some(Self {
            machine: app.project_owner(),
            identity: library.identity().map(str::to_owned),
            gateway: app.remote_routines().then(|| (
                app.connections.config.url.clone(),
                app.connections.stock_profile().to_owned(),
            )),
        })
    }
}

#[derive(Clone)]
pub(crate) enum Intent {
    Blank,
    Send(u64),
    Open(String),
    Folder(usize),
    Instructions,
}

#[derive(Clone)]
pub(crate) enum Verified {
    Start,
    Existing(Arc<mercury_library::SessionSummary>),
    Preview(Arc<Preview>),
}

struct Pending {
    request: u64,
    run: u64,
    intent: Intent,
}

struct Draft {
    owner: Owner,
    id: String,
    path: PathBuf,
    text: String,
}

#[derive(Default)]
pub(crate) struct Browser {
    owner: Option<Owner>,
    ticket: u64,
    query: String,
    detail: Option<Project>,
    drafts: Vec<Draft>,
    editor: Option<text_editor::Content>,
    revision: u64,
    loading: bool,
    recents: Option<Vec<Recent>>,
    pending: Option<Pending>,
    preview: Option<Arc<Preview>>,
}

// A fresh Browser after leaving the page must not reuse a worker's ticket.
fn next_ticket() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl Browser {
    /// Retire the page and its callbacks, not the user's unsent local text.
    pub(crate) fn leave(&mut self) {
        *self = Self {
            owner: self.owner.take(),
            drafts: std::mem::take(&mut self.drafts),
            ..Self::default()
        };
    }

    /// Borrow the exact text handed off at submit, without reading the chat composer.
    pub(crate) fn draft(&self, id: &str) -> &str {
        self.drafts.iter().find(|draft| {
            draft.id == id && Some(&draft.owner) == self.owner.as_ref()
                && self.detail.as_ref().is_none_or(|p| p.id != id || p.path == draft.path)
        }).map_or("", |draft| draft.text.as_str())
    }

    /// The chat owner calls this only on success, after checking for newer edits.
    pub(crate) fn clear_draft(&mut self, id: &str) {
        self.drafts.retain(|d| d.id != id || Some(&d.owner) != self.owner.as_ref());
        if self.detail.as_ref().is_some_and(|project| project.id == id) {
            self.editor = Some(text_editor::Content::new());
            self.revision = next_ticket();
        }
    }

    fn edit(&mut self, action: text_editor::Action) {
        let (Some(editor), Some(owner), Some(project)) =
            (&mut self.editor, &self.owner, &self.detail) else { return };
        let changed = action.is_edit();
        editor.perform(action);
        if !changed { return; }
        self.revision = next_ticket();
        let value = editor.text();
        self.drafts.retain(|d| d.owner != *owner || d.id != project.id);
        if !value.is_empty() {
            self.drafts.push(Draft {
                owner: owner.clone(),
                id: project.id.clone(),
                path: project.path.clone(),
                text: value,
            });
        }
    }

    pub(crate) fn revision(&self) -> u64 { self.revision }

    pub(crate) fn owns(&self, app: &Mercury, id: &str) -> bool {
        self.current(app) && self.detail.as_ref().is_some_and(|project| project.id == id)
    }

    fn current(&self, app: &Mercury) -> bool {
        app.screen == crate::Screen::Projects && self.ticket != 0
            && self.owner.is_some() && self.owner == Owner::current(app)
            && self.detail.as_ref().is_none_or(|project| {
                !app.remote_routines() && active_project(app, &project.id) == Some(project)
            })
    }
}

fn active_project<'a>(app: &'a Mercury, id: &str) -> Option<&'a Project> {
    app.projects.iter().find(|p| !p.archived && p.id == id && !id.is_empty())
}

fn project_message(action: Browse) -> Message {
    Message::Reading(crate::ReadingAction::Projects(action))
}

pub(crate) fn browse(app: &mut Mercury, action: Browse) -> Task<Message> {
    if matches!(action, Browse::Index) {
        show_index(app);
        return Task::none();
    }
    if !app.project_browser.current(app) {
        return Task::none();
    }
    let page = app.project_browser.ticket;
    match action {
        Browse::Detail(id) => return show_detail(app, &id),
        Browse::Pick(ticket, id) if ticket == page && app.project_browser.detail.is_none() => {
            return browse(app, Browse::Detail(id));
        }
        Browse::Manage(ticket) if ticket == page && !app.remote_routines() && !busy(app) => {
            return app.update(Message::Navigate(crate::Screen::Workspaces));
        }
        Browse::Scope(ticket, id) if ticket == page => return select_scope(app, id),
        Browse::Act(ticket, intent) if ticket == page => return begin_action(app, intent),
        Browse::Checked(request, result) => return finish_action(app, request, result),
        action => update_page(&mut app.project_browser, action),
    }
    Task::none()
}

fn update_page(browser: &mut Browser, action: Browse) {
    match action {
        Browse::Filter(ticket, value) if ticket == browser.ticket && browser.detail.is_none() => {
            browser.query = value;
        }
        Browse::Edit(ticket, edit) if ticket == browser.ticket => browser.edit(edit),
        Browse::HidePreview(ticket) if ticket == browser.ticket => browser.preview = None,
        Browse::Loaded(ticket, rows) if ticket == browser.ticket && browser.loading => {
            browser.recents = rows;
            browser.loading = false;
        }
        _ => {}
    }
}

fn show_index(app: &mut Mercury) {
    let owner = Owner::current(app);
    let browser = &mut app.project_browser;
    let query = if browser.owner == owner && app.screen == crate::Screen::Projects {
        std::mem::take(&mut browser.query)
    } else {
        String::new()
    };
    browser.leave();
    browser.query = query;
    browser.owner = owner;
    browser.ticket = next_ticket();
    app.screen = crate::Screen::Projects;
}

fn busy(app: &Mercury) -> bool {
    app.can_stop() || app.stopping || !app.approvals.is_empty() || app.chat.project_busy()
        || app.project_start.is_some()
        || app.draft_files.pending > 0 || app.picking_file()
}

fn advertised(app: &Mercury) -> bool {
    // Route selection may migrate sign-in files. Browsing only consumes the
    // already installed socket and its advertised scopes, never credentials.
    if !app.chat.scopes_available || !app.project_browser.current(app) {
        return false;
    }
    let Some(connection) = app.chat.connection.as_ref() else { return false };
    let Some(origin) = connection.route.auth_origin() else { return false };
    if !app.gateway_pool.get(&connection.route).is_some_and(|live| Arc::ptr_eq(live, connection)) {
        return false;
    }
    let config = &app.connections.config;
    match config.mode {
        crate::connections::Mode::Local => false,
        crate::connections::Mode::Ssh => app.connections.tunnel.as_ref().is_some_and(|tunnel| {
            tunnel.matches(&config.ssh) && tunnel.url == origin
        }),
        crate::connections::Mode::Remote | crate::connections::Mode::Cloud => {
            origin == config.url.trim().trim_end_matches('/')
                && (!connection.route.is_stock()
                    || connection.route.profile().unwrap_or("default") == app.connections.stock_profile())
        }
    }
}

fn select_scope(app: &mut Mercury, id: Option<String>) -> Task<Message> {
    if !advertised(app) || busy(app) {
        return Task::none();
    }
    if id.as_ref().is_some_and(|id| {
        id.is_empty() || !app.chat.remote_projects.iter().any(|(known, _)| known == id)
    }) {
        return Task::none();
    }
    app.update(Message::GatewayScope(id))
}

fn show_detail(app: &mut Mercury, id: &str) -> Task<Message> {
    if app.remote_routines() {
        return Task::none();
    }
    let Some(project) = active_project(app, id).cloned() else { return Task::none() };
    let Some(library) = app.library.clone() else { return Task::none() };
    let ticket = next_ticket();
    let browser = &mut app.project_browser;
    browser.ticket = ticket;
    browser.pending = None;
    browser.preview = None;
    browser.detail = Some(project.clone());
    browser.editor = Some(text_editor::Content::with_text(browser.draft(id)));
    browser.revision = next_ticket();
    browser.recents = None;
    browser.loading = true;
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let catalog = checked_catalog(&library, &project)?;
                recent_chats(&catalog, &project.id)
            })
            .await
            .ok()
            .flatten()
        },
        move |rows| project_message(Browse::Loaded(ticket, rows)),
    )
}

fn checked_catalog(
    library: &mercury_library::Library,
    project: &Project,
) -> Option<mercury_library::CatalogSnapshot> {
    let catalog = library.catalog_snapshot().ok()?;
    (!project.archived && catalog.projects().contains(project)).then_some(catalog)
}

fn recent_chats(catalog: &mercury_library::CatalogSnapshot, id: &str) -> Option<Vec<Recent>> {
    let mut chats = catalog.list_sessions(&mercury_library::SessionQuery {
        project_id: Some(id.to_owned()),
        hide_empty: true,
        ..Default::default()
    }).ok()?;
    chats.retain(|chat| chat.roster_audience.is_none() && chat.member_readable != Some(false));
    chats.sort_by(|a, b| b.recency().cmp(a.recency()));
    Some(chats.into_iter().take(24).map(|chat| Recent {
        date: chat.recency().chars().take(10).collect(),
        id: chat.id,
        title: chat.title,
    }).collect())
}

// A control from the old detail, or an edit since a Send click, cannot act on
// its replacement. Check the live catalog again off the UI thread before handoff.
fn permitted(browser: &Browser, intent: &Intent) -> bool {
    let (Some(project), Some(rows)) = (&browser.detail, &browser.recents) else { return false };
    let draft = browser.draft(&project.id);
    match intent {
        Intent::Blank => draft.is_empty(),
        Intent::Send(revision) => *revision == browser.revision && !draft.trim().is_empty(),
        Intent::Open(id) => rows.iter().any(|row| row.id == *id),
        Intent::Folder(index) => *index < project.folders.len().max(1),
        Intent::Instructions => true,
    }
}

fn begin_action(app: &mut Mercury, intent: Intent) -> Task<Message> {
    let browser = &app.project_browser;
    if busy(app) || browser.pending.is_some() || !permitted(browser, &intent) {
        return Task::none();
    }
    let Some(project) = browser.detail.clone() else { return Task::none() };
    let Some(library) = app.library.clone() else { return Task::none() };
    let request = next_ticket();
    app.project_browser.pending = Some(Pending {
        request,
        run: app.run_id,
        intent: intent.clone(),
    });
    Task::perform(
        async move {
            tokio::task::spawn_blocking(move || {
                let catalog = checked_catalog(&library, &project)?;
                verify_intent(&catalog, &project, intent)
            })
            .await
            .ok()
            .flatten()
        },
        move |result| project_message(Browse::Checked(request, result)),
    )
}

fn verify_intent(
    catalog: &mercury_library::CatalogSnapshot,
    project: &Project,
    intent: Intent,
) -> Option<Verified> {
    match intent {
        Intent::Blank | Intent::Send(_) => Some(Verified::Start),
        Intent::Folder(index) => {
            let folders = project.folder_list();
            let path = &folders.get(index)?.path;
            let folder = open_registered(path)?;
            Some(preview(path.to_string_lossy().into_owned(), folder_preview(&folder).ok()?))
        }
        Intent::Instructions => {
            let folder = open_registered(&project.primary_path())?;
            match instruction_preview(&folder).ok()? {
                Some((file, text)) => Some(preview(file.to_owned(), text)),
                None => Some(preview(tr("Instructions").into(),
                    tr("No supported instruction file in the primary folder.").into())),
            }
        }
        Intent::Open(id) => {
            let chat = catalog.session(&id)?;
            (chat.project_id.as_deref() == Some(project.id.as_str())
                && !chat.hidden && !chat.archived && !chat.is_empty_draft()
                && chat.bot.is_none() && chat.roster_audience.is_none()
                && chat.member_readable != Some(false))
                .then(|| Verified::Existing(Arc::new(chat)))
        }
    }
}

fn finish_action(app: &mut Mercury, request: u64, result: Option<Verified>) -> Task<Message> {
    let browser = &mut app.project_browser;
    let Some(pending) = browser.pending.take_if(|p| p.request == request) else {
        return Task::none();
    };
    let Some(project) = browser.detail.as_ref() else { return Task::none() };
    let id = project.id.clone();
    if pending.run != app.run_id || !permitted(browser, &pending.intent)
        || busy(app) || !app.project_browser.owns(app, &id)
    {
        return Task::none();
    }
    match (pending.intent, result) {
        (Intent::Open(expected), Some(Verified::Existing(chat)))
            if chat.id == expected && chat.project_id.as_deref() == Some(id.as_str()) => {
            app.open_chat((*chat).clone());
        }
        (Intent::Blank | Intent::Send(_), Some(Verified::Start)) => {
            let text = app.project_browser.draft(&id).to_owned();
            return app.start_project_chat(id, text);
        }
        (Intent::Instructions | Intent::Folder(_), Some(Verified::Preview(contents))) => {
            app.project_browser.preview = Some(contents);
        }
        (Intent::Instructions | Intent::Folder(_), _) => {
            app.project_browser.preview = None;
            app.error(tr("Could not preview this folder or file. Instructions must be regular UTF-8 files up to 64 KiB."));
        }
        _ => app.error(tr("This project or conversation is no longer available. Refresh Projects.")),
    }
    Task::none()
}

pub(crate) fn browser(app: &Mercury) -> Element<'_, Message> {
    iced::widget::responsive(move |size| {
        let state = &app.project_browser;
        let wide = size.width >= 900.0;
        let compact = size.width < 500.0;
        let content = if !state.current(app) {
            column![
                text(tr("This project view is unavailable.")).size(16),
                button(text(tr("Reload projects")).size(13))
                    .on_press(project_message(Browse::Index)).style(button::secondary),
            ].spacing(16).into()
        } else if let Some(project) = &state.detail {
            project_detail(app, project, wide)
        } else {
            project_index(app, compact)
        };
        let width = if wide && state.detail.is_some() { 982 } else { 680 };
        let page = container(container(content).max_width(width)).center_x(Fill)
            .padding(if compact { 16 } else { 32 });
        scrollable(page).width(Fill).height(Fill).into()
    }).into()
}

fn manage(app: &Mercury) -> Element<'_, Message> {
    let ticket = app.project_browser.ticket;
    button(row![
        ui::icon("new-folder", 15, ui::palette(app.dark).foreground),
        text(tr("Add or manage projects")).size(13),
    ].spacing(8).align_y(Alignment::Center))
        .on_press_maybe((!busy(app)).then(|| project_message(Browse::Manage(ticket))))
        .padding([8, 10]).style(ui::quiet_button).into()
}

fn project_index(app: &Mercury, compact: bool) -> Element<'_, Message> {
    let state = &app.project_browser;
    let p = ui::palette(app.dark);
    let remote = app.remote_routines();
    let title = text(tr("Projects")).font(crate::appearance::reply_font()).size(36).width(Fill);
    let mut body = if compact || remote {
        column![title]
    } else {
        column![row![title, manage(app)].align_y(Alignment::Center)]
    }.spacing(18).width(Fill);
    if compact && !remote { body = body.push(manage(app)); }
    if remote && !advertised(app) {
        return body.push(text(tr("This gateway does not advertise project-scoped chat lists."))
            .color(p.muted).size(14)).into();
    }
    let ticket = state.ticket;
    let search = iced::widget::text_input(tr("Search projects"), &state.query)
        .font(crate::appearance::font()).size(14).padding([11, 14])
        .on_input(move |query| project_message(Browse::Filter(ticket, query)));
    let query = state.query.trim().to_lowercase();
    body = body.push(search);
    if remote {
        body = body.push(text(tr("Gateway scopes")).font(semibold()).size(13));
        if busy(app) { body = body.push(text(tr("Wait for the current turn before changing scope.")).size(12).color(p.muted)); }
        body.push(scope_list(app, &query)).into()
    } else {
        body.push(project_list(app, &query)).into()
    }
}

fn matches_project(project: &Project, query: &str) -> bool {
    !project.archived && !project.id.is_empty() && (query.is_empty()
        || project.name.to_lowercase().contains(query)
        || project.path.to_string_lossy().to_lowercase().contains(query))
}

fn project_list<'a>(app: &'a Mercury, query: &str) -> Element<'a, Message> {
    let p = ui::palette(app.dark);
    let state = &app.project_browser;
    let mut rows = column![].spacing(4).width(Fill);
    let mut count = 0;
    for project in app.projects.iter().filter(|p| matches_project(p, query)) {
        count += 1;
        let label = column![
            text(&project.name).font(crate::appearance::reply_font()).size(21),
            text(project.path.to_string_lossy().into_owned()).size(12).color(p.muted),
        ].spacing(4).width(Fill);
        let mut line = row![ui::icon("folder", 19, p.muted), label].align_y(Alignment::Center).spacing(14);
        if !state.draft(&project.id).is_empty() {
            line = line.push(text(tr("Draft")).size(12).color(p.muted));
        }
        rows = rows.push(button(line.push(ui::icon("chevron-right", 14, p.muted)))
            .on_press(project_message(Browse::Pick(state.ticket, project.id.clone())))
            .padding([16, 10]).width(Fill).style(ui::quiet_button));
    }
    if count == 0 {
        let hint = if query.is_empty() {
            tr("Add a project folder to get started.")
        } else { tr("No matching projects.") };
        rows = rows.push(text(hint).size(14).color(p.muted));
    }
    rows.into()
}

fn scope_list<'a>(app: &'a Mercury, query: &str) -> Element<'a, Message> {
    let p = ui::palette(app.dark);
    let mut body = column![].spacing(6);
    let scopes = std::iter::once((None, tr("General"))).chain(
        app.chat.remote_projects.iter().filter(|(id, _)| !id.is_empty())
            .map(|(id, label)| (Some(id.as_str()), label.as_str())),
    );
    let mut found = false;
    for (id, name) in scopes.filter(|(_, name)| name.to_lowercase().contains(query)) {
        found = true;
        let selected = app.chat.roster_audience.is_none() && app.chat.scope.as_deref() == id;
        let mut line = row![ui::icon("cloud", 16, p.muted), text(name).size(15).width(Fill)]
            .spacing(10).align_y(Alignment::Center);
        if selected { line = line.push(ui::icon("check", 16, p.foreground)); }
        let action = Browse::Scope(app.project_browser.ticket, id.map(str::to_owned));
        body = body.push(button(line).width(Fill).padding(12).style(ui::quiet_button)
            .on_press_maybe((!selected && !busy(app)).then(|| project_message(action))));
    }
    if !found { body = body.push(text(tr("No matching projects.")).size(14).color(p.muted)); }
    body.into()
}

fn project_detail<'a>(app: &'a Mercury, project: &'a Project, wide: bool) -> Element<'a, Message> {
    let p = ui::palette(app.dark);
    let crumb = row![
        button(text(tr("Projects")).size(13)).padding([4, 0]).style(ui::quiet_button)
            .on_press(project_message(Browse::Index)),
        text("/").size(13).color(p.muted),
        text(ui::short(&project.name, 44)).size(13).color(p.muted).width(Fill),
    ].align_y(Alignment::Center).spacing(10);
    let title = text(&project.name).font(crate::appearance::reply_font()).size(34);
    let main = column![title, project_composer(app, project), conversations(app)]
        .width(Fill).spacing(26);
    let resources = project_resources(app, project);
    let mut body = column![crumb].spacing(30).width(Fill);
    if wide {
        body = body.push(row![main, container(resources).width(260)].spacing(36));
    } else {
        body = body.push(main).push(resources);
    }
    body.into()
}

fn project_composer<'a>(app: &'a Mercury, project: &Project) -> Element<'a, Message> {
    let state = &app.project_browser;
    let p = ui::palette(app.dark);
    let Some(content) = state.editor.as_ref() else { return Space::new().into() };
    let ticket = state.ticket;
    let editor = text_editor(content).font(crate::appearance::font()).size(15)
        .height(88).line_height(1.4).padding(4)
        .placeholder(tr("Start a conversation in this project…"))
        .on_action(move |action| project_message(Browse::Edit(ticket, action)))
        .style(move |_, _| text_editor::Style {
            background: iced::Background::Color(iced::Color::TRANSPARENT),
            border: iced::Border::default(), placeholder: p.muted,
            value: p.foreground, selection: p.secondary,
        });
    let empty = state.draft(&project.id).is_empty();
    let (name, icon, intent) = if empty {
        (tr("New chat"), "add", Intent::Blank)
    } else {
        (tr("Send"), "arrow-up", Intent::Send(state.revision))
    };
    let enabled = !busy(app) && state.pending.is_none() && permitted(state, &intent);
    let send = button(row![text(name).size(13), ui::icon(icon, 15, p.foreground)]
        .align_y(Alignment::Center).spacing(7))
        .on_press_maybe(enabled.then(|| project_message(Browse::Act(ticket, intent))))
        .padding([8, 12]).style(button::secondary);
    let footer = row![ui::icon("folder", 14, p.muted),
        text(ui::short(&project.name, 28)).size(12).color(p.muted).width(Fill), send,
    ].align_y(Alignment::Center).spacing(8);
    let composer = container(column![editor, footer].spacing(8)).width(Fill)
        .padding(14).style(move |_| ui::panel(p.card, 16.0, Some(p.border)));
    let mut body = column![composer].spacing(8);
    if busy(app) {
        body = body.push(text(tr("Wait for the current chat to finish before switching conversations."))
            .size(12).color(p.muted));
    }
    body.into()
}

fn conversations(app: &Mercury) -> Element<'_, Message> {
    let p = ui::palette(app.dark);
    let state = &app.project_browser;
    let mut rows = column![text(tr("Recent conversations")).size(15).font(semibold())]
        .width(Fill).spacing(8);
    let hint = match &state.recents {
        None if state.loading => tr("Loading conversations…"),
        None => tr("Could not load this project. Return to Projects and try again."),
        Some(chats) if chats.is_empty() => tr("No conversations yet."),
        Some(chats) => {
            for chat in chats {
                let action = Browse::Act(state.ticket, Intent::Open(chat.id.clone()));
                let line = row![ui::icon("comment", 15, p.muted),
                    text(&chat.title).size(14).width(Fill), text(&chat.date).size(12).color(p.muted),
                ].align_y(Alignment::Center).spacing(12);
                rows = rows.push(button(line).padding([12, 6]).width(Fill).style(ui::quiet_button)
                    .on_press_maybe((!busy(app) && state.pending.is_none()).then(|| project_message(action))));
            }
            return rows.into();
        }
    };
    rows.push(text(hint).size(13).color(p.muted)).into()
}

fn project_resources<'a>(app: &'a Mercury, project: &'a Project) -> Element<'a, Message> {
    let p = ui::palette(app.dark);
    let state = &app.project_browser;
    let enabled = !busy(app) && state.pending.is_none() && state.recents.is_some();
    let action = |intent| enabled.then(|| project_message(Browse::Act(state.ticket, intent)));
    let mut folders = column![text(tr("Folders")).size(14).font(semibold())].spacing(6);
    for (index, folder) in project.folder_list().into_iter().enumerate() {
        let label = row![ui::icon("folder", 15, p.muted),
            text(folder.path.to_string_lossy().into_owned()).size(12).width(Fill),
            ui::icon("chevron-right", 13, p.muted),
        ].spacing(8).align_y(Alignment::Center);
        folders = folders.push(button(label).width(Fill).style(ui::quiet_button)
            .padding([8, 4]).on_press_maybe(action(Intent::Folder(index))));
    }
    let instructions = column![
        text(tr("Instructions")).size(14).font(semibold()),
        text(tr("Preview the first supported file in the primary folder.")).size(12).color(p.muted),
        button(row![ui::icon("file", 15, p.muted), text(tr("View instructions")).size(13)]
            .spacing(8).align_y(Alignment::Center))
            .padding([8, 4]).style(ui::quiet_button)
            .on_press_maybe(action(Intent::Instructions)),
    ].spacing(8);
    let mut resources = column![folders, instructions].spacing(20).width(Fill);
    if let Some(preview) = &state.preview {
        let close = button(ui::icon("close", 14, p.muted)).padding(5).style(ui::quiet_button)
            .on_press(project_message(Browse::HidePreview(state.ticket)));
        let label = row![text(&preview.label).size(12).font(semibold()).width(Fill), close]
            .spacing(8).align_y(Alignment::Center);
        let body = text(&preview.body).size(13).width(Fill);
        let panel = column![label, scrollable(body).height(220)].spacing(12);
        resources = resources.push(container(panel).padding(12).width(Fill)
            .style(move |_| ui::panel(p.card, 10.0, Some(p.border))));
    }
    resources.push(manage(app)).into()
}

pub(crate) struct Preview {
    label: String,
    body: String,
}

fn preview(label: String, body: String) -> Verified {
    Verified::Preview(Arc::new(Preview { label, body }))
}

// Use the same directory capability as the native Files pane. Only take the
// catalog's canonical folder as ambient authority; never a path from a message.
fn open_registered(path: &Path) -> Option<cap_std::fs::Dir> {
    if !path.is_absolute() || path.canonicalize().ok()? != path {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_dir() { return None; }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 { return None; }
    }
    cap_std::fs::Dir::open_ambient_dir(path, cap_std::ambient_authority()).ok()
}

fn folder_preview(folder: &cap_std::fs::Dir) -> std::io::Result<String> {
    let mut names = Vec::new();
    let mut entries = folder.entries()?;
    for entry in entries.by_ref().take(64) {
        let name = entry?.file_name();
        let label = name.to_string_lossy();
        if label.chars().any(char::is_control) { continue; }
        names.push(label.into_owned());
    }
    names.sort();
    if entries.next().is_some() { names.push(tr("More entries not shown.").into()); }
    if names.is_empty() { names.push(tr("No entries to show.").into()); }
    Ok(names.join("\n"))
}

// Plain text only. This preview is deliberately local to the primary folder,
// not a reconstruction of the engine's inherited project context.
fn instruction_preview(folder: &cap_std::fs::Dir) -> std::io::Result<Option<(&'static str, String)>> {
    const LIMIT: u64 = 64 * 1024;
    for name in [".mercury.md", "MERCURY.md", "AGENTS.override.md", "AGENTS.md", "CLAUDE.md", ".cursorrules"] {
        let metadata = match folder.symlink_metadata(name) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            result => result?,
        };
        if !metadata.is_file() || metadata.len() > LIMIT || folder.canonicalize(name)? != Path::new(name) {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        let file = folder.open(name)?;
        if !file.metadata()?.is_file() { return Err(std::io::ErrorKind::InvalidData.into()); }
        let mut text = String::new();
        file.take(LIMIT + 1).read_to_string(&mut text)?;
        if text.len() as u64 > LIMIT || text.contains('\0') {
            return Err(std::io::ErrorKind::InvalidData.into());
        }
        return Ok(Some((name, text)));
    }
    Ok(None)
}
