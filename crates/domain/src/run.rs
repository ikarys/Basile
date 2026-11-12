//! Agent run lifecycle and budget.

use serde::{Deserialize, Serialize};

/// Lifecycle state of an agent run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Queued,
    Running,
    Succeeded,
    Failed,
    Cancelled,
    BudgetExhausted,
}

impl RunStatus {
    /// Stable string form used in storage and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Succeeded => "succeeded",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::BudgetExhausted => "budget_exhausted",
        }
    }

    /// Parse a status from its stable string form.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "queued" => Some(Self::Queued),
            "running" => Some(Self::Running),
            "succeeded" => Some(Self::Succeeded),
            "failed" => Some(Self::Failed),
            "cancelled" => Some(Self::Cancelled),
            "budget_exhausted" => Some(Self::BudgetExhausted),
            _ => None,
        }
    }

    /// True once the run can no longer change state.
    pub const fn is_terminal(self) -> bool {
        !matches!(self, Self::Queued | Self::Running)
    }
}

/// Per-run limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Budget {
    pub max_steps: u32,
    pub max_tool_calls: u32,
    /// Prompt plus completion tokens.
    pub max_tokens: u64,
    /// Wall time.
    pub max_seconds: u64,
}

impl Budget {
    /// 30 steps, 40 tool calls, 200 000 tokens, 600 s.
    pub const DEFAULT: Self = Self {
        max_steps: 30,
        max_tool_calls: 40,
        max_tokens: 200_000,
        max_seconds: 600,
    };

    /// True when any limit is reached.
    pub const fn exhausted(&self, used: &Used) -> bool {
        used.steps >= self.max_steps
            || used.tool_calls >= self.max_tool_calls
            || used.tokens >= self.max_tokens
            || used.seconds >= self.max_seconds
    }
}

/// Resources a run has consumed so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Used {
    pub steps: u32,
    pub tool_calls: u32,
    pub tokens: u64,
    pub seconds: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_exhausted_on_any_limit() {
        let b = Budget::DEFAULT;
        assert!(!b.exhausted(&Used::default()));
        assert!(b.exhausted(&Used {
            steps: b.max_steps,
            ..Used::default()
        }));
        assert!(b.exhausted(&Used {
            tool_calls: b.max_tool_calls,
            ..Used::default()
        }));
        assert!(b.exhausted(&Used {
            tokens: b.max_tokens,
            ..Used::default()
        }));
        assert!(b.exhausted(&Used {
            seconds: b.max_seconds,
            ..Used::default()
        }));
    }

    #[test]
    fn run_status_round_trips() {
        use RunStatus::*;
        for s in [
            Queued,
            Running,
            Succeeded,
            Failed,
            Cancelled,
            BudgetExhausted,
        ] {
            assert_eq!(RunStatus::parse(s.as_str()), Some(s));
        }
        assert_eq!(RunStatus::parse("nope"), None);
        assert!(!Queued.is_terminal() && !Running.is_terminal());
        assert!(Succeeded.is_terminal() && BudgetExhausted.is_terminal());
    }
}
