//! Maintenance is admitted only on an idle personal receipt. A worker that
//! has already sent its request can hand the result to the next interactive
//! turn without waiting on its engine lock. History still belongs to the writer.
use super::*;

fn personal(receipt: &Receipt) -> bool {
    matches!(receipt.actor, Some(EffectActor::Operator { .. }))
        && !receipt.unattended
        && receipt.group.is_none()
        && receipt.member_turn.is_none()
        && receipt.channel.is_none()
        && receipt.peer_admission.is_none()
        && receipt.loop_occurrence.is_none()
}

struct Window {
    id: String,
    model: String,
    generation: u64,
    route_generation: u64,
    revision: u64,
    endpoint: Option<provider_catalog::ModelEndpoint>,
    route: Config,
    options: GenerationOptions,
}
impl Window {
    fn same_route_options(&self, options: &GenerationOptions, model: &str, route_generation: u64) -> bool {
        model == self.model
            && route_generation == self.route_generation
            && options.provider_group == self.options.provider_group
            && options.native_route() == self.options.native_route()
            && options.max_output_tokens == self.options.max_output_tokens
    }
    fn route_matches(&self, home: &std::path::Path, current: &Config, attempted: &Config) -> bool {
        let Some(mut selected) = self.endpoint.as_ref().map_or_else(
            || Some(current.clone()),
            |endpoint| endpoint.load(home, current).ok(),
        ) else {
            return false;
        };
        selected.model.clone_from(&self.model);
        attempted == &self.route && selected == self.route
    }
    fn idle(&self, view: &View) -> bool {
        let receipts = &view.authority.receipts;
        !view.running
            && view.revision == self.revision
            && view.generation == self.generation
            && view.authority.route.generation == self.route_generation
            && receipts.back().is_some_and(|last| self.owner(last))
            && receipts.iter().all(|r| r.status == "terminal")
    }
    fn owner(&self, last: &Receipt) -> bool {
        last.id == self.id
            && last.generation == self.generation
            && last.status == "terminal"
            && last.outcome.as_deref() == Some("complete")
            && self.same_route_options(&last.options, &last.model, last.route_generation)
            && personal(last)
    }
    fn waiting(&self, view: &View) -> bool {
        let mut iter = view.authority.receipts.iter().rev();
        let Some(next) = iter.next() else {
            return false;
        };
        view.running
            && view.authority.route.generation == self.route_generation
            && self.generation.checked_add(1) == Some(view.generation)
            && self.revision.checked_add(1) == Some(view.revision)
            && view.current_admission.as_deref() == Some(next.id.as_str())
            && next.status == "started"
            && next.generation == view.generation
            && self.same_route_options(&next.options, &next.model, next.route_generation)
            && personal(next)
            && iter.next().is_some_and(|r| self.owner(r))
            && iter.all(|r| r.status == "terminal")
    }
    fn permits(&self, home: &std::path::Path, session: &LiveSession, config: &Config, publishing: bool) -> bool {
        let summary = lock(&session.summary);
        let settings = lock(&session.settings);
        let current = lock(&session.config);
        let view = lock(&session.view);
        operator_conversation(&summary, &settings)
            && self.route_matches(home, &current, config)
            && self.same_route_options(&settings.generation_options, &self.model, self.route_generation)
            && view.authority.allows_background()
            && (self.idle(&view) || (publishing && self.waiting(&view)))
    }
}
impl Shared {
    pub(super) fn schedule_summary(
        self: &Arc<Self>,
        session: &Arc<LiveSession>,
        admission: &Receipt,
        route: &Config,
        work: mercury_engine::SummaryPreparation,
        cancel: CancellationToken,
    ) {
        if !personal(admission) {
            return;
        }
        let current = lock(&session.config).clone();
        let Ok(bound) = admission.bound_route(self.library.root(), current) else {
            return;
        };
        if bound.config != *route || bound.group != admission.options.provider_group {
            return;
        }
        let revision = lock(&session.view).revision;
        let window = Window {
            id: admission.id.clone(),
            model: admission.model.clone(),
            generation: admission.generation,
            route_generation: admission.route_generation,
            revision,
            endpoint: admission.admitted_endpoint.clone(),
            route: route.clone(),
            options: admission.options.clone(),
        };
        let owner = Arc::clone(self);
        let session = Arc::clone(session);
        let delay = work.delay();
        let project = work.rolling_projection();
        // A sleeping idle timer is not in-flight inference. Never make an
        // interactive request wait for its timer or hold a provider slot.
        let (reserved, later) = if delay.is_zero() {
            (work.reserve(), None)
        } else {
            (None, Some(work))
        };
        self.gateway_tasks.spawn(async move {
            let execute = async {
                let work = if let Some(job) = later {
                    tokio::time::sleep(delay).await;
                    job.reserve()
                } else {
                    reserved
                };
                let Some(work) = work else {
                    return;
                };
                let authorized = |route: &Config, publishing: bool| {
                    !owner.shutdown.is_cancelled()
                        && !owner.admission_paused.is_cancelled()
                        && window.permits(owner.library.root(), &session, route, publishing)
                };
                let result = work.run_guarded(cancel.clone(), authorized).await;
                if matches!(result, Ok(true))
                    && let Some(project) = project
                {
                    owner.commit_rolling(&session, &window, &cancel, project);
                }
            };
            tokio::select! { biased;
                _=owner.shutdown.cancelled()=>{},
                _=owner.admission_paused.cancelled()=>{},
                _=cancel.cancelled()=>{},
                _=execute=>{},
            }
        });
    }
    fn commit_rolling(
        &self,
        session: &LiveSession,
        window: &Window,
        cancel: &CancellationToken,
        project: impl FnOnce(&History) -> Option<History>,
    ) {
        // No wait on a foreground compressor or new turn. If it won, it can
        // consume the durable draft itself. No lock is held across inference.
        let Ok(mut engine) = session.engine.try_lock() else {
            return;
        };
        let Some(draft) = project(engine.history()) else {
            return;
        };
        let _admissions = lock(&self.admissions);
        if cancel.is_cancelled()
            || self.shutdown.is_cancelled()
            || self.admission_paused.is_cancelled()
            || !window.permits(self.library.root(), session, &window.route, false)
        {
            return;
        }
        let mut view = lock(&session.view);
        if !window.idle(&view) || &view.history != engine.history() {
            return;
        }
        let Ok(authority) = serde_json::to_value(&view.authority) else {
            return;
        };
        if session
            .writer
            .commit_refreshing_prompt(Some(&draft), &authority)
            .is_err()
        {
            return;
        }
        engine.accept_committed_history(draft.clone());
        view.history = draft;
        view.revision += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selected_per_turn_model_stays_bound_but_endpoint_rotation_fences_work() {
        let root = tempfile::tempdir().unwrap();
        let base = Config {
            base_url: "http://127.0.0.1:12345/v1".into(),
            model: "default-model".into(),
            api_key: "fixture-key".into(),
            ..Default::default()
        };
        let mut selected = base.clone();
        selected.model = "turn-model".into();
        let window = Window {
            id: "turn".into(),
            model: selected.model.clone(),
            generation: 1,
            route_generation: 1,
            revision: 1,
            endpoint: Some(provider_catalog::ModelEndpoint::new(None, &base).unwrap()),
            route: selected.clone(),
            options: GenerationOptions::default(),
        };
        assert!(window.route_matches(root.path(), &base, &selected));
        let mut changed_key = base.clone();
        changed_key.api_key = "rotated-key".into();
        assert!(!window.route_matches(root.path(), &changed_key, &selected));
        let mut changed_attempt = selected;
        changed_attempt.model = "different-model".into();
        assert!(!window.route_matches(root.path(), &base, &changed_attempt));
    }
}
