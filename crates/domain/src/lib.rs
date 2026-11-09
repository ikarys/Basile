//! Pure domain types and rules for alert-sleuth (no IO).

pub mod policy;

/// Platform role levels, ordered from least to most privileged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    Viewer,
    Operator,
    Admin,
}

impl Role {
    /// Stable string form used in configuration and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Viewer => "viewer",
            Self::Operator => "operator",
            Self::Admin => "admin",
        }
    }

    /// Parse a role from its stable string form.
    pub fn parse(s: &str) -> Option<Role> {
        match s {
            "viewer" => Some(Self::Viewer),
            "operator" => Some(Self::Operator),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }
}

/// Authenticated principal used by authorization checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Principal {
    pub subject: String,
    pub name: String,
    pub email: Option<String>,
    pub roles: Vec<Role>,
}

/// Maps IdP groups to platform roles.
#[derive(Clone, Debug, Default)]
pub struct RoleMapping {
    pub admin_groups: Vec<String>,
    pub operator_groups: Vec<String>,
    pub viewer_groups: Vec<String>,
    pub default_role: Option<Role>,
}

impl RoleMapping {
    /// Resolve roles for a set of IdP groups.
    pub fn roles_for(&self, groups: &[String]) -> Vec<Role> {
        let mut roles = Vec::new();

        if groups
            .iter()
            .any(|group| self.admin_groups.iter().any(|admin| admin == group))
        {
            roles.push(Role::Admin);
        }

        if groups.iter().any(|group| {
            self.operator_groups
                .iter()
                .any(|operator| operator == group)
        }) {
            roles.push(Role::Operator);
        }

        if groups
            .iter()
            .any(|group| self.viewer_groups.iter().any(|viewer| viewer == group))
        {
            roles.push(Role::Viewer);
        }

        roles.sort();
        roles.dedup();

        if roles.is_empty()
            && let Some(default_role) = self.default_role
        {
            roles.push(default_role);
        }

        roles
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_parse_and_as_str_roundtrip() {
        assert_eq!(Role::parse("viewer"), Some(Role::Viewer));
        assert_eq!(Role::parse("operator"), Some(Role::Operator));
        assert_eq!(Role::parse("admin"), Some(Role::Admin));
        assert_eq!(Role::parse("unknown"), None);

        assert_eq!(Role::Viewer.as_str(), "viewer");
        assert_eq!(Role::Operator.as_str(), "operator");
        assert_eq!(Role::Admin.as_str(), "admin");
    }

    #[test]
    fn roles_for_single_match() {
        let mapping = RoleMapping {
            admin_groups: vec!["admins".to_string()],
            operator_groups: vec!["operators".to_string()],
            viewer_groups: vec!["viewers".to_string()],
            default_role: None,
        };

        assert_eq!(
            mapping.roles_for(&["viewers".to_string()]),
            vec![Role::Viewer]
        );
    }

    #[test]
    fn roles_for_multiple_matches_are_sorted_and_deduped() {
        let mapping = RoleMapping {
            admin_groups: vec!["admins".to_string(), "platform-admins".to_string()],
            operator_groups: vec!["operators".to_string()],
            viewer_groups: vec!["viewers".to_string()],
            default_role: None,
        };

        let groups = vec![
            "viewers".to_string(),
            "operators".to_string(),
            "platform-admins".to_string(),
            "operators".to_string(),
        ];

        assert_eq!(
            mapping.roles_for(&groups),
            vec![Role::Viewer, Role::Operator, Role::Admin]
        );
    }

    #[test]
    fn roles_for_no_match_uses_default() {
        let mapping = RoleMapping {
            admin_groups: vec!["admins".to_string()],
            operator_groups: vec!["operators".to_string()],
            viewer_groups: vec!["viewers".to_string()],
            default_role: Some(Role::Viewer),
        };

        assert_eq!(
            mapping.roles_for(&["unknown".to_string()]),
            vec![Role::Viewer]
        );
    }

    #[test]
    fn roles_for_no_match_and_no_default_is_empty() {
        let mapping = RoleMapping {
            admin_groups: vec!["admins".to_string()],
            operator_groups: vec!["operators".to_string()],
            viewer_groups: vec!["viewers".to_string()],
            default_role: None,
        };

        assert!(mapping.roles_for(&["unknown".to_string()]).is_empty());
    }
}
