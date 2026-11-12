//! Tool categories and the layered on/off rules deciding what an agent may call.

use std::collections::BTreeMap;

/// Risk class of an MCP tool.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ToolCategory {
    Read,
    Write,
    Destructive,
}

impl ToolCategory {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Destructive => "destructive",
        }
    }

    /// Parse a category from its stable string form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "read" => Some(Self::Read),
            "write" => Some(Self::Write),
            "destructive" => Some(Self::Destructive),
            _ => None,
        }
    }
}

/// Classify a tool from its MCP annotation hints. Missing hints are treated as
/// Write: the spec defaults say a tool is not read-only unless it claims so.
pub fn category(read_only: Option<bool>, destructive: Option<bool>) -> ToolCategory {
    // The MCP spec gives `destructiveHint` meaning only when `readOnlyHint` is false, and
    // mcp-go servers (Logchef) send `destructiveHint: true` on every read tool by default.
    if read_only == Some(true) {
        ToolCategory::Read
    } else if destructive == Some(true) {
        ToolCategory::Destructive
    } else {
        ToolCategory::Write
    }
}

/// One on/off switch per category.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Switches {
    pub read: bool,
    pub write: bool,
    pub destructive: bool,
}

impl Switches {
    /// Whether the switch for `cat` is on.
    pub fn allows(self, cat: ToolCategory) -> bool {
        match cat {
            ToolCategory::Read => self.read,
            ToolCategory::Write => self.write,
            ToolCategory::Destructive => self.destructive,
        }
    }
}

/// Category switches plus per-tool overrides; an override wins over its switch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layer {
    pub switches: Switches,
    pub overrides: BTreeMap<String, bool>,
}

impl Layer {
    /// Whether this layer allows the named tool of category `cat`.
    pub fn allows(&self, name: &str, cat: ToolCategory) -> bool {
        self.overrides
            .get(name)
            .copied()
            .unwrap_or_else(|| self.switches.allows(cat))
    }
}

/// A discovered tool and whether an admin has reviewed it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolInfo {
    pub name: String,
    pub category: ToolCategory,
    pub reviewed: bool,
}

/// Decide whether a tool is usable by a team's agent.
///
/// Every layer can only narrow: the ceiling (platform admin) decides first, then
/// the team layer, then the playbook's declared categories, then read-only mode.
/// A `None` team means the source is not shared with the team.
pub fn effective(
    tool: &ToolInfo,
    ceiling: &Layer,
    team: Option<&Layer>,
    playbook: Option<&[ToolCategory]>,
    read_only_mode: bool,
) -> bool {
    let Some(team) = team else { return false };
    // A new non-read tool stays off until an admin reviews it or overrides it
    // explicitly, so a server update cannot silently grant write access.
    let vetted = tool.reviewed
        || tool.category == ToolCategory::Read
        || ceiling.overrides.contains_key(&tool.name);
    vetted
        && ceiling.allows(&tool.name, tool.category)
        && team.allows(&tool.name, tool.category)
        && playbook.is_none_or(|cats| cats.contains(&tool.category))
        && (!read_only_mode || tool.category == ToolCategory::Read)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(read: bool, write: bool, destructive: bool, ov: &[(&str, bool)]) -> Layer {
        Layer {
            switches: Switches {
                read,
                write,
                destructive,
            },
            overrides: ov.iter().map(|(n, v)| (n.to_string(), *v)).collect(),
        }
    }

    fn tool(name: &str, category: ToolCategory, reviewed: bool) -> ToolInfo {
        ToolInfo {
            name: name.to_string(),
            category,
            reviewed,
        }
    }

    #[test]
    fn category_from_hints() {
        assert_eq!(category(Some(true), None), ToolCategory::Read);
        assert_eq!(category(Some(true), Some(true)), ToolCategory::Read);
        assert_eq!(category(None, Some(true)), ToolCategory::Destructive);
        assert_eq!(category(Some(false), Some(true)), ToolCategory::Destructive);
        assert_eq!(category(None, None), ToolCategory::Write);
        assert_eq!(category(Some(false), Some(false)), ToolCategory::Write);
    }

    #[test]
    fn category_strings_roundtrip() {
        for c in [
            ToolCategory::Read,
            ToolCategory::Write,
            ToolCategory::Destructive,
        ] {
            assert_eq!(ToolCategory::parse(c.as_str()), Some(c));
        }
        assert_eq!(ToolCategory::parse("x"), None);
    }

    #[test]
    fn effective_cases() {
        use ToolCategory::{Destructive, Read, Write};
        let all_on = layer(true, true, true, &[]);
        let r = tool("r", Read, true);
        let w = tool("w", Write, true);
        let d = tool("d", Destructive, true);

        // ceiling read-off wins over team read-on
        assert!(!effective(
            &r,
            &layer(false, true, true, &[]),
            Some(&all_on),
            None,
            false
        ));
        // team override turns off what the ceiling allows
        assert!(!effective(
            &w,
            &all_on,
            Some(&layer(true, true, true, &[("w", false)])),
            None,
            false
        ));
        // team override cannot turn on what the ceiling denies
        let ceiling_no_w = layer(true, false, true, &[]);
        assert!(!effective(
            &w,
            &ceiling_no_w,
            Some(&layer(true, false, true, &[("w", true)])),
            None,
            false
        ));
        // team switch alone is not enough either
        assert!(!effective(&w, &ceiling_no_w, Some(&all_on), None, false));
        // playbook needing only Read excludes Write
        assert!(!effective(&w, &all_on, Some(&all_on), Some(&[Read]), false));
        assert!(effective(&r, &all_on, Some(&all_on), Some(&[Read]), false));
        // read-only mode excludes Write and Destructive
        assert!(!effective(&w, &all_on, Some(&all_on), None, true));
        assert!(!effective(&d, &all_on, Some(&all_on), None, true));
        assert!(effective(&r, &all_on, Some(&all_on), None, true));
        // unreviewed Write without ceiling override is false
        let uw = tool("uw", Write, false);
        assert!(!effective(&uw, &all_on, Some(&all_on), None, false));
        // unreviewed Write with ceiling override true is true
        let ceiling_ov = layer(true, true, true, &[("uw", true)]);
        assert!(effective(&uw, &ceiling_ov, Some(&all_on), None, false));
        // unreviewed Read follows the read switch
        let ur = tool("ur", Read, false);
        assert!(effective(&ur, &all_on, Some(&all_on), None, false));
        assert!(!effective(
            &ur,
            &layer(false, true, true, &[]),
            Some(&all_on),
            None,
            false
        ));
        // source not shared with the team
        assert!(!effective(&r, &all_on, None, None, false));
    }
}
