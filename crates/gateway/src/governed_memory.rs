//! Resolve protected REL destinations from local configuration and the saved gateway catalog.
use super::*;

use crate::teams::{general_scope, resource_scope};
use reliquary_governance::{ProfileId, RelOwnerId, ScopeDefinition, ScopeId, ScopeKind};


pub(super) const METHODS: &[&str] = &[];

const SERVICE_CONFIG: &str = "plugin-data/reliquary-governed.json";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct ProtectedRoute {
    pub profile: ProfileId,
    pub scope: ScopeId,
    pub owner: RelOwnerId,
    pub source_identity: Option<SourceIdentity>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct SourceIdentity {
    pub profile: String,
    pub principal: String,
}


impl Shared {
    /// Once a profile points at governed storage, stock plain clients must
    /// stop reading any previous mounts of the same owners or their parents.
    pub(super) fn requires_governed_memory(&self) -> Result<bool> {
        if !stock_plugins::has_memory_plugin() {
            return Ok(false);
        }
        match fs::symlink_metadata(self.library.root().join(SERVICE_CONFIG)) {
            Ok(_) => return Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let Some(catalog) = self.auth.teams.catalog() else {
            return Ok(false);
        };
        let snapshot = catalog.snapshot(&catalog.trusted_recovery_actor()?)?;
        Ok(!snapshot.rels.is_empty())
    }

    pub(super) fn governed_memory_selected(&self) -> Result<bool> {
        use mercury_engine::settings::{MemoryProvider, ProfileSettings};
        if !self.requires_governed_memory()? {
            return Ok(false);
        }
        let provider = ProfileSettings::load(self.library.root())?.memory_provider;
        Ok(matches!(
            provider,
            MemoryProvider::Auto | MemoryProvider::Reliquary
        ))
    }

    pub(super) fn prepare_governed_memory(
        &self,
        session: &LiveSession,
        summary: &SessionSummary,
        login: Option<&auth::mercury::VerifiedLogin>,
    ) -> Option<ProtectedRoute> {
        let login = login?;
        if !self.auth.verified_login_is_live(login)
            || summary.archived
            || !matches!(summary.source, mercury_library::SessionSource::Native)
        {
            return None;
        }
        let mut settings = lock(&session.settings);
        let route = self
            .protected_route(summary, settings.memory_binding.as_ref())
            .ok()??;
        if let Some(saved) = &settings.governed_memory {
            if saved != &route {
                return None;
            }
        } else {
            let mut prepared = settings.clone();
            prepared.governed_memory = Some(route.clone());
            prepared.save(&summary.directory).ok()?;
            *settings = prepared;
        }
        Some(route)
    }


    /// An existing transcript may only use the owner selected by its saved
    /// audience and the same current policy. A configured profile never
    /// substitutes a different owner when that registration is unavailable.
    pub(super) fn protected_route(
        &self,
        summary: &SessionSummary,
        saved: Option<&CaptureBinding>,
    ) -> Result<Option<ProtectedRoute>> {
        use mercury_engine::settings::{MemoryProvider, ProfileSettings};
        let Some(plugin) = stock_plugins::memory_plugin() else {
            return Ok(None);
        };
        let settings = ProfileSettings::load(self.library.root())?;
        if !matches!(
            settings.memory_provider,
            MemoryProvider::Auto | MemoryProvider::Reliquary
        ) || !self.requires_governed_memory()?
        {
            return Ok(None);
        }
        let catalog = self
            .auth
            .teams
            .catalog()
            .context("Governed memory policy is unavailable")?;
        let snapshot = catalog.snapshot(&catalog.trusted_recovery_actor()?)?;
        let profile = catalog.profile();
        let (kind, scope, home, project) = match self.library.roster_audience(&summary.id)? {
            Some(mercury_library::RosterAudience::Bot {
                registration_id,
                profile_name,
            }) => (
                ScopeKind::Bot,
                resource_scope(profile, ScopeKind::Bot, &registration_id),
                self.library.bot_profile(&profile_name)?,
                None,
            ),
            Some(mercury_library::RosterAudience::Group { group_id }) => (
                ScopeKind::Group,
                resource_scope(profile, ScopeKind::Group, &group_id),
                self.library.root().to_owned(),
                None,
            ),
            None => match &summary.project_id {
                Some(project) => {
                    ensure!(
                        self.library
                            .projects()?
                            .iter()
                            .any(|entry| entry.id == *project),
                        "Governed project registration is unavailable"
                    );
                    (
                        ScopeKind::Project,
                        resource_scope(profile, ScopeKind::Project, project),
                        self.library.root().to_owned(),
                        Some(project.as_str()),
                    )
                }
                None => (
                    ScopeKind::General,
                    general_scope(profile),
                    self.library.root().to_owned(),
                    None,
                ),
            },
        };
        let definition = snapshot
            .scopes
            .get(&scope)
            .filter(|definition| definition.kind == kind)
            .context("Governed memory scope is not registered")?;
        let preferred = if kind == ScopeKind::Group {
            None
        } else if let Some(saved) = saved {
            Some(
                saved
                    .rel_id
                    .as_str()
                    .parse::<RelOwnerId>()
                    .context("Invalid saved REL owner identity")?,
            )
        } else {
            plugin
                .registered_capture_owner(&home, project)?
                .map(RelOwnerId::from_bytes)
        };
        let owner = select_owner(definition, preferred)?;
        if kind == ScopeKind::Group {
            ensure!(
                !snapshot
                    .scopes
                    .iter()
                    .any(|(id, other)| *id != scope && other.rels.contains(&owner)),
                "A group's primary REL must be dedicated to that group"
            );
        }
        ensure!(
            snapshot.rels.contains(&owner),
            "Governed REL owner is not registered"
        );
        Ok(Some(ProtectedRoute {
            profile,
            scope,
            owner,
            source_identity: saved.map(|binding| SourceIdentity {
                profile: binding.profile_id.clone(),
                principal: binding.principal_id.clone(),
            }),
        }))
    }
}

fn select_owner(definition: &ScopeDefinition, preferred: Option<RelOwnerId>) -> Result<RelOwnerId> {
    if let Some(owner) = preferred {
        ensure!(
            definition.rels.contains(&owner),
            "Recorded REL is unavailable in the governed scope"
        );
        return Ok(owner);
    }
    ensure!(
        definition.kind != ScopeKind::Bot,
        "The bot has no existing enrolled REL"
    );
    let mut owners = definition.rels.iter().copied();
    let owner = owners
        .next()
        .context("Scope has no protected REL binding")?;
    ensure!(owners.next().is_none(), "Scope has no unique primary REL");
    Ok(owner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protected_roster_never_falls_back_to_another_rel() {
        let bot = RelOwnerId::from_bytes([1; 16]);
        let other = RelOwnerId::from_bytes([2; 16]);
        let mut scope = ScopeDefinition {
            name: "Bot".into(),
            kind: ScopeKind::Bot,
            rels: [other].into(),
        };
        assert!(select_owner(&scope, Some(bot)).is_err());
        assert!(select_owner(&scope, None).is_err());
        scope.rels.insert(bot);
        assert_eq!(select_owner(&scope, Some(bot)).unwrap(), bot);
        scope.kind = ScopeKind::Group;
        assert!(select_owner(&scope, None).is_err());
        scope.rels.remove(&other);
        assert_eq!(select_owner(&scope, None).unwrap(), bot);
    }

}
