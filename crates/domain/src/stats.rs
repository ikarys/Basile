//! Platform aggregates the Superintendent reads; counts only, no case content.

use serde::Serialize;

/// Runs driven by one component over the review window, with their tool calls.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct ComponentStats {
    /// Component kind: `alert`, `ask` or `discovery`.
    pub component: String,
    pub runs: i64,
    pub succeeded: i64,
    pub failed: i64,
    pub budget_exhausted: i64,
    pub cancelled: i64,
    /// Mean billed tokens per finished run.
    pub avg_tokens: i64,
    /// Mean charged tool calls per finished run.
    pub avg_tool_calls: i64,
    pub tool_results: i64,
    pub tool_errors: i64,
    /// Tool results served from the source cache.
    pub cache_hits: i64,
}
