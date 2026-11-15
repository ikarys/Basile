//! Pure authorization policy for basile.

use uuid::Uuid;

use crate::{Principal, TeamRole};

/// Where an action applies.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    Platform,
    Team(Uuid),
    /// A case of `team`; `is_author` is whether the caller opened it.
    Case {
        team: Uuid,
        is_author: bool,
    },
}

/// Actions that can be authorized.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    ViewPortal,
    RunTool,
    ViewTeam,
    ManageTeamTools,
    ViewAudit,
    ManagePlatform,
    CloseCase,
    DeleteCase,
    DecideProposal,
}

impl Action {
    /// Stable string form, recorded as the target of denied-access audit events.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ViewPortal => "view_portal",
            Self::RunTool => "run_tool",
            Self::ViewTeam => "view_team",
            Self::ManageTeamTools => "manage_team_tools",
            Self::ViewAudit => "view_audit",
            Self::ManagePlatform => "manage_platform",
            Self::CloseCase => "close_case",
            Self::DeleteCase => "delete_case",
            Self::DecideProposal => "decide_proposal",
        }
    }
}

/// Decide whether a principal may perform an action in a scope.
///
/// Platform admins may do anything. Everyone else needs a membership: any one
/// grants the portal, and team actions need a sufficient role in that very team.
pub fn can(principal: &Principal, action: Action, scope: Scope) -> bool {
    let access = &principal.access;
    if access.platform_admin {
        return true;
    }
    let team_role = |team: Uuid| {
        access
            .memberships
            .iter()
            .filter(|m| m.team_id == team)
            .map(|m| m.role)
            .max()
    };
    match (action, scope) {
        (Action::ViewPortal, Scope::Platform) => !access.memberships.is_empty(),
        (Action::ViewTeam, Scope::Team(t)) => team_role(t) >= Some(TeamRole::Viewer),
        (Action::RunTool, Scope::Team(t)) => team_role(t) >= Some(TeamRole::Operator),
        (Action::ManageTeamTools | Action::DecideProposal, Scope::Team(t)) => {
            team_role(t) >= Some(TeamRole::TeamAdmin)
        }
        (Action::CloseCase, Scope::Case { team, is_author }) => {
            let role = team_role(team);
            role >= Some(TeamRole::TeamAdmin) || (is_author && role >= Some(TeamRole::Operator))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Access, Membership, TeamRole};
    use uuid::Uuid;

    const ACTIONS: [Action; 9] = [
        Action::ViewPortal,
        Action::RunTool,
        Action::ViewTeam,
        Action::ManageTeamTools,
        Action::ViewAudit,
        Action::ManagePlatform,
        Action::CloseCase,
        Action::DeleteCase,
        Action::DecideProposal,
    ];

    #[test]
    fn action_strings_are_stable() {
        let got: Vec<_> = ACTIONS.iter().map(|a| a.as_str()).collect();
        assert_eq!(
            got,
            [
                "view_portal",
                "run_tool",
                "view_team",
                "manage_team_tools",
                "view_audit",
                "manage_platform",
                "close_case",
                "delete_case",
                "decide_proposal"
            ]
        );
    }

    fn principal(platform_admin: bool, role: Option<(Uuid, TeamRole)>) -> Principal {
        Principal {
            subject: "s".to_string(),
            name: "n".to_string(),
            email: None,
            access: Access {
                platform_admin,
                memberships: role
                    .into_iter()
                    .map(|(team_id, role)| Membership { team_id, role })
                    .collect(),
            },
        }
    }

    /// Independent statement of the rules, so the table is not a copy of `can`.
    fn expected(
        role: Option<TeamRole>,
        admin: bool,
        action: Action,
        scope: Scope,
        a: Uuid,
    ) -> bool {
        if admin {
            return true;
        }
        let Some(role) = role else { return false };
        match (action, scope) {
            (Action::ViewPortal, Scope::Platform) => true,
            (Action::ViewTeam, Scope::Team(t)) => t == a && role >= TeamRole::Viewer,
            (Action::RunTool, Scope::Team(t)) => t == a && role >= TeamRole::Operator,
            (Action::ManageTeamTools | Action::DecideProposal, Scope::Team(t)) => {
                t == a && role >= TeamRole::TeamAdmin
            }
            _ => false,
        }
    }

    #[test]
    fn policy_table() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let cases: [(bool, Option<TeamRole>); 5] = [
            (false, None),
            (false, Some(TeamRole::Viewer)),
            (false, Some(TeamRole::Operator)),
            (false, Some(TeamRole::TeamAdmin)),
            (true, None),
        ];
        for (admin, role) in cases {
            let p = principal(admin, role.map(|r| (a, r)));
            for action in ACTIONS {
                for scope in [Scope::Platform, Scope::Team(a), Scope::Team(b)] {
                    assert_eq!(
                        can(&p, action, scope),
                        expected(role, admin, action, scope, a),
                        "admin={admin} role={role:?} {action:?} {scope:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn close_case_rules() {
        let (a, b) = (Uuid::from_u128(1), Uuid::from_u128(2));
        let close = |p: &Principal, team, is_author| {
            can(p, Action::CloseCase, Scope::Case { team, is_author })
        };
        let role = |r| principal(false, Some((a, r)));
        assert!(close(&role(TeamRole::Operator), a, true));
        assert!(!close(&role(TeamRole::Viewer), a, true));
        assert!(!close(&role(TeamRole::Operator), a, false));
        assert!(close(&role(TeamRole::TeamAdmin), a, false));
        assert!(!close(&role(TeamRole::TeamAdmin), b, false));
        assert!(!close(&role(TeamRole::Operator), b, true));
        assert!(close(&principal(true, None), a, false));
    }

    #[test]
    fn access_is_empty() {
        assert!(principal(false, None).access.is_empty());
        assert!(!principal(true, None).access.is_empty());
        assert!(
            !principal(false, Some((Uuid::nil(), TeamRole::Viewer)))
                .access
                .is_empty()
        );
    }
}
