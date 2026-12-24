//! Tunable platform settings: a closed list with defaults and bounds.

use crate::run::Budget;

/// One tunable setting. Bounds are inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettingDef {
    pub key: &'static str,
    pub default: i64,
    pub min: i64,
    pub max: i64,
}

const fn d(key: &'static str, default: i64, min: i64, max: i64) -> SettingDef {
    SettingDef {
        key,
        default,
        min,
        max,
    }
}

/// Every setting an admin may change.
pub const DEFS: [SettingDef; 13] = [
    d("digest_max_chars", 1500, 500, 4000),
    d("search_page_lines", 300, 10, 5000),
    d("search_max_chars", 30_000, 1000, 200_000),
    d("context_tokens", 128_000, 16_000, 2_000_000),
    d("run_max_tool_calls", 200, 1, 1000),
    d("run_max_seconds", 3600, 60, 14_400),
    d("discovery_max_tool_calls", 60, 1, 200),
    d("source_cache_closed_seconds", 10_800, 600, 86_400),
    d("source_cache_open_seconds", 120, 60, 300),
    d("source_cache_listing_seconds", 300, 300, 21_600),
    d("archive_after_days", 30, 1, 3650),
    d("discovery_interval_hours", 0, 0, 720),
    d("superintendent_interval_hours", 0, 0, 720),
];

/// The definition of `key`, if it is a known setting.
pub fn def(key: &str) -> Option<&'static SettingDef> {
    DEFS.iter().find(|d| d.key == key)
}

/// The definition of `key` when `value` is within its bounds; `None` for an unknown key or an
/// out-of-range value.
pub fn check(key: &str, value: i64) -> Option<&'static SettingDef> {
    def(key).filter(|d| (d.min..=d.max).contains(&value))
}

/// Effective settings, defaults overlaid with stored values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub digest_max_chars: usize,
    pub search_page_lines: usize,
    pub search_max_chars: usize,
    /// The model's context window; see `prompt::folded` in the engine.
    pub context_tokens: usize,
    pub run_max_tool_calls: u32,
    pub run_max_seconds: u64,
    pub discovery_max_tool_calls: u32,
    pub source_cache_closed_seconds: u64,
    pub source_cache_open_seconds: u64,
    pub source_cache_listing_seconds: u64,
    /// A closed case is archived this many days after it closed.
    pub archive_after_days: u32,
    /// Hours between scheduled discoveries over every source; 0 turns scheduling off.
    pub discovery_interval_hours: u32,
    /// Hours between two platform reviews by the Superintendent model; 0 turns them off.
    pub superintendent_interval_hours: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self::from_rows(&[])
    }
}

impl Settings {
    /// Overlay stored rows on the defaults. Unknown keys are ignored, and a value that no longer
    /// passes [`check`] (bounds changed in a later release) falls back to the default so a stale
    /// row never fails a run.
    pub fn from_rows(rows: &[(String, i64)]) -> Self {
        let get = |key: &str| {
            let default = def(key).map_or(0, |d| d.default);
            rows.iter()
                .find(|(k, v)| k == key && check(k, *v).is_some())
                .map_or(default, |(_, v)| *v)
        };
        // Every value is within a bound far below the target type's range, so `as` cannot wrap.
        Self {
            digest_max_chars: get("digest_max_chars") as usize,
            search_page_lines: get("search_page_lines") as usize,
            search_max_chars: get("search_max_chars") as usize,
            context_tokens: get("context_tokens") as usize,
            run_max_tool_calls: get("run_max_tool_calls") as u32,
            run_max_seconds: get("run_max_seconds") as u64,
            discovery_max_tool_calls: get("discovery_max_tool_calls") as u32,
            source_cache_closed_seconds: get("source_cache_closed_seconds") as u64,
            source_cache_open_seconds: get("source_cache_open_seconds") as u64,
            source_cache_listing_seconds: get("source_cache_listing_seconds") as u64,
            archive_after_days: get("archive_after_days") as u32,
            discovery_interval_hours: get("discovery_interval_hours") as u32,
            superintendent_interval_hours: get("superintendent_interval_hours") as u32,
        }
    }

    /// Limits for an ask run.
    pub const fn budget(&self) -> Budget {
        Budget {
            max_tool_calls: self.run_max_tool_calls,
            max_seconds: self.run_max_seconds,
        }
    }

    /// Limits for a discovery run: the ask budget with its own tool-call cap.
    pub const fn discovery_budget(&self) -> Budget {
        Budget {
            max_tool_calls: self.discovery_max_tool_calls,
            ..self.budget()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_todays_budget() {
        let s = Settings::default();
        assert_eq!(s.budget(), Budget::DEFAULT);
        assert_eq!(s.discovery_budget().max_tool_calls, 60);
        assert_eq!(
            s.discovery_interval_hours, 0,
            "scheduled discovery is off by default"
        );
    }

    #[test]
    fn check_refuses_unknown_and_out_of_range() {
        assert!(check("nope", 1).is_none());
        assert!(check("digest_max_chars", 499).is_none());
        assert!(check("digest_max_chars", 4001).is_none());
        assert!(check("digest_max_chars", 500).is_some());
        assert!(check("digest_max_chars", 4000).is_some());
    }

    #[test]
    fn from_rows_falls_back_on_bad_values() {
        let rows = vec![
            ("run_max_tool_calls".to_owned(), 1001),
            ("nope".to_owned(), 5),
            ("run_max_seconds".to_owned(), 90),
        ];
        let s = Settings::from_rows(&rows);
        assert_eq!(s.run_max_tool_calls, 200);
        assert_eq!(s.run_max_seconds, 90);
    }
}
