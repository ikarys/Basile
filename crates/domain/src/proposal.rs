//! Proposals: changes outside learned knowledge that wait for a human decision.

use serde::{Deserialize, Serialize};

string_enum!(#[doc = "What a proposal asks for."] ProposalKind { LabelSuggestion => "label_suggestion", RuleSuggestion => "rule_suggestion" });
string_enum!(#[doc = "Lifecycle of a proposal."] ProposalStatus { Pending => "pending", Approved => "approved", Rejected => "rejected" });

/// What a rule suggestion changes; the tool schema lists the same values.
pub const RULE_CHANGES: [&str; 6] = [
    "threshold",
    "duration",
    "grouping",
    "labels",
    "remove",
    "other",
];

/// Add `key=value` on `target` in `source`; a human applies it outside Basile, since
/// infrastructure credentials are read-only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelSuggestion {
    pub source: String,
    pub target: String,
    pub key: String,
    pub value: String,
    pub reason: String,
}

/// A proposed alerting-rule change; a human applies it in the alerting rules outside Basile.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSuggestion {
    pub alertname: String,
    pub change: String,
    pub suggestion: String,
    pub reason: String,
}

/// Why a proposal was refused; the message is returned to the model that made it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProposalRefusal {
    UnknownSource,
    ControlCharacter,
    TargetLength,
    KeyInvalid,
    ValueLength,
    ReasonLength,
    AlertnameLength,
    ChangeUnknown,
    SuggestionLength,
}

impl ProposalRefusal {
    /// One sentence the model can act on.
    pub const fn message(self) -> &'static str {
        match self {
            Self::UnknownSource => "The source is not a configured source.",
            Self::ControlCharacter => "A field contains a control character.",
            Self::TargetLength => "The target must be 1 to 200 characters.",
            Self::KeyInvalid => "The key must be 1 to 63 characters: letters, digits, _ . / -.",
            Self::ValueLength => "The value must be 1 to 200 characters.",
            Self::ReasonLength => "The reason must be 1 to 500 characters.",
            Self::AlertnameLength => "The alertname must be 1 to 200 characters.",
            Self::ChangeUnknown => {
                "The change must be one of: threshold, duration, grouping, labels, remove, other."
            }
            Self::SuggestionLength => "The suggestion must be 1 to 500 characters.",
        }
    }
}

const TARGET_MAX: usize = 200;
const KEY_MAX: usize = 63;
const VALUE_MAX: usize = 200;
const REASON_MAX: usize = 500;
const ALERTNAME_MAX: usize = 200;
const SUGGESTION_MAX: usize = 500;

impl LabelSuggestion {
    /// Validate against the configured source ids.
    pub fn check(&self, sources: &[String]) -> Result<(), ProposalRefusal> {
        let fields = [
            self.source.as_str(),
            self.target.as_str(),
            self.key.as_str(),
            self.value.as_str(),
            self.reason.as_str(),
        ];

        if fields
            .iter()
            .any(|field| field.chars().any(char::is_control))
        {
            return Err(ProposalRefusal::ControlCharacter);
        }

        if !sources.iter().any(|source| source == &self.source) {
            return Err(ProposalRefusal::UnknownSource);
        }

        let target = self.target.trim();
        if !(1..=TARGET_MAX).contains(&target.chars().count()) {
            return Err(ProposalRefusal::TargetLength);
        }

        let key = self.key.trim();
        if !(1..=KEY_MAX).contains(&key.chars().count())
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '-'))
        {
            return Err(ProposalRefusal::KeyInvalid);
        }

        let value = self.value.trim();
        if !(1..=VALUE_MAX).contains(&value.chars().count()) {
            return Err(ProposalRefusal::ValueLength);
        }

        let reason = self.reason.trim();
        if !(1..=REASON_MAX).contains(&reason.chars().count()) {
            return Err(ProposalRefusal::ReasonLength);
        }

        Ok(())
    }

    /// Same suggestion whatever the case, surrounding spaces or reason.
    pub fn fingerprint(&self) -> String {
        // Newline is a safe separator because check refuses control characters.
        format!(
            "{}\n{}\n{}\n{}",
            self.source.trim().to_lowercase(),
            self.target.trim().to_lowercase(),
            self.key.trim().to_lowercase(),
            self.value.trim().to_lowercase()
        )
    }
}

impl RuleSuggestion {
    /// Validate a rule suggestion against the fixed change vocabulary.
    pub fn check(&self) -> Result<(), ProposalRefusal> {
        let fields = [
            self.alertname.as_str(),
            self.change.as_str(),
            self.suggestion.as_str(),
            self.reason.as_str(),
        ];

        if fields
            .iter()
            .any(|field| field.chars().any(char::is_control))
        {
            return Err(ProposalRefusal::ControlCharacter);
        }

        let alertname = self.alertname.trim();
        if !(1..=ALERTNAME_MAX).contains(&alertname.chars().count()) {
            return Err(ProposalRefusal::AlertnameLength);
        }

        let change = self.change.trim();
        if !RULE_CHANGES.contains(&change) {
            return Err(ProposalRefusal::ChangeUnknown);
        }

        let suggestion = self.suggestion.trim();
        if !(1..=SUGGESTION_MAX).contains(&suggestion.chars().count()) {
            return Err(ProposalRefusal::SuggestionLength);
        }

        let reason = self.reason.trim();
        if !(1..=REASON_MAX).contains(&reason.chars().count()) {
            return Err(ProposalRefusal::ReasonLength);
        }

        Ok(())
    }

    /// One open suggestion per rule and kind of change; the wording and reason do not count.
    pub fn fingerprint(&self) -> String {
        // Newline is a safe separator because check refuses control characters.
        format!(
            "{}\n{}",
            self.alertname.trim().to_lowercase(),
            self.change.trim()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suggestion(
        source: &str,
        target: &str,
        key: &str,
        value: &str,
        reason: &str,
    ) -> LabelSuggestion {
        LabelSuggestion {
            source: source.into(),
            target: target.into(),
            key: key.into(),
            value: value.into(),
            reason: reason.into(),
        }
    }

    #[test]
    fn valid_label_suggestion_passes() {
        let s = suggestion(
            "prom",
            "deploy/immich",
            "app",
            "immich",
            "logs use this name",
        );
        assert!(s.check(&["prom".to_string()]).is_ok());
    }

    #[test]
    fn refusals_are_reported() {
        let sources = vec!["prom".to_string()];

        assert_eq!(
            suggestion("other", "deploy/immich", "app", "immich", "reason").check(&sources),
            Err(ProposalRefusal::UnknownSource)
        );
        assert_eq!(
            suggestion("prom", "deploy\u{1}immich", "app", "immich", "reason").check(&sources),
            Err(ProposalRefusal::ControlCharacter)
        );
        assert_eq!(
            suggestion("prom", "   ", "app", "immich", "reason").check(&sources),
            Err(ProposalRefusal::TargetLength)
        );
        assert_eq!(
            suggestion("prom", &"a".repeat(201), "app", "immich", "reason").check(&sources),
            Err(ProposalRefusal::TargetLength)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "   ", "immich", "reason").check(&sources),
            Err(ProposalRefusal::KeyInvalid)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "a b", "immich", "reason").check(&sources),
            Err(ProposalRefusal::KeyInvalid)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "app", "   ", "reason").check(&sources),
            Err(ProposalRefusal::ValueLength)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "app", &"a".repeat(201), "reason").check(&sources),
            Err(ProposalRefusal::ValueLength)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "app", "immich", "   ").check(&sources),
            Err(ProposalRefusal::ReasonLength)
        );
        assert_eq!(
            suggestion("prom", "deploy/immich", "app", "immich", &"a".repeat(501)).check(&sources),
            Err(ProposalRefusal::ReasonLength)
        );
    }

    #[test]
    fn fingerprint_ignores_case_spaces_and_reason() {
        let a = suggestion("Prom", " Deploy/Immich ", " APP ", " Immich ", "one");
        let b = suggestion("prom", "deploy/immich", "app", "immich", "two");
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn fingerprint_changes_when_value_changes() {
        let a = suggestion("prom", "deploy/immich", "app", "immich", "reason");
        let b = suggestion("prom", "deploy/immich", "app", "other", "reason");
        assert_ne!(a.fingerprint(), b.fingerprint());
    }

    fn rule_suggestion(
        alertname: &str,
        change: &str,
        suggestion: &str,
        reason: &str,
    ) -> RuleSuggestion {
        RuleSuggestion {
            alertname: alertname.into(),
            change: change.into(),
            suggestion: suggestion.into(),
            reason: reason.into(),
        }
    }

    #[test]
    fn valid_rule_suggestion_passes() {
        let r = rule_suggestion(
            "KubePodCrashLooping",
            "threshold",
            "raise to 5m",
            "too noisy",
        );
        assert!(r.check().is_ok());
    }

    #[test]
    fn rule_refusals_are_reported() {
        assert_eq!(
            rule_suggestion("Kube\u{1}Pod", "threshold", "raise", "reason").check(),
            Err(ProposalRefusal::ControlCharacter)
        );
        assert_eq!(
            rule_suggestion("   ", "threshold", "raise", "reason").check(),
            Err(ProposalRefusal::AlertnameLength)
        );
        assert_eq!(
            rule_suggestion(&"a".repeat(201), "threshold", "raise", "reason").check(),
            Err(ProposalRefusal::AlertnameLength)
        );
        assert_eq!(
            rule_suggestion("KubePod", "bogus", "raise", "reason").check(),
            Err(ProposalRefusal::ChangeUnknown)
        );
        assert_eq!(
            rule_suggestion("KubePod", "   ", "raise", "reason").check(),
            Err(ProposalRefusal::ChangeUnknown)
        );
        assert_eq!(
            rule_suggestion("KubePod", "threshold", "   ", "reason").check(),
            Err(ProposalRefusal::SuggestionLength)
        );
        assert_eq!(
            rule_suggestion("KubePod", "threshold", &"a".repeat(501), "reason").check(),
            Err(ProposalRefusal::SuggestionLength)
        );
        assert_eq!(
            rule_suggestion("KubePod", "threshold", "raise", "   ").check(),
            Err(ProposalRefusal::ReasonLength)
        );
        assert_eq!(
            rule_suggestion("KubePod", "threshold", "raise", &"a".repeat(501)).check(),
            Err(ProposalRefusal::ReasonLength)
        );
    }

    #[test]
    fn rule_fingerprint_ignores_case_spaces_suggestion_and_reason() {
        let a = rule_suggestion(" KubePod ", "threshold", "raise to 5m", "one");
        let b = rule_suggestion("kubepod", "threshold", "lower to 1m", "two");
        assert_eq!(a.fingerprint(), b.fingerprint());
    }

    #[test]
    fn rule_fingerprint_changes_with_change() {
        let a = rule_suggestion("KubePod", "threshold", "raise", "reason");
        let b = rule_suggestion("KubePod", "duration", "raise", "reason");
        assert_ne!(a.fingerprint(), b.fingerprint());
    }
}
