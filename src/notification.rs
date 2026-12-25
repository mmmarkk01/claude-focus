//! The types of notification Claude Code sends.

use anyhow::{anyhow, Error};
use serde::{Deserialize, Serialize};
use std::fmt;

/// `notification_type` in the hook's input, and what `notify_types` in the
/// config lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum NotificationType {
    PermissionPrompt,
    IdlePrompt,
    ElicitationDialog,
    AuthSuccess,
    ElicitationUrlDialog,
    ElicitationComplete,
    ElicitationResponse,
    /// One we don't know: new in Claude Code, or a typo in the config. Neither
    /// may make the rest of the input or the config unusable.
    Other(String),
}

/// What an alert for a type looks like when Claude Code sends no message.
#[derive(Debug, PartialEq, Eq)]
pub struct Banner {
    pub title: &'static str,
    pub message: &'static str,
    /// For notify-send. `critical` cuts through and stays (GNOME ignores the
    /// expire time for it).
    pub urgency: &'static str,
}

impl NotificationType {
    /// The types `config set` takes. The rest are for the list of waiting
    /// sessions, but alert too when somebody adds them to the file by hand.
    pub const CONFIGURABLE: [Self; 4] = [
        Self::PermissionPrompt,
        Self::IdlePrompt,
        Self::ElicitationDialog,
        Self::AuthSuccess,
    ];

    /// Every type but `Other`.
    const KNOWN: [Self; 7] = [
        Self::PermissionPrompt,
        Self::IdlePrompt,
        Self::ElicitationDialog,
        Self::AuthSuccess,
        Self::ElicitationUrlDialog,
        Self::ElicitationComplete,
        Self::ElicitationResponse,
    ];

    pub fn name(&self) -> &str {
        match self {
            Self::PermissionPrompt => "permission_prompt",
            Self::IdlePrompt => "idle_prompt",
            Self::ElicitationDialog => "elicitation_dialog",
            Self::AuthSuccess => "auth_success",
            Self::ElicitationUrlDialog => "elicitation_url_dialog",
            Self::ElicitationComplete => "elicitation_complete",
            Self::ElicitationResponse => "elicitation_response",
            Self::Other(name) => name,
        }
    }

    /// What to say about a name that isn't one of the types to choose from.
    pub fn unknown_error(name: &str) -> Error {
        anyhow!(
            "unknown notification type {name:?}: expected any of {}",
            Self::CONFIGURABLE.each_ref().map(Self::name).join(", ")
        )
    }

    pub fn banner(&self) -> Banner {
        match self {
            Self::PermissionPrompt => Banner {
                title: "Claude Code — Permission Required",
                message: "Claude Code needs your permission to continue.",
                urgency: "critical",
            },
            Self::IdlePrompt => Banner {
                title: "Claude Code — Ready for Input",
                message: "Claude Code is waiting for your input.",
                urgency: "normal",
            },
            Self::ElicitationDialog => Banner {
                title: "Claude Code — Question",
                message: "Claude Code has a question for you.",
                urgency: "normal",
            },
            Self::AuthSuccess => Banner {
                title: "Claude Code — Authenticated",
                message: "Authentication successful.",
                urgency: "normal",
            },
            Self::ElicitationUrlDialog
            | Self::ElicitationComplete
            | Self::ElicitationResponse
            | Self::Other(_) => Banner {
                title: "Claude Code",
                message: "Claude Code needs attention.",
                urgency: "normal",
            },
        }
    }
}

impl From<String> for NotificationType {
    fn from(name: String) -> Self {
        Self::KNOWN
            .into_iter()
            .find(|t| t.name() == name)
            .unwrap_or(Self::Other(name))
    }
}

impl From<&str> for NotificationType {
    fn from(name: &str) -> Self {
        name.to_string().into()
    }
}

impl From<NotificationType> for String {
    fn from(t: NotificationType) -> Self {
        t.name().to_string()
    }
}

impl fmt::Display for NotificationType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(self.name())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_names_are_those_that_claude_code_uses() {
        for (name, t) in [
            ("permission_prompt", NotificationType::PermissionPrompt),
            ("idle_prompt", NotificationType::IdlePrompt),
            ("elicitation_dialog", NotificationType::ElicitationDialog),
            ("auth_success", NotificationType::AuthSuccess),
            (
                "elicitation_url_dialog",
                NotificationType::ElicitationUrlDialog,
            ),
            (
                "elicitation_complete",
                NotificationType::ElicitationComplete,
            ),
            (
                "elicitation_response",
                NotificationType::ElicitationResponse,
            ),
        ] {
            assert_eq!(t.name(), name);
            assert_eq!(NotificationType::from(name), t);
        }
    }

    #[test]
    fn an_unknown_name_is_kept() {
        let t: NotificationType = serde_json::from_str("\"brand_new\"").unwrap();
        assert_eq!(t, NotificationType::Other("brand_new".into()));
        assert_eq!(serde_json::to_string(&t).unwrap(), "\"brand_new\"");
        assert_eq!(t.banner().title, "Claude Code");
    }

    #[test]
    fn only_permission_prompts_are_critical() {
        assert_eq!(
            NotificationType::PermissionPrompt.banner().urgency,
            "critical"
        );
        for t in ["idle_prompt", "elicitation_dialog", "auth_success", ""] {
            assert_eq!(NotificationType::from(t).banner().urgency, "normal", "{t}");
        }
    }
}
