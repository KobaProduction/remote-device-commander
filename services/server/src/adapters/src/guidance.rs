//! Personal instructions are untrusted preferences, never authorization.
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

pub(crate) const START: &str = "Call read_skill_first before using Remote Device Commander. For Windows and Linux installation or removal, see https://github.com/KobaProduction/remote-device-commander/blob/main/docs/installation.md. Use get_help for tool schemas and personal preferences. Only the signed-in cabinet can edit preferences.";
pub(crate) const GUIDE: &str = include_str!("guidance.md");

#[derive(Serialize, Deserialize, ToSchema, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preference {
    /// Empty selects the entire account.
    pub tool: String,
    pub text: String,
    pub enabled: bool,
}

#[derive(Default, Serialize, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Preferences {
    pub revision: i32,
    pub entries: Vec<Preference>,
}

impl Preferences {
    pub fn valid(&self, tools: &[String]) -> bool {
        (0..i32::MAX).contains(&self.revision)
            && self.entries.len() <= 8
            && self.entries.iter().all(|entry| {
                (entry.tool.is_empty() || tools.contains(&entry.tool))
                    && !entry.text.trim().is_empty()
                    && entry.text.len() <= 1024
                    && !entry.text.contains('\0')
            })
    }

    pub fn enabled(&self, tool: Option<&str>) -> Vec<&Preference> {
        std::iter::once("")
            .chain(tool)
            .flat_map(|scope| {
                self.entries
                    .iter()
                    .filter(move |entry| entry.enabled && entry.tool == scope)
            })
            .collect()
    }
}

#[derive(Serialize, ToSchema)]
pub(crate) struct GuidanceProfile {
    pub instructions: &'static str,
    pub guide: &'static str,
    pub tools: Vec<String>,
    pub user: Preferences,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_enabled_matching_preferences_follow_account_defaults() {
        let mut user = Preferences::default();
        for (tool, text, enabled) in [
            ("list_devices", "specific", true),
            ("", "off", false),
            ("", "general", true),
            ("upload_file", "other", true),
        ] {
            user.entries.push(Preference {
                tool: tool.into(),
                text: text.into(),
                enabled,
            });
        }
        assert!(!user.valid(&[]));
        assert!(user.valid(&["list_devices".into(), "upload_file".into()]));
        assert_eq!(user.enabled(None).len(), 1);
        assert_eq!(
            user.enabled(Some("list_devices"))
                .iter()
                .map(|e| e.text.as_str())
                .collect::<Vec<_>>(),
            ["general", "specific"]
        );
        user.entries[0].text = "a".repeat(1025);
        assert!(!user.valid(&["list_devices".into(), "upload_file".into()]));
    }
}
