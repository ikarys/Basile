//! Pure domain types and rules for basile (no IO).

use serde::{Deserialize, Serialize};
use time::format_description::well_known::Rfc3339;
use time::{OffsetDateTime, UtcOffset};
use uuid::Uuid;

/// `2026-01-02T03:04:05Z`: UTC, whole seconds, the form shown to the model and the user.
pub fn rfc3339_secs(at: OffsetDateTime) -> String {
    at.to_offset(UtcOffset::UTC)
        .replace_nanosecond(0)
        .expect("0 is a valid nanosecond")
        .format(&Rfc3339)
        .expect("a UTC instant formats as RFC 3339")
}

/// A `Copy` enum with a stable string form for storage and JSON.
macro_rules! string_enum {
    ($(#[$m:meta])* $name:ident { $($variant:ident => $s:literal),+ $(,)? }) => {
        $(#[$m])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        pub enum $name { $($variant),+ }

        impl $name {
            /// Stable string form used in storage and JSON.
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $s),+ }
            }

            /// Parse from the stable string form.
            pub fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some(Self::$variant),)+ _ => None }
            }
        }
    };
}

pub mod alert;
pub mod citations;
pub mod confidence;
pub mod correlation;
pub mod headers;
pub mod investigation;
pub mod memory;
pub mod password;
pub mod plan;
pub mod policy;
pub mod proposal;
pub mod run;
pub mod settings;
pub mod stats;
pub mod tools;

/// Role within one team, ordered from least to most privileged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TeamRole {
    Viewer,
    Operator,
    TeamAdmin,
}

impl TeamRole {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::TeamAdmin => "team_admin",
        }
    }

    /// Parse a role from its stable string form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "viewer" => Some(Self::Viewer),
            "operator" => Some(Self::Operator),
            "team_admin" => Some(Self::TeamAdmin),
            _ => None,
        }
    }
}

/// A user's role in one team.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Membership {
    pub team_id: Uuid,
    pub role: TeamRole,
}

/// Everything the policy needs to know about what a user may do.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Access {
    pub platform_admin: bool,
    pub memberships: Vec<Membership>,
}

impl Access {
    /// True when the user is not an admin and belongs to no team.
    pub fn is_empty(&self) -> bool {
        !self.platform_admin && self.memberships.is_empty()
    }
}

/// Authenticated principal used by authorization checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub subject: String,
    pub name: String,
    pub email: Option<String>,
    pub access: Access,
}
