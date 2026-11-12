//! Platform-computed confidence of an investigation lead. The model never
//! declares it: it follows from the facts `investigation::assess` recorded.

use crate::investigation::{Assessment, LeadFact, LeadStatus, Level};

/// Lower bound for platform-computed lead confidence.
pub const CONF_MIN: i64 = 10;
/// Upper bound for platform-computed lead confidence.
pub const CONF_MAX: i64 = 90;
/// Confidence added for each net point of admitted evidence.
pub const CONF_PER_POINT: i64 = 8;
/// Confidence added for each extra distinct supporting source.
pub const CONF_PER_EXTRA_SOURCE: i64 = 10;

/// A reason the platform capped a lead's confidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapReason {
    /// Admitted strong evidence opposes the lead.
    AgainstStrong,
    /// Another live lead is nearly tied on net support.
    CloseCompetitor,
    /// A failed source is not part of the lead's supporting sources.
    SourceFailed,
    /// Supporting evidence came through an unverified map entry.
    UnverifiedMap,
}

impl CapReason {
    /// Short reason shown after `capped:`.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::AgainstStrong => "evidence against the lead",
            Self::CloseCompetitor => "both leads are shown",
            Self::SourceFailed => "source calls failed",
            Self::UnverifiedMap => "map entry unverified",
        }
    }

    /// Action shown after `would rise:`.
    pub const fn raise(self) -> &'static str {
        match self {
            Self::AgainstStrong => "explain or refute the evidence against",
            Self::CloseCompetitor => "find evidence that separates the two leads",
            Self::SourceFailed => "retry the failed source",
            Self::UnverifiedMap => "confirm the map link on the Map page",
        }
    }

    const fn cap(self) -> i64 {
        match self {
            Self::AgainstStrong => 40,
            Self::CloseCompetitor => 50,
            Self::SourceFailed => 70,
            Self::UnverifiedMap => 60,
        }
    }
}

/// Platform-computed confidence for one lead.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Confidence {
    /// The lead has no admitted evidence, so no estimate is possible.
    NotEstimable,
    /// An uncalibrated percentage estimate, with any binding caps.
    Percent {
        /// Rounded confidence, always a multiple of 10 in 10..=90.
        value: u8,
        /// Binding caps, sorted from lowest cap value to highest.
        caps: Vec<CapReason>,
    },
}

/// A competitor is another live lead with some evidence: a lead at
/// `Hypothesis` has nothing supporting it and is not shown as competing.
fn has_close_competitor(lead_id: i64, net: i64, a: &Assessment, leads: &[LeadFact]) -> bool {
    leads.iter().any(|lead| {
        lead.id != lead_id
            && !matches!(lead.status, LeadStatus::Refuted | LeadStatus::Dismissed)
            && a.scores.get(&lead.id).is_some_and(|other| {
                other.level != Level::Hypothesis && (other.net - net).abs() <= 1
            })
    })
}

fn triggered_caps(
    lead_id: i64,
    a: &Assessment,
    leads: &[LeadFact],
    failed_sources: &[String],
) -> Vec<CapReason> {
    let score = &a.scores[&lead_id];
    let mut caps = Vec::new();
    if score.strong_against {
        caps.push(CapReason::AgainstStrong);
    }
    if has_close_competitor(lead_id, score.net, a, leads) {
        caps.push(CapReason::CloseCompetitor);
    }
    if failed_sources.iter().any(|f| !score.sources.contains(f)) {
        caps.push(CapReason::SourceFailed);
    }
    if score.unverified_support {
        caps.push(CapReason::UnverifiedMap);
    }
    caps
}

/// Round half up to a multiple of ten.
fn round_to_ten(value: i64) -> i64 {
    (value + 5) / 10 * 10
}

/// Compute the platform confidence for `lead_id` from the facts `assess`
/// recorded. A lead without admitted evidence, or unknown to `a`, is not
/// estimable.
pub fn confidence(
    lead_id: i64,
    a: &Assessment,
    leads: &[LeadFact],
    failed_sources: &[String],
) -> Confidence {
    let Some(score) = a.scores.get(&lead_id).filter(|s| s.evidenced) else {
        return Confidence::NotEstimable;
    };
    let extra_sources = score.sources.len().max(1) as i64 - 1;
    let base = (CONF_MIN + score.net * CONF_PER_POINT + extra_sources * CONF_PER_EXTRA_SOURCE)
        .clamp(CONF_MIN, CONF_MAX);

    let mut caps = triggered_caps(lead_id, a, leads, failed_sources);
    caps.retain(|c| c.cap() < base);
    caps.sort_by_key(|c| c.cap());

    let value = caps.first().map_or(base, |c| c.cap());
    Confidence::Percent {
        value: round_to_ten(value) as u8,
        caps,
    }
}

/// Render confidence as a short, explicitly uncalibrated string.
pub fn render_confidence(c: &Confidence) -> String {
    match c {
        Confidence::NotEstimable => "confidence not estimable (no evidence)".to_string(),
        Confidence::Percent { value, caps } if caps.is_empty() => {
            format!("confidence ~{value}% (uncalibrated estimate)")
        }
        Confidence::Percent { value, caps } => {
            let reasons: Vec<_> = caps.iter().map(|c| c.reason()).collect();
            let raises: Vec<_> = caps.iter().map(|c| c.raise()).collect();
            format!(
                "confidence ~{value}% (uncalibrated estimate) · capped: {} · would rise: {}",
                reasons.join(", "),
                raises.join("; ")
            )
        }
    }
}

/// The live lead (neither refuted nor dismissed) with the highest net points; ties go to the
/// lowest id. `None` when the case has no live scored lead.
pub fn best_live_lead(a: &Assessment, leads: &[LeadFact]) -> Option<i64> {
    leads
        .iter()
        .filter(|l| !matches!(l.status, LeadStatus::Refuted | LeadStatus::Dismissed))
        .filter_map(|l| a.scores.get(&l.id).map(|s| (l.id, s.net)))
        .max_by(|a, b| a.1.cmp(&b.1).then_with(|| b.0.cmp(&a.0)))
        .map(|(id, _)| id)
}

#[cfg(test)]
mod tests {
    #[test]
    fn best_live_lead_picks_highest_net() {
        use crate::investigation::{EvidenceFact, LinkFact, Stance, Strength, assess};

        let leads = [
            LeadFact {
                id: 1,
                status: LeadStatus::Open,
            },
            LeadFact {
                id: 2,
                status: LeadStatus::Refuted,
            },
        ];
        let evidence = [
            EvidenceFact {
                id: 10,
                admitted: true,
                source: "s".into(),
                via_unverified: false,
            },
            EvidenceFact {
                id: 11,
                admitted: true,
                source: "s".into(),
                via_unverified: false,
            },
            EvidenceFact {
                id: 12,
                admitted: true,
                source: "s".into(),
                via_unverified: false,
            },
        ];
        let links = [
            LinkFact {
                lead_id: 1,
                evidence_id: 10,
                stance: Stance::For,
                strength: Strength::Strong,
            },
            LinkFact {
                lead_id: 1,
                evidence_id: 11,
                stance: Stance::For,
                strength: Strength::Strong,
            },
            LinkFact {
                lead_id: 2,
                evidence_id: 12,
                stance: Stance::For,
                strength: Strength::Strong,
            },
        ];
        let a = assess(&leads, &links, &evidence);
        assert_eq!(best_live_lead(&a, &leads), Some(1));
    }
    use super::*;
    use crate::investigation::{EvidenceFact, LinkFact, Stance, Strength, assess};
    use std::collections::BTreeSet;

    fn ev(id: i64, source: &str, via_unverified: bool) -> EvidenceFact {
        EvidenceFact {
            id,
            admitted: true,
            source: source.into(),
            via_unverified,
        }
    }
    fn link(lead_id: i64, evidence_id: i64, stance: Stance, strength: Strength) -> LinkFact {
        LinkFact {
            lead_id,
            evidence_id,
            stance,
            strength,
        }
    }
    fn lead(id: i64, status: LeadStatus) -> LeadFact {
        LeadFact { id, status }
    }
    fn open(id: i64) -> LeadFact {
        lead(id, LeadStatus::Open)
    }

    /// Lead `id` with `strong` strong "for" links, each on its own evidence of
    /// the given sources (cycled), starting at evidence id `id * 100`.
    fn strong_for(
        id: i64,
        strong: i64,
        sources: &[&str],
        unverified: bool,
    ) -> (Vec<LinkFact>, Vec<EvidenceFact>) {
        let (mut links, mut evidence) = (vec![], vec![]);
        for k in 0..strong {
            let eid = id * 100 + k;
            let src = sources[k as usize % sources.len()];
            links.push(link(id, eid, Stance::For, Strength::Strong));
            evidence.push(ev(eid, src, unverified && k == 0));
        }
        (links, evidence)
    }

    fn conf(
        leads: &[LeadFact],
        lead_id: i64,
        links: &[LinkFact],
        evidence: &[EvidenceFact],
        failed: &[&str],
    ) -> Confidence {
        let a = assess(leads, links, evidence);
        let failed: Vec<String> = failed.iter().map(|s| s.to_string()).collect();
        confidence(lead_id, &a, leads, &failed)
    }

    fn percent(value: u8, caps: &[CapReason]) -> Confidence {
        Confidence::Percent {
            value,
            caps: caps.to_vec(),
        }
    }

    #[test]
    fn no_evidence_is_not_estimable() {
        assert_eq!(conf(&[open(1)], 1, &[], &[], &[]), Confidence::NotEstimable);
    }

    #[test]
    fn tied_leads_without_evidence_are_not_estimable() {
        let leads = [open(1), open(2)];
        assert_eq!(conf(&leads, 1, &[], &[], &[]), Confidence::NotEstimable);
        assert_eq!(conf(&leads, 2, &[], &[], &[]), Confidence::NotEstimable);
    }

    #[test]
    fn lead_unknown_to_the_assessment_is_not_estimable() {
        assert_eq!(conf(&[open(1)], 9, &[], &[], &[]), Confidence::NotEstimable);
    }

    #[test]
    fn strong_net_two_sources_reaches_ninety_at_most() {
        let (links, evidence) = strong_for(1, 4, &["loki", "prom"], false);
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &[]),
            percent(90, &[])
        );
    }

    #[test]
    fn only_evidence_against_is_estimable() {
        let links = [link(1, 1, Stance::Against, Strength::Weak)];
        let evidence = [ev(1, "loki", false)];
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &[]),
            percent(10, &[])
        );
    }

    #[test]
    fn strong_against_caps_at_40() {
        let (mut links, mut evidence) = strong_for(1, 3, &["loki"], false);
        links.push(link(1, 2000, Stance::Against, Strength::Strong));
        evidence.push(ev(2000, "loki", false));
        // net 6, one source: base 58.
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &[]),
            percent(40, &[CapReason::AgainstStrong])
        );
    }

    #[test]
    fn close_competitor_caps_at_50() {
        let (mut links, mut evidence) = strong_for(1, 2, &["loki"], false);
        let (l2, e2) = strong_for(2, 2, &["loki"], false);
        links.extend(l2);
        evidence.extend(e2);
        assert_eq!(
            conf(&[open(1), open(2)], 1, &links, &evidence, &[]),
            percent(50, &[CapReason::CloseCompetitor])
        );
    }

    #[test]
    fn refuted_or_dismissed_competitor_is_ignored() {
        for status in [LeadStatus::Refuted, LeadStatus::Dismissed] {
            let (mut links, mut evidence) = strong_for(1, 2, &["loki"], false);
            let (l2, e2) = strong_for(2, 2, &["loki"], false);
            links.extend(l2);
            evidence.extend(e2);
            assert_eq!(
                conf(&[open(1), lead(2, status)], 1, &links, &evidence, &[]),
                percent(60, &[]),
                "{status:?}"
            );
        }
    }

    #[test]
    fn hypothesis_lead_is_not_a_competitor() {
        // A lead without supporting evidence sits at Hypothesis and is not shown
        // as competing, whatever its net.
        let (links, evidence) = strong_for(1, 1, &["loki"], false);
        let mut a = assess(&[open(1)], &links, &evidence);
        let mut other = a.scores[&1].clone();
        other.level = Level::Hypothesis;
        a.scores.insert(2, other);
        assert!(!has_close_competitor(1, 3, &a, &[open(1), open(2)]));
        a.scores.get_mut(&2).unwrap().level = Level::Low;
        assert!(has_close_competitor(1, 3, &a, &[open(1), open(2)]));
    }

    #[test]
    fn failed_source_caps_at_70() {
        let (links, evidence) = strong_for(1, 3, &["loki"], false);
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &["prom"]),
            percent(70, &[CapReason::SourceFailed])
        );
    }

    #[test]
    fn failed_source_that_also_supports_does_not_cap() {
        let (links, evidence) = strong_for(1, 3, &["loki"], false);
        // net 9, one source: base 82, rounded down to 80, no cap applies.
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &["loki"]),
            percent(80, &[])
        );
    }

    #[test]
    fn unverified_evidence_caps_at_60() {
        let (links, evidence) = strong_for(1, 3, &["loki"], true);
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &[]),
            percent(60, &[CapReason::UnverifiedMap])
        );
    }

    #[test]
    fn lowest_cap_wins() {
        let (mut links, mut evidence) = strong_for(1, 4, &["loki"], true);
        links.push(link(1, 2000, Stance::Against, Strength::Strong));
        evidence.push(ev(2000, "loki", false));
        // net 9: base 82; both caps bind, the lowest sets the value.
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &[]),
            percent(40, &[CapReason::AgainstStrong, CapReason::UnverifiedMap])
        );
    }

    #[test]
    fn cap_at_or_above_the_base_is_not_listed() {
        // net 5 gives base 50: a competitor cap of 50 does not bind.
        let (mut links, mut evidence) = strong_for(1, 1, &["loki"], false);
        links.push(link(1, 150, Stance::For, Strength::Moderate));
        evidence.push(ev(150, "loki", false));
        let (l2, e2) = strong_for(2, 1, &["loki"], false);
        links.extend(l2);
        evidence.extend(e2);
        links.push(link(2, 250, Stance::For, Strength::Moderate));
        evidence.push(ev(250, "loki", false));
        assert_eq!(
            conf(&[open(1), open(2)], 1, &links, &evidence, &[]),
            percent(50, &[])
        );
        // net 1 gives base 18: a failed source cap of 70 is far above it.
        let links = [link(1, 1, Stance::For, Strength::Weak)];
        let evidence = [ev(1, "loki", false)];
        assert_eq!(
            conf(&[open(1)], 1, &links, &evidence, &["prom"]),
            percent(20, &[])
        );
    }

    #[test]
    fn value_follows_net_and_sources() {
        let table: [(i64, usize, u8); 11] = [
            (0, 1, 10),
            (1, 1, 20),  // 18
            (2, 1, 30),  // 26
            (3, 1, 30),  // 34
            (4, 1, 40),  // 42
            (5, 2, 60),  // 60
            (6, 1, 60),  // 58
            (7, 1, 70),  // 66
            (8, 1, 70),  // 74
            (9, 2, 90),  // 92, clamped to 90
            (-3, 1, 10), // negative, clamped to 10
        ];
        for (net, sources, want) in table {
            let (links, evidence) = strong_for(1, 1, &["loki"], false);
            let mut a = assess(&[open(1)], &links, &evidence);
            let score = a.scores.get_mut(&1).unwrap();
            score.net = net;
            score.sources = (0..sources)
                .map(|i| format!("s{i}"))
                .collect::<BTreeSet<_>>();
            assert_eq!(
                confidence(1, &a, &[open(1)], &[]),
                percent(want, &[]),
                "net {net}, {sources} sources"
            );
        }
    }

    #[test]
    fn rounding_is_half_up() {
        for (value, want) in [(15, 20), (85, 90), (34, 30), (35, 40), (10, 10), (90, 90)] {
            assert_eq!(round_to_ten(value), want, "{value}");
        }
    }

    #[test]
    fn render_says_uncalibrated() {
        assert_eq!(
            render_confidence(&Confidence::NotEstimable),
            "confidence not estimable (no evidence)"
        );
        assert_eq!(
            render_confidence(&percent(50, &[])),
            "confidence ~50% (uncalibrated estimate)"
        );
        assert_eq!(
            render_confidence(&percent(60, &[CapReason::UnverifiedMap])),
            "confidence ~60% (uncalibrated estimate) · capped: map entry unverified · would rise: confirm the map link on the Map page"
        );
        assert_eq!(
            render_confidence(&percent(
                40,
                &[CapReason::AgainstStrong, CapReason::UnverifiedMap]
            )),
            "confidence ~40% (uncalibrated estimate) · capped: evidence against the lead, map entry unverified · would rise: explain or refute the evidence against; confirm the map link on the Map page"
        );
    }
}
