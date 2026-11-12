//! Investigation rules: lead confidence, case status transitions and the lead
//! section shown to the model. Pure: the caller loads and stores the data.

use std::collections::{BTreeMap, BTreeSet};

/// Most leads a case may hold, agent and human together.
pub const MAX_LEADS: usize = 20;
/// Most evidence links a lead may hold.
pub const MAX_LINKS: usize = 50;

const MAX_TITLE: usize = 200;
const MAX_REASON: usize = 500;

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

string_enum!(LeadStatus { Open => "open", Supported => "supported", Refuted => "refuted", Dismissed => "dismissed" });
string_enum!(Origin { Agent => "agent", Human => "human" });
string_enum!(Stance { For => "for", Against => "against" });
string_enum!(Strength { Weak => "weak", Moderate => "moderate", Strong => "strong" });
string_enum!(CaseStatus { Open => "open", Solved => "solved", Unsolved => "unsolved", Cold => "cold" });

/// Confidence in a lead, computed by `assess`, never stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Hypothesis,
    Low,
    Medium,
    High,
}

impl Level {
    /// Stable string form used in JSON and in the model's view.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hypothesis => "hypothesis",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
        }
    }
}

impl CaseStatus {
    pub const fn is_closed(self) -> bool {
        !matches!(self, Self::Open)
    }
}

fn check_text(raw: &str, max: usize, what: &'static str) -> Result<String, &'static str> {
    let text = raw.trim();
    if text.is_empty() || text.chars().count() > max {
        return Err(what);
    }
    // U+2028 and U+2029 are not control characters but end a line like a newline.
    if text
        .chars()
        .any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'))
    {
        return Err("Refused: control characters such as line breaks are not allowed.");
    }
    Ok(text.to_string())
}

/// Trim and validate a lead title; the error is the refusal sent to the model.
pub fn check_title(raw: &str) -> Result<String, &'static str> {
    check_text(
        raw,
        MAX_TITLE,
        "Refused: the title must be 1 to 200 characters.",
    )
}

/// Trim and validate a reason; the error is the refusal sent to the model.
pub fn check_reason(raw: &str) -> Result<String, &'static str> {
    check_text(
        raw,
        MAX_REASON,
        "Refused: the reason must be 1 to 500 characters.",
    )
}

#[derive(Clone, Copy, Debug)]
pub struct LinkFact {
    pub lead_id: i64,
    pub evidence_id: i64,
    pub stance: Stance,
    pub strength: Strength,
}

#[derive(Clone, Debug)]
pub struct EvidenceFact {
    pub id: i64,
    pub admitted: bool,
    /// Connector that produced the evidence; two queries on one connector are one source.
    pub source: String,
    /// The evidence was reached through a map entry nobody confirmed.
    pub via_unverified: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct LeadFact {
    pub id: i64,
    pub status: LeadStatus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Score {
    pub level: Level,
    pub net: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Assessment {
    pub scores: BTreeMap<i64, Score>,
    /// The two best live leads when they are equally supported, as (best, second).
    pub ambiguous: Option<(i64, i64)>,
}

const fn points(s: Strength) -> i64 {
    match s {
        Strength::Weak => 1,
        Strength::Moderate => 2,
        Strength::Strong => 3,
    }
}

/// Compute every lead's level and whether the two best live leads are tied.
/// Only links to admitted evidence count.
pub fn assess(leads: &[LeadFact], links: &[LinkFact], evidence: &[EvidenceFact]) -> Assessment {
    let admitted: BTreeMap<i64, &str> = evidence
        .iter()
        .filter(|e| e.admitted)
        .map(|e| (e.id, e.source.as_str()))
        .collect();
    let mut scores = BTreeMap::new();
    for lead in leads {
        let mut net = 0;
        let mut sources = BTreeSet::new();
        let mut strong_against = false;
        for l in links.iter().filter(|l| l.lead_id == lead.id) {
            let Some(source) = admitted.get(&l.evidence_id) else {
                continue;
            };
            match l.stance {
                Stance::For => {
                    net += points(l.strength);
                    sources.insert(*source);
                }
                Stance::Against => {
                    net -= points(l.strength);
                    strong_against |= l.strength == Strength::Strong;
                }
            }
        }
        let level = if sources.is_empty() {
            Level::Hypothesis
        } else if net >= 5 && sources.len() >= 2 && !strong_against {
            Level::High
        } else if net >= 3 {
            Level::Medium
        } else {
            Level::Low
        };
        scores.insert(lead.id, Score { level, net });
    }
    let mut live: Vec<(i64, Score)> = leads
        .iter()
        .filter(|l| !matches!(l.status, LeadStatus::Refuted | LeadStatus::Dismissed))
        .map(|l| (l.id, scores[&l.id]))
        .collect();
    live.sort_by(|a, b| (b.1.level, b.1.net, a.0).cmp(&(a.1.level, a.1.net, b.0)));
    let ambiguous = match live.as_slice() {
        [(a, sa), (b, sb), ..] if sa.level == sb.level && (sa.net - sb.net).abs() <= 1 => {
            Some((*a, *b))
        }
        _ => None,
    };
    Assessment { scores, ambiguous }
}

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
            CapReason::AgainstStrong => "evidence against the lead",
            CapReason::CloseCompetitor => "both leads are shown",
            CapReason::SourceFailed => "source calls failed",
            CapReason::UnverifiedMap => "map entry unverified",
        }
    }

    /// Action shown after `would rise:`.
    pub const fn raise(self) -> &'static str {
        match self {
            CapReason::AgainstStrong => "explain or refute the evidence against",
            CapReason::CloseCompetitor => "find evidence that separates the two leads",
            CapReason::SourceFailed => "retry the failed source",
            CapReason::UnverifiedMap => "confirm the map link on the Map page",
        }
    }

    const fn cap(self) -> i64 {
        match self {
            CapReason::AgainstStrong => 40,
            CapReason::CloseCompetitor => 50,
            CapReason::SourceFailed => 70,
            CapReason::UnverifiedMap => 60,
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

struct LeadEvidence {
    has_admitted: bool,
    supporting_sources: BTreeSet<String>,
    strong_against: bool,
    unverified_support: bool,
}

fn admitted_lead_evidence(
    lead_id: i64,
    links: &[LinkFact],
    evidence: &[EvidenceFact],
) -> LeadEvidence {
    let mut out = LeadEvidence {
        has_admitted: false,
        supporting_sources: BTreeSet::new(),
        strong_against: false,
        unverified_support: false,
    };

    for link in links.iter().filter(|link| link.lead_id == lead_id) {
        let Some(item) = evidence.iter().find(|e| e.id == link.evidence_id) else {
            continue;
        };
        if !item.admitted {
            continue;
        }

        out.has_admitted = true;
        match link.stance {
            Stance::For => {
                out.supporting_sources.insert(item.source.clone());
                out.unverified_support |= item.via_unverified;
            }
            Stance::Against => {
                out.strong_against |= link.strength == Strength::Strong;
            }
        }
    }

    out
}

fn triggered_caps(
    lead_id: i64,
    net: i64,
    evidence: &LeadEvidence,
    a: &Assessment,
    leads: &[LeadFact],
    failed_sources: &[String],
) -> Vec<CapReason> {
    let mut caps = Vec::new();

    if evidence.strong_against {
        caps.push(CapReason::AgainstStrong);
    }
    if has_close_competitor(lead_id, net, a, leads) {
        caps.push(CapReason::CloseCompetitor);
    }
    if failed_sources.iter().any(|failed| {
        !evidence
            .supporting_sources
            .iter()
            .any(|source| source.as_str() == failed.as_str())
    }) {
        caps.push(CapReason::SourceFailed);
    }
    if evidence.unverified_support {
        caps.push(CapReason::UnverifiedMap);
    }

    caps
}

fn has_close_competitor(lead_id: i64, net: i64, a: &Assessment, leads: &[LeadFact]) -> bool {
    leads.iter().any(|lead| {
        lead.id != lead_id
            && !matches!(lead.status, LeadStatus::Refuted | LeadStatus::Dismissed)
            && a.scores
                .get(&lead.id)
                .is_some_and(|other| (other.net - net).abs() <= 1)
    })
}

fn round_to_ten(value: i64) -> i64 {
    (value + 5) / 10 * 10
}

/// Compute the platform confidence for `lead_id`.
pub fn confidence(
    lead_id: i64,
    a: &Assessment,
    leads: &[LeadFact],
    links: &[LinkFact],
    evidence: &[EvidenceFact],
    failed_sources: &[String],
) -> Confidence {
    let Some(score) = a.scores.get(&lead_id) else {
        return Confidence::NotEstimable;
    };

    let lead_evidence = admitted_lead_evidence(lead_id, links, evidence);
    if !lead_evidence.has_admitted {
        return Confidence::NotEstimable;
    }

    let net = score.net;
    let sources = lead_evidence.supporting_sources.len() as i64;
    let sources = sources.max(1);
    let base = (CONF_MIN + net * CONF_PER_POINT + (sources - 1) * CONF_PER_EXTRA_SOURCE)
        .clamp(CONF_MIN, CONF_MAX);

    let mut caps = triggered_caps(lead_id, net, &lead_evidence, a, leads, failed_sources);
    caps.retain(|cap| cap.cap() < base);
    caps.sort_by_key(|cap| cap.cap());

    let value = caps.iter().map(|cap| cap.cap()).min().unwrap_or(base);
    let value = round_to_ten(value).clamp(CONF_MIN, CONF_MAX) as u8;

    Confidence::Percent { value, caps }
}

/// Render confidence as a short, explicitly uncalibrated string.
pub fn render_confidence(c: &Confidence) -> String {
    match c {
        Confidence::NotEstimable => "confidence not estimable (no evidence)".to_string(),
        Confidence::Percent { value, caps } if caps.is_empty() => {
            format!("confidence ~{}% (uncalibrated estimate)", value)
        }
        Confidence::Percent { value, caps } => {
            let reasons = caps
                .iter()
                .copied()
                .map(CapReason::reason)
                .collect::<Vec<_>>()
                .join(", ");
            let raises = caps
                .iter()
                .copied()
                .map(CapReason::raise)
                .collect::<Vec<_>>()
                .join("; ");
            format!(
                "confidence ~{}% (uncalibrated estimate) · capped: {} · would rise: {}",
                value, reasons, raises
            )
        }
    }
}

/// Whether a human may move a case from one status to another.
pub fn can_transition(from: CaseStatus, to: CaseStatus) -> bool {
    use CaseStatus::*;
    matches!(
        (from, to),
        (Open, Solved | Unsolved | Cold)
            | (Solved | Unsolved, Cold)
            | (Solved | Unsolved | Cold, Open)
    )
}

#[derive(Clone, Debug)]
pub struct LeadLine {
    pub id: i64,
    pub title: String,
    pub status: LeadStatus,
    pub origin: Origin,
    pub reason: Option<String>,
}

fn link_part(label: &str, links: &[&LinkFact], stance: Stance) -> Option<String> {
    let items: Vec<String> = links
        .iter()
        .filter(|l| l.stance == stance)
        .map(|l| format!("E-{} {}", l.evidence_id, l.strength.as_str()))
        .collect();
    (!items.is_empty()).then(|| format!("{label} {}", items.join(", ")))
}

/// One line of the model's lead section. The caller passes the links it wants
/// shown (those of this lead are picked out here, in the order given).
pub fn render_lead(line: &LeadLine, links: &[LinkFact], score: Score) -> String {
    let mine: Vec<&LinkFact> = links.iter().filter(|l| l.lead_id == line.id).collect();
    let to_check = line.origin == Origin::Human && line.status == LeadStatus::Open;
    let mut out = format!(
        "- L-{} [{}, {}{}] {}",
        line.id,
        line.status.as_str(),
        score.level.as_str(),
        if to_check {
            ", added by a human, to check"
        } else {
            ""
        },
        line.title
    );
    let parts = [
        link_part("for", &mine, Stance::For),
        link_part("against", &mine, Stance::Against),
        line.reason.as_ref().map(|r| format!("reason: {r}")),
    ];
    for part in parts.into_iter().flatten() {
        out.push_str(" · ");
        out.push_str(&part);
    }
    out
}

/// The lead section appended to the Ask turn message; empty when the case has
/// no leads and no rejected evidence, so such turns are unchanged.
pub fn render_leads(
    lines: &[LeadLine],
    links: &[LinkFact],
    assessment: &Assessment,
    rejected: &[i64],
) -> String {
    if lines.is_empty() && rejected.is_empty() {
        return String::new();
    }
    let mut sorted: Vec<&LeadLine> = lines.iter().collect();
    sorted.sort_by_key(|l| l.id);
    let mut out = vec!["Leads (confidence computed by the platform):".to_string()];
    let none = Score {
        level: Level::Hypothesis,
        net: 0,
    };
    for l in sorted.iter().filter(|l| l.status != LeadStatus::Dismissed) {
        let score = assessment.scores.get(&l.id).copied().unwrap_or(none);
        out.push(render_lead(l, links, score));
    }
    let dismissed: Vec<String> = sorted
        .iter()
        .filter(|l| l.status == LeadStatus::Dismissed)
        .map(|l| format!("L-{} {}", l.id, l.title))
        .collect();
    if !dismissed.is_empty() {
        out.push(format!(
            "Dismissed by a human, do not reopen: {}",
            dismissed.join(", ")
        ));
    }
    if !rejected.is_empty() {
        let ids: Vec<String> = rejected.iter().map(|id| format!("E-{id}")).collect();
        out.push(format!(
            "Rejected evidence, do not cite: {}",
            ids.join(", ")
        ));
    }
    if let Some((a, b)) = assessment.ambiguous {
        out.push(format!("Ambiguous: L-{a} and L-{b} are equally supported."));
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(id: i64, admitted: bool, source: &str) -> EvidenceFact {
        EvidenceFact {
            id,
            admitted,
            source: source.into(),
            via_unverified: false,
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
    fn open(id: i64) -> LeadFact {
        LeadFact {
            id,
            status: LeadStatus::Open,
        }
    }
    fn level_of(links: &[LinkFact], evidence: &[EvidenceFact]) -> Score {
        assess(&[open(1)], links, evidence).scores[&1]
    }

    #[test]
    fn no_admitted_for_link_is_hypothesis() {
        let s = level_of(
            &[link(1, 1, Stance::For, Strength::Strong)],
            &[ev(1, false, "loki")],
        );
        assert_eq!(
            s,
            Score {
                level: Level::Hypothesis,
                net: 0
            }
        );
    }

    #[test]
    fn levels_follow_net() {
        let e = [ev(1, true, "loki"), ev(2, true, "loki")];
        let two = level_of(&[link(1, 1, Stance::For, Strength::Moderate)], &e);
        assert_eq!(two.level, Level::Low);
        let three = level_of(
            &[
                link(1, 1, Stance::For, Strength::Moderate),
                link(1, 2, Stance::For, Strength::Weak),
            ],
            &e,
        );
        assert_eq!((three.level, three.net), (Level::Medium, 3));
    }

    #[test]
    fn high_needs_two_sources() {
        let links = [
            link(1, 1, Stance::For, Strength::Strong),
            link(1, 2, Stance::For, Strength::Strong),
        ];
        let one = level_of(&links, &[ev(1, true, "loki"), ev(2, true, "loki")]);
        assert_eq!((one.level, one.net), (Level::Medium, 6));
        let two = level_of(&links, &[ev(1, true, "loki"), ev(2, true, "prom")]);
        assert_eq!(two.level, Level::High);
    }

    #[test]
    fn strong_against_caps_at_medium() {
        let e = [
            ev(1, true, "loki"),
            ev(2, true, "prom"),
            ev(3, true, "loki"),
            ev(4, true, "loki"),
        ];
        let s = level_of(
            &[
                link(1, 1, Stance::For, Strength::Strong),
                link(1, 2, Stance::For, Strength::Strong),
                link(1, 3, Stance::For, Strength::Strong),
                link(1, 4, Stance::Against, Strength::Strong),
            ],
            &e,
        );
        assert_eq!((s.level, s.net), (Level::Medium, 6));
    }

    #[test]
    fn rejected_evidence_ignored() {
        let links = [
            link(1, 1, Stance::For, Strength::Strong),
            link(1, 2, Stance::Against, Strength::Strong),
        ];
        let s = level_of(&links, &[ev(1, true, "loki"), ev(2, false, "prom")]);
        assert_eq!((s.level, s.net), (Level::Medium, 3));
    }

    /// Lead `id` with `n` points of "for" evidence (strong links, then a weak one).
    fn supported(id: i64, net: i64, links: &mut Vec<LinkFact>, evidence: &mut Vec<EvidenceFact>) {
        let base = id * 100;
        for k in 0..net / 3 {
            links.push(link(id, base + k, Stance::For, Strength::Strong));
            evidence.push(ev(base + k, true, "loki"));
        }
        for k in 0..net % 3 {
            links.push(link(id, base + 50 + k, Stance::For, Strength::Weak));
            evidence.push(ev(base + 50 + k, true, "loki"));
        }
    }

    fn pair(n1: i64, n2: i64) -> Assessment {
        let (mut links, mut evidence) = (vec![], vec![]);
        supported(1, n1, &mut links, &mut evidence);
        supported(2, n2, &mut links, &mut evidence);
        assess(&[open(1), open(2)], &links, &evidence)
    }

    #[test]
    fn ambiguity() {
        assert_eq!(pair(3, 4).ambiguous, Some((2, 1)));
        assert_eq!(pair(3, 5).ambiguous, None);

        let (mut links, mut evidence) = (vec![], vec![]);
        supported(1, 3, &mut links, &mut evidence);
        supported(2, 3, &mut links, &mut evidence);
        let refuted = [
            open(1),
            LeadFact {
                id: 2,
                status: LeadStatus::Refuted,
            },
        ];
        assert_eq!(assess(&refuted, &links, &evidence).ambiguous, None);
        assert_eq!(assess(&[open(1)], &links, &evidence).ambiguous, None);
    }

    #[test]
    fn title_checks() {
        assert!(check_title("").is_err());
        assert!(check_title(&"a".repeat(201)).is_err());
        assert!(check_title("a\nb").is_err());
        assert_eq!(check_title(&"a".repeat(200)).unwrap().len(), 200);
        assert_eq!(check_title("  x  ").unwrap(), "x");
        assert!(check_reason(&"a".repeat(501)).is_err());
        assert!(check_reason("a\u{7}b").is_err());
        assert!(check_title("a\u{2028}b").is_err());
        assert!(check_reason("a\u{2029}b").is_err());
    }

    #[test]
    fn transitions() {
        use CaseStatus::*;
        for (a, b) in [
            (Open, Solved),
            (Open, Unsolved),
            (Open, Cold),
            (Solved, Cold),
            (Unsolved, Cold),
            (Solved, Open),
            (Unsolved, Open),
            (Cold, Open),
        ] {
            assert!(can_transition(a, b), "{a:?} -> {b:?}");
        }
        for (a, b) in [
            (Open, Open),
            (Cold, Solved),
            (Solved, Unsolved),
            (Cold, Cold),
        ] {
            assert!(!can_transition(a, b), "{a:?} -> {b:?}");
        }
    }

    #[test]
    fn enum_strings_roundtrip() {
        assert_eq!(LeadStatus::parse("dismissed"), Some(LeadStatus::Dismissed));
        assert_eq!(
            Strength::parse("strong").map(Strength::as_str),
            Some("strong")
        );
        assert_eq!(CaseStatus::parse("bogus"), None);
        assert!(Level::High > Level::Medium && Level::Low > Level::Hypothesis);
        assert!(CaseStatus::Cold.is_closed() && !CaseStatus::Open.is_closed());
    }

    fn line(
        id: i64,
        title: &str,
        status: LeadStatus,
        origin: Origin,
        reason: Option<&str>,
    ) -> LeadLine {
        LeadLine {
            id,
            title: title.into(),
            status,
            origin,
            reason: reason.map(Into::into),
        }
    }

    #[test]
    fn render_matches_spec() {
        use LeadStatus::*;
        let lines = [
            line(5, "DNS resolution failures", Open, Origin::Human, None),
            line(2, "Node pressure", Dismissed, Origin::Human, Some("not it")),
            line(
                3,
                "Connection pool exhausted on checkout-db",
                Open,
                Origin::Agent,
                None,
            ),
            line(
                4,
                "Bad deploy at 13:55",
                Refuted,
                Origin::Agent,
                Some("no deploy in the window"),
            ),
        ];
        let links = [
            link(3, 12, Stance::For, Strength::Strong),
            link(3, 15, Stance::For, Strength::Moderate),
            link(3, 18, Stance::Against, Strength::Weak),
            link(4, 14, Stance::Against, Strength::Strong),
        ];
        let mut scores = BTreeMap::new();
        scores.insert(
            3,
            Score {
                level: Level::Medium,
                net: 4,
            },
        );
        scores.insert(
            4,
            Score {
                level: Level::Hypothesis,
                net: -3,
            },
        );
        scores.insert(
            5,
            Score {
                level: Level::Hypothesis,
                net: 0,
            },
        );
        let a = Assessment {
            scores,
            ambiguous: Some((3, 6)),
        };
        let want = "Leads (confidence computed by the platform):\n\
- L-3 [open, medium] Connection pool exhausted on checkout-db · for E-12 strong, E-15 moderate · against E-18 weak\n\
- L-4 [refuted, hypothesis] Bad deploy at 13:55 · against E-14 strong · reason: no deploy in the window\n\
- L-5 [open, hypothesis, added by a human, to check] DNS resolution failures\n\
Dismissed by a human, do not reopen: L-2 Node pressure\n\
Rejected evidence, do not cite: E-11, E-16\n\
Ambiguous: L-3 and L-6 are equally supported.";
        assert_eq!(render_leads(&lines, &links, &a, &[11, 16]), want);
    }

    #[test]
    fn render_empty_is_empty() {
        let a = assess(&[], &[], &[]);
        assert_eq!(render_leads(&[], &[], &a, &[]), "");
    }

    fn ev_unverified(id: i64, admitted: bool, source: &str) -> EvidenceFact {
        EvidenceFact {
            id,
            admitted,
            source: source.into(),
            via_unverified: true,
        }
    }

    #[test]
    fn no_evidence_is_not_estimable() {
        let leads = vec![open(1)];
        let a = assess(&leads, &[], &[]);

        assert_eq!(
            confidence(1, &a, &leads, &[], &[], &[]),
            Confidence::NotEstimable
        );
    }

    #[test]
    fn tied_leads_without_evidence_are_not_estimable() {
        let leads = vec![open(1), open(2)];
        let a = assess(&leads, &[], &[]);

        assert_eq!(
            confidence(1, &a, &leads, &[], &[], &[]),
            Confidence::NotEstimable
        );
        assert_eq!(
            confidence(2, &a, &leads, &[], &[], &[]),
            Confidence::NotEstimable
        );
    }

    #[test]
    fn strong_net_two_sources_reaches_ninety_at_most() {
        let mut links = Vec::new();
        let mut evidence = Vec::new();

        supported(1, 9, &mut links, &mut evidence);
        links.push(link(1, 1000, Stance::For, Strength::Weak));
        evidence.push(ev(1000, true, "prom"));

        let leads = vec![open(1)];
        let a = assess(&leads, &links, &evidence);

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &[]),
            Confidence::Percent {
                value: 90,
                caps: vec![]
            }
        );
    }

    #[test]
    fn strong_against_caps_at_40() {
        let mut links = Vec::new();
        let mut evidence = Vec::new();

        supported(1, 9, &mut links, &mut evidence);
        links.push(link(1, 2000, Stance::Against, Strength::Strong));
        evidence.push(ev(2000, true, "loki"));

        let leads = vec![open(1)];
        let a = assess(&leads, &links, &evidence);

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &[]),
            Confidence::Percent {
                value: 40,
                caps: vec![CapReason::AgainstStrong]
            }
        );
    }

    #[test]
    fn close_competitor_caps_at_50() {
        let mut links = Vec::new();
        let mut evidence = Vec::new();

        supported(1, 6, &mut links, &mut evidence);
        supported(2, 6, &mut links, &mut evidence);

        let leads = vec![open(1), open(2)];
        let a = assess(&leads, &links, &evidence);

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &[]),
            Confidence::Percent {
                value: 50,
                caps: vec![CapReason::CloseCompetitor]
            }
        );
    }

    #[test]
    fn failed_source_caps_at_70() {
        let mut links = Vec::new();
        let mut evidence = Vec::new();

        supported(1, 10, &mut links, &mut evidence);

        let leads = vec![open(1)];
        let a = assess(&leads, &links, &evidence);
        let failed_sources = vec!["prom".to_string()];

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &failed_sources),
            Confidence::Percent {
                value: 70,
                caps: vec![CapReason::SourceFailed]
            }
        );
    }

    #[test]
    fn unverified_evidence_caps_at_60() {
        let links = vec![
            link(1, 1, Stance::For, Strength::Strong),
            link(1, 2, Stance::For, Strength::Strong),
            link(1, 3, Stance::For, Strength::Strong),
        ];
        let evidence = vec![
            ev_unverified(1, true, "loki"),
            ev(2, true, "loki"),
            ev(3, true, "loki"),
        ];
        let leads = vec![open(1)];
        let a = assess(&leads, &links, &evidence);

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &[]),
            Confidence::Percent {
                value: 60,
                caps: vec![CapReason::UnverifiedMap]
            }
        );
    }

    #[test]
    fn lowest_cap_wins() {
        let links = vec![
            link(1, 1, Stance::For, Strength::Strong),
            link(1, 2, Stance::For, Strength::Strong),
            link(1, 3, Stance::For, Strength::Strong),
            link(1, 4, Stance::For, Strength::Weak),
            link(1, 5, Stance::Against, Strength::Strong),
        ];
        let evidence = vec![
            ev_unverified(1, true, "loki"),
            ev(2, true, "loki"),
            ev(3, true, "loki"),
            ev(4, true, "loki"),
            ev(5, true, "loki"),
        ];
        let leads = vec![open(1)];
        let a = assess(&leads, &links, &evidence);

        assert_eq!(
            confidence(1, &a, &leads, &links, &evidence, &[]),
            Confidence::Percent {
                value: 40,
                caps: vec![CapReason::AgainstStrong, CapReason::UnverifiedMap]
            }
        );
    }

    #[test]
    fn value_is_multiple_of_ten() {
        for net in -12..=12 {
            for source_count in 1..=4 {
                let mut links = Vec::new();
                let mut evidence = Vec::new();

                for s in 0..source_count {
                    let id = s as i64;
                    links.push(link(1, id, Stance::For, Strength::Weak));
                    evidence.push(ev(id, true, &format!("src{}", s)));
                }

                let current = source_count as i64;
                if net > current {
                    let delta = net - current;
                    for k in 0..delta / 3 {
                        let id = 100 + k;
                        links.push(link(1, id, Stance::For, Strength::Strong));
                        evidence.push(ev(id, true, "src0"));
                    }
                    for k in 0..delta % 3 {
                        let id = 200 + k;
                        links.push(link(1, id, Stance::For, Strength::Weak));
                        evidence.push(ev(id, true, "src0"));
                    }
                } else if net < current {
                    let delta = current - net;
                    for k in 0..delta / 3 {
                        let id = 100 + k;
                        links.push(link(1, id, Stance::Against, Strength::Strong));
                        evidence.push(ev(id, true, "src0"));
                    }
                    for k in 0..delta % 3 {
                        let id = 200 + k;
                        links.push(link(1, id, Stance::Against, Strength::Weak));
                        evidence.push(ev(id, true, "src0"));
                    }
                }

                let leads = vec![open(1)];
                let a = assess(&leads, &links, &evidence);
                let c = confidence(1, &a, &leads, &links, &evidence, &[]);

                match c {
                    Confidence::Percent { value, .. } => {
                        assert!(value % 10 == 0, "value {} is not a multiple of ten", value);
                        assert!(
                            (10u8..=90).contains(&value),
                            "value {} is outside 10..=90",
                            value
                        );
                    }
                    Confidence::NotEstimable => panic!("expected an estimable lead"),
                }
            }
        }
    }

    #[test]
    fn render_says_uncalibrated() {
        assert_eq!(
            render_confidence(&Confidence::NotEstimable),
            "confidence not estimable (no evidence)"
        );

        assert_eq!(
            render_confidence(&Confidence::Percent {
                value: 50,
                caps: vec![]
            }),
            "confidence ~50% (uncalibrated estimate)"
        );

        assert_eq!(
            render_confidence(&Confidence::Percent {
                value: 60,
                caps: vec![CapReason::UnverifiedMap]
            }),
            "confidence ~60% (uncalibrated estimate) · capped: map entry unverified · would rise: confirm the map link on the Map page"
        );

        assert_eq!(
            render_confidence(&Confidence::Percent {
                value: 40,
                caps: vec![CapReason::AgainstStrong, CapReason::UnverifiedMap]
            }),
            "confidence ~40% (uncalibrated estimate) · capped: evidence against the lead, map entry unverified · would rise: explain or refute the evidence against; confirm the map link on the Map page"
        );
    }
}
