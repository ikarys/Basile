//! Pure authorization policy for alert-sleuth.

use crate::{Principal, Role};

/// Actions that can be authorized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ViewPortal,
    RunTool,
    ViewAudit,
    ManagePlatform,
}

/// Minimum role required for an action.
pub fn min_role(action: Action) -> Role {
    match action {
        Action::ViewPortal => Role::Viewer,
        Action::RunTool => Role::Operator,
        Action::ViewAudit => Role::Admin,
        Action::ManagePlatform => Role::Admin,
    }
}

/// Decide whether a principal may perform an action.
pub fn can(principal: &Principal, action: Action) -> bool {
    let required = min_role(action);
    principal.roles.iter().any(|role| *role >= required)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn principal_with_roles(roles: Vec<Role>) -> Principal {
        Principal {
            subject: "subject".to_string(),
            name: "Name".to_string(),
            email: None,
            roles,
        }
    }

    #[test]
    fn viewer_can_view_portal_only() {
        let principal = principal_with_roles(vec![Role::Viewer]);

        assert!(can(&principal, Action::ViewPortal));
        assert!(!can(&principal, Action::RunTool));
        assert!(!can(&principal, Action::ViewAudit));
        assert!(!can(&principal, Action::ManagePlatform));
    }

    #[test]
    fn operator_can_view_portal_and_run_tools() {
        let principal = principal_with_roles(vec![Role::Operator]);

        assert!(can(&principal, Action::ViewPortal));
        assert!(can(&principal, Action::RunTool));
        assert!(!can(&principal, Action::ViewAudit));
        assert!(!can(&principal, Action::ManagePlatform));
    }

    #[test]
    fn admin_can_do_everything() {
        let principal = principal_with_roles(vec![Role::Admin]);

        assert!(can(&principal, Action::ViewPortal));
        assert!(can(&principal, Action::RunTool));
        assert!(can(&principal, Action::ViewAudit));
        assert!(can(&principal, Action::ManagePlatform));
    }

    #[test]
    fn principal_with_no_roles_can_do_nothing() {
        let principal = principal_with_roles(Vec::new());

        assert!(!can(&principal, Action::ViewPortal));
        assert!(!can(&principal, Action::RunTool));
        assert!(!can(&principal, Action::ViewAudit));
        assert!(!can(&principal, Action::ManagePlatform));
    }
}
