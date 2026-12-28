//! Explicit shortcut placements shared by all desktop layouts.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

/// Only destinations are configurable. In particular, recovery, search and
/// in-flight actions have no entry here, even in hand-edited preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Control {
    Projects,
    Artifacts,
    Routines,
    Inbox,
    Capabilities,
    Messaging,
    Webhooks,
    Profiles,
    StarMap,
    Agents,
    Usage,
    Files,
    Terminal,
    Review,
    Plugins,
    Hud,
    CommandCenter,
    Pets,
}

impl Control {
    pub(crate) const ALL: &'static [Self] = &[
        Self::Projects,
        Self::Artifacts,
        Self::Routines,
        Self::Inbox,
        Self::Capabilities,
        Self::Messaging,
        Self::Webhooks,
        Self::Profiles,
        Self::StarMap,
        Self::Agents,
        Self::Usage,
        Self::Files,
        Self::Terminal,
        Self::Review,
        Self::Plugins,
        Self::Hud,
        Self::CommandCenter,
        Self::Pets,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Projects => crate::i18n::tr("Projects"),
            Self::Artifacts => crate::i18n::tr("Artifacts"),
            Self::Routines => crate::i18n::tr("Routines"),
            Self::Inbox => crate::i18n::tr("Inbox"),
            Self::Capabilities => crate::i18n::tr("Capabilities"),
            Self::Messaging => crate::i18n::tr("Messaging"),
            Self::Webhooks => crate::i18n::tr("Webhooks"),
            Self::Profiles => crate::i18n::tr("Profiles"),
            Self::StarMap => crate::i18n::tr("Star map"),
            Self::Agents => crate::i18n::tr("Agents"),
            Self::Usage => crate::i18n::tr("Usage"),
            Self::Files => crate::i18n::tr("Files"),
            Self::Terminal => crate::i18n::tr("Terminal"),
            Self::Review => crate::i18n::tr("Review changes"),
            Self::Plugins => crate::i18n::tr("Plugin pages"),
            Self::Hud => crate::i18n::tr("HUD mode"),
            Self::CommandCenter => crate::i18n::tr("Command Center"),
            Self::Pets => crate::i18n::tr("Pets"),
        }
    }

    pub(crate) fn glyph(self) -> &'static str {
        match self {
            Self::Projects => "root-folder",
            Self::Artifacts => "files",
            Self::Routines => "clock",
            Self::Inbox => "bell",
            Self::Capabilities => "symbol-misc",
            Self::Messaging => "organization",
            Self::Webhooks => "plug",
            Self::Profiles => "account",
            Self::StarMap => "ruby",
            Self::Agents => "robot",
            Self::Usage => "graph-line",
            Self::Files => "folder",
            Self::Terminal => "terminal",
            Self::Review => "arrow-both",
            Self::Plugins => "extensions",
            Self::Hud => "screen-normal",
            Self::CommandCenter => "dashboard",
            Self::Pets => "smiley",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Placement {
    Visible,
    More,
    Hidden,
}

/// Omitted keys follow the current layout. Never write the effective defaults
/// back as overrides when changing layout or editing a different control.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct Controls(BTreeMap<Control, Placement>);

impl<'de> Deserialize<'de> for Controls {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Discard an unrecognized entry, not the user's entire Appearance file.
        let mut controls = Self::default();
        if let serde_json::Value::Object(entries) = serde_json::Value::deserialize(deserializer)? {
            for (key, value) in entries {
                if let Ok(control) = Control::deserialize(serde_json::Value::String(key))
                    && let Ok(placement) = Placement::deserialize(value)
                {
                    controls.set(control, placement);
                }
            }
        }
        Ok(controls)
    }
}

impl Controls {
    pub(crate) fn placement(&self, control: Control, reading: bool) -> Placement {
        use Control::*;
        match self.0.get(&control) {
            Some(&placement) => placement,
            None => match control {
                Projects | Artifacts | Routines | Inbox | Capabilities => Placement::Visible,
                Pets => Placement::More,
                _ if reading => Placement::More,
                _ => Placement::Visible,
            },
        }
    }

    pub(crate) fn set(&mut self, control: Control, placement: Placement) {
        self.0.insert(control, placement);
    }
}

#[cfg(test)]
mod tests {
    use super::{Control, Controls, Placement};
    use serde_json::json;

    #[test]
    fn reading_defaults_keep_the_five_destinations_in_order() {
        use Control::*;
        let controls = Controls::default();
        let visible: Vec<_> = Control::ALL.iter().copied()
            .filter(|&c| controls.placement(c, true) == Placement::Visible)
            .collect();
        assert_eq!(visible, [Projects, Artifacts, Routines, Inbox, Capabilities]);
        for &control in Control::ALL {
            if !visible.contains(&control) {
                assert_eq!(controls.placement(control, true), Placement::More);
            }
        }
        for item in [Projects, Artifacts, Routines, Inbox, Capabilities, Messaging, Webhooks,
            Profiles, StarMap, Agents, Usage, Files, Terminal, Review, Plugins, Hud, CommandCenter]
        {
            assert_eq!(controls.placement(item, false), Placement::Visible);
        }
        assert_eq!(controls.placement(Pets, false), Placement::More);
        assert_eq!(serde_json::to_value(controls).unwrap(), json!({}));
    }

    #[test]
    fn reading_overrides_survive_switches_and_repeated_edits_until_restore() {
        let mut controls = Controls::default();
        for &control in Control::ALL {
            assert!(!control.label().is_empty());
            assert!(!control.glyph().is_empty());
            for placement in [Placement::Hidden, Placement::More, Placement::Visible] {
                controls.set(control, placement);
                let saved = controls.clone();
                controls.set(control, placement);
                assert_eq!(controls, saved);
                for reading in [false, true] {
                    assert_eq!(controls.placement(control, reading), placement);
                }
            }
        }
        let value = serde_json::to_value(&controls).unwrap();
        assert_eq!(value.as_object().unwrap().len(), 18);
        assert_eq!(serde_json::from_value::<Controls>(value).unwrap(), controls);
        assert_eq!(Controls::default().placement(Control::Files, true), Placement::More);
    }

    #[test]
    fn reading_unknown_keys_and_bad_placements_cannot_hide_essential_actions() {
        let controls: Controls = serde_json::from_value(json!({
            "star_map": "hidden", "command_center": "more", "plugins": "visible",
            "artifacts": "future", "terminal": false, "future": {"placement": 4},
            "new": "hidden", "search": "hidden", "settings": "hidden", "more": "hidden",
            "customize": "hidden", "stop": "hidden", "approvals": "hidden", "warnings": "hidden"
        })).unwrap();
        assert_eq!(controls.placement(Control::StarMap, false), Placement::Hidden);
        assert_eq!(controls.placement(Control::CommandCenter, false), Placement::More);
        assert_eq!(controls.placement(Control::Plugins, true), Placement::Visible);
        assert_eq!(controls.placement(Control::Artifacts, true), Placement::Visible);
        assert_eq!(controls.placement(Control::Terminal, true), Placement::More);
        assert_eq!(serde_json::to_value(controls).unwrap(), json!({
            "star_map": "hidden", "command_center": "more", "plugins": "visible"
        }));
        for malformed in [json!(null), json!([]), json!("old")] {
            assert_eq!(serde_json::from_value::<Controls>(malformed).unwrap(), Controls::default());
        }
    }
}
