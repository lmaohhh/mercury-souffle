//! Select and run the profile's stock memory plugin.
use super::*;
use mercury_engine::settings::{MemoryProvider, ProfileSettings};
use mercury_library::memory_plugin::{MemoryStore, MemoryTurn};

pub(super) struct NativeSlot {
    library: Library,
    profile_name: String,
    provider: Arc<StdMutex<provider::ProviderState>>,
    mounted: StdMutex<Option<Arc<dyn MemoryStore>>>,
    bots: StdMutex<HashMap<String, Arc<NativeSlot>>>,
    enroll: bool,
    active: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    pub(super) test_plugin: std::sync::OnceLock<Arc<dyn mercury_library::memory_plugin::MemoryPlugin>>,
    pub(super) wake: tokio::sync::Notify,
}

impl NativeSlot {
    fn profile_route(&self) -> mercury_engine::inference::ProviderRoute {
        let selection = super::provider_catalog::profile_model(self.library.root(), &self.provider());
        mercury_engine::inference::ProviderRoute::new(selection.config, selection.group)
    }

    pub(super) fn new(
        library: Library,
        profile: &str,
        provider: Arc<StdMutex<provider::ProviderState>>,
    ) -> Arc<Self> {
        Self::new_slot(library, profile, provider, true)
    }

    fn new_slot(
        library: Library,
        profile: &str,
        provider: Arc<StdMutex<provider::ProviderState>>,
        enroll: bool,
    ) -> Arc<Self> {
        Arc::new(Self {
            library,
            profile_name: profile.to_owned(),
            provider,
            mounted: StdMutex::new(None),
            bots: StdMutex::new(HashMap::new()),
            enroll,
            active: false.into(),
            #[cfg(test)]
            test_plugin: Default::default(),
            wake: tokio::sync::Notify::new(),
        })
    }

    pub(super) fn active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    pub(super) fn any_active(&self) -> bool {
        self.active() || lock(&self.bots).values().any(|slot| slot.active())
    }

    pub(super) fn bot_slot(
        &self, registration: &str, profile: &str,
    ) -> Result<Option<Arc<Self>>> {
        let mut bots = lock(&self.bots);
        if let Some(slot) = bots.get(registration) {
            return Ok(Some(slot.clone()));
        }
        if self.library.bot_registration(profile).ok().as_deref() != Some(registration) {
            return Ok(None);
        }
        let Some(home) = self.library.canonical_bot_profile(profile)? else { return Ok(None) };
        let Some(plugin) = stock_plugins::memory_plugin() else { return Ok(None) };
        if plugin.registered_capture_owner(&home, None)?.is_none() {
            return Ok(None);
        }
        let slot = Self::new_slot(Library::open(home)?, profile, self.provider.clone(), false);
        bots.insert(registration.to_owned(), slot.clone());
        Ok(Some(slot))
    }

    fn slot_for_summary(self: &Arc<Self>, summary: &SessionSummary) -> Result<Option<Arc<Self>>> {
        self.slot_for_audience(self.library.roster_audience(&summary.id)?.as_ref())
    }

    pub(super) fn slot_for_audience(self: &Arc<Self>, audience: Option<&mercury_library::RosterAudience>) -> Result<Option<Arc<Self>>> {
        match audience {
            Some(mercury_library::RosterAudience::Bot { registration_id, profile_name }) => {
                self.bot_slot(registration_id, profile_name)
            }
            Some(mercury_library::RosterAudience::Group { .. }) => Ok(None),
            None => Ok(Some(self.clone())),
        }
    }

    pub(super) fn drop_bot(&self, profile: &str) {
        let removed = {
            let mut bots = lock(&self.bots);
            let keys: Vec<_> = bots.iter().filter(|(_, slot)| slot.profile_name == profile)
                .map(|(id, _)| id.clone()).collect();
            keys.iter().filter_map(|key| bots.remove(key)).collect::<Vec<_>>()
        };
        for slot in removed { slot.shutdown(); }
    }

    fn provider(&self) -> Config {
        lock(&self.provider).config.clone()
    }

    fn plugin(&self) -> Option<&dyn mercury_library::memory_plugin::MemoryPlugin> {
        #[cfg(test)]
        if let Some(plugin) = self.test_plugin.get() {
            return Some(plugin.as_ref());
        }
        stock_plugins::memory_plugin()
    }

    fn open_selected(
        &self,
        mounted: &mut Option<Arc<dyn MemoryStore>>,
        refresh_runtime: bool,
    ) -> Result<()> {
        let Some(plugin) = self.plugin() else {
            return Ok(());
        };
        let configured = ProfileSettings::load(self.library.root())?.memory_provider;
        if matches!(configured, MemoryProvider::Auto | MemoryProvider::Reliquary)
            && let Some(store) = mounted.as_ref()
            && store.needs_profile_remount()?
        {
            if Arc::strong_count(store) > 1 {
                store.pause_for_remount();
                return Ok(());
            }
            self.unmount(mounted);
        }
        let opening = mounted.is_none();
        if !matches!(configured, MemoryProvider::Auto | MemoryProvider::Reliquary) {
            self.unmount(mounted);
        } else if mounted.is_none() {
            // Enrollment replaces the profile's Markdown notes and starts copying its chats, so
            // only an explicit choice enrolls. Automatic uses an enrollment that already exists.
            let enroll = self.enroll && configured == MemoryProvider::Reliquary;
            *mounted = plugin.open(&self.library, &self.profile_name, enroll)?;
            self.active.store(mounted.is_some(), Ordering::Release);
            if mounted.is_some() {
                self.wake.notify_one();
            }
        }
        if (opening || refresh_runtime)
            && let Some(store) = mounted.as_ref()
            && let Err(error) = store.configure_profile_route(&self.profile_route())
        {
            if refresh_runtime {
                return Err(error);
            }
            eprintln!("Could not configure the profile's managed memory runtime: {error:#}");
        }
        Ok(())
    }

    /// Always run on the blocking pool. Joins can wait for hosted model calls.
    pub(super) fn with_selected<T>(
        &self,
        operation: impl FnOnce(&Arc<dyn MemoryStore>) -> T,
    ) -> Option<T> {
        let mut mounted = lock(&self.mounted);
        if let Err(error) = self.open_selected(&mut mounted, false) {
            eprintln!("Could not open profile memory: {error:#}");
            return None;
        }
        mounted.as_ref().map(operation)
    }

    /// Refresh assignments once outstanding tool queries release their store.
    pub(super) fn refresh_projects(&self, sync_inactive: bool) -> Result<bool> {
        let mut mounted = lock(&self.mounted);
        self.open_selected(&mut mounted, sync_inactive)?;
        if let Some(store) = mounted.as_ref()
            && store.projects_changed(&self.library.projects()?)
        {
            if Arc::strong_count(store) > 1 {
                return Ok(false);
            }
            self.unmount(&mut mounted);
            self.open_selected(&mut mounted, false)?;
        }
        if !sync_inactive
            && let Some(store) = mounted.as_ref()
            && let Err(error) = store.refresh_profile_route(&self.profile_route())
        {
            eprintln!("Could not refresh the profile's managed memory runtime: {error:#}");
        }
        if sync_inactive
            && mounted.is_none()
            && let Some(plugin) = stock_plugins::memory_plugin()
        {
            plugin.sync_inactive_projects(&self.library, &self.profile_name)?;
        }
        Ok(true)
    }

    fn unmount(&self, mounted: &mut Option<Arc<dyn MemoryStore>>) {
        self.active.store(false, Ordering::Release);
        if let Some(memory) = mounted.take() {
            memory.stop_processing();
        }
    }

    pub(super) fn shutdown(&self) {
        self.unmount(&mut lock(&self.mounted));
        let bots = std::mem::take(&mut *lock(&self.bots));
        for slot in bots.into_values() { slot.shutdown(); }
    }
}

#[derive(Default)]
pub(super) struct Selected {
    pub(super) native: Option<Arc<dyn MemoryStore>>,
}

impl Shared {
    pub(super) async fn manage_notes(&self, params: &Value) -> RpcResult {
        if self.requires_governed_memory().map_err(RpcError::internal)? {
            return Err(RpcError::unsupported("Use the governed memory manager for this profile"));
        }
        // Reviewing Markdown must never open or enroll a provider.
        let native = self.memory.active();
        let request = params.clone();
        let library = self.library.clone();
        tokio::task::spawn_blocking(move || mercury_engine::memory::review::manage(&library, native, &request))
            .await
            .map_err(RpcError::internal)?
            .map_err(|error| RpcError::invalid(error.to_string()))
    }

    pub(super) async fn selected_memory(&self) -> Selected {
        if self.memory.plugin().is_none() || self.requires_governed_memory().unwrap_or(true) {
            return Selected::default();
        }
        let slot = self.memory.clone();
        let native = tokio::task::spawn_blocking(move || slot.with_selected(Arc::clone))
            .await
            .ok()
            .flatten();
        Selected { native }
    }

    pub(super) fn native_slot_for(&self, summary: &SessionSummary) -> Result<Option<Arc<NativeSlot>>> {
        if !stock_plugins::has_memory_plugin() || self.requires_governed_memory()? {
            return Ok(None);
        }
        self.memory.slot_for_summary(summary)
    }

    pub(super) async fn selected_memory_for(&self, summary: &SessionSummary) -> Selected {
        if !stock_plugins::has_memory_plugin() || self.requires_governed_memory().unwrap_or(true) {
            return Selected::default();
        }
        let summary = summary.clone();
        let root = self.memory.clone();
        tokio::task::spawn_blocking(move || {
            let native = root.slot_for_summary(&summary).ok().flatten().and_then(|slot| slot.with_selected(Arc::clone));
            Selected { native }
        }).await.unwrap_or_default()
    }

    pub(super) async fn prepare_plain_memory(self: &Arc<Self>, session: &LiveSession, summary: &SessionSummary) -> bool {
        let selected = self.selected_memory_for(summary).await;
        if let Some(store) = &selected.native
            && summary.bot.as_deref().is_some_and(|name| !name.starts_with("group:"))
        {
            let mut settings = lock(&session.settings);
            if settings.memory_binding.is_none()
                && let Ok(Some(binding)) = store.binding_for_bot_chat(summary)
            {
                let mut prepared = settings.clone();
                prepared.memory_binding = Some(binding);
                if prepared.save(&summary.directory).is_err() { return false; }
                *settings = prepared;
            }
        }
        selected.native()
    }

    pub(super) async fn refresh_memory(&self) -> Result<Selected> {
        if !stock_plugins::has_memory_plugin() || self.requires_governed_memory()? {
            return Ok(Selected::default());
        }
        let slot = self.memory.clone();
        tokio::task::spawn_blocking(move || {
            if let Err(error) = slot.refresh_projects(false) {
                if ProfileSettings::load(slot.library.root())?.memory_provider
                    == MemoryProvider::Auto
                {
                    eprintln!("Could not refresh profile memory: {error:#}");
                    return Ok(Selected::default());
                }
                return Err(error);
            }
            Ok(Selected {
                native: slot.with_selected(Arc::clone),
            })
        })
        .await?
    }
}

impl Selected {
    pub(super) fn memory_retention_status(
        &self,
        binding: &CaptureBinding,
        session: &str,
        request: [u8; 32],
    ) -> Result<Option<Value>> {
        match &self.native {
            Some(memory) => memory.memory_retention_status(binding, session, request),
            None => Ok(Some(json!({"status":"unavailable","reason":"source_unavailable"}))),
        }
    }

    pub(super) fn native(&self) -> bool {
        self.native.is_some()
    }

    pub(super) fn binding(&self, summary: &SessionSummary) -> Result<Option<CaptureBinding>> {
        match &self.native {
            Some(store) => store.binding_for_new_session(summary),
            None => Ok(None),
        }
    }

    pub(super) fn ego(
        &self,
        library: &Library,
        session: &LiveSession,
    ) -> Result<Option<Arc<dyn mercury_engine::native_ego::EgoAccess>>> {
        let Some(memory) = &self.native else {
            return Ok(None);
        };
        let summary = lock(&session.summary).clone();
        if summary.archived
            || summary.bot.is_some()
            || !matches!(summary.source, mercury_library::SessionSource::Native)
            || memory_capture::source_ended(&session.dir)
        {
            return Ok(None);
        }
        let binding = lock(&session.settings).memory_binding.clone();
        memory.clone().ego(
            Arc::new(memory_capture::CaptureSources(library.clone())),
            summary.id,
            binding,
        )
    }

    pub(super) fn configure_turn(
        &self,
        target: &mut Session,
        library: &Library,
        session: &Arc<LiveSession>,
        admission: &mut Receipt,
    ) {
        let summary = lock(&session.summary).clone();
        // Require consent both when the client submits and when its turn runs.
        admission.ordinary_chat &= self.native();
        let query = self.native.as_ref().and_then(|memory| {
            if !admission.ordinary_chat
                || summary.archived
                || memory_capture::source_ended(&session.dir)
                || !admission.attachments.is_empty()
                || !mercury_engine::references::parse(&admission.text).is_empty()
            {
                return None;
            }
            let binding = lock(&session.settings).memory_binding.clone()?;
            Some(
                memory.clone().query(
                    Arc::new(memory_capture::CaptureSources(library.clone())),
                    binding,
                    MemoryTurn {
                        session_id: summary.id.clone(),
                        admission_id: admission.id.clone(),
                        admitted_ns: admission.admitted_ns,
                        calendar_zone: ProfileSettings::load(library.root())
                            .ok()
                            .map(|settings| settings.timezone)
                            .filter(|zone| !zone.is_empty())
                            .unwrap_or_else(|| "UTC".into()),
                    },
                ),
            )
        });
        let retention = query.as_ref().and_then(|_| {
            let binding = lock(&session.settings).memory_binding.clone()?;
            let memory = self.native.as_ref()?.clone();
            Some(memory_capture::retention_handler(session, memory, binding, &summary.id, admission))
        });
        target.set_memory_retention(retention);
        target.set_native_memory(self.native(), query);
        let ego = admission
            .ordinary_chat
            .then(|| self.ego(library, session))
            .and_then(|access| access.ok().flatten());
        target.set_native_ego(ego);
    }
}
