//! Investigation rules: lead confidence, case status transitions and the lead
//! section shown to the model. Pure: the caller loads and stores the data.

use std::collections::{BTreeMap, BTreeSet};

use crate::confidence::{Confidence, confidence, render_confidence};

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
string_enum!(CaseStatus { Open => "open", Solved => "solved", Unsolved => "unsolved", Cold => "cold", Archived => "archived" });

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

/// One lead's assessed standing, with the facts `confidence` reads so that
/// admission is decided in one place only.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Score {
    pub level: Level,
    pub net: i64,
    /// Distinct sources of the admitted evidence supporting the lead.
    pub sources: BTreeSet<String>,
    /// Admitted evidence, for or against, is linked to the lead.
    pub evidenced: bool,
    /// Admitted strong evidence argues against the lead.
    pub strong_against: bool,
    /// Admitted supporting evidence was reached through an unverified map entry.
    pub unverified_support: bool,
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
    let admitted: BTreeMap<i64, &EvidenceFact> = evidence
        .iter()
        .filter(|e| e.admitted)
        .map(|e| (e.id, e))
        .collect();
    let mut scores = BTreeMap::new();
    for lead in leads {
        let mut net = 0;
        let mut sources = BTreeSet::new();
        let mut strong_against = false;
        let mut unverified_support = false;
        let mut evidenced = false;
        for l in links.iter().filter(|l| l.lead_id == lead.id) {
            let Some(item) = admitted.get(&l.evidence_id) else {
                continue;
            };
            evidenced = true;
            match l.stance {
                Stance::For => {
                    net += points(l.strength);
                    sources.insert(item.source.clone());
                    unverified_support |= item.via_unverified;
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
        let score = Score {
            level,
            net,
            sources,
            evidenced,
            strong_against,
            unverified_support,
        };
        scores.insert(lead.id, score);
    }
    let mut live: Vec<(i64, &Score)> = leads
        .iter()
        .filter(|l| !matches!(l.status, LeadStatus::Refuted | LeadStatus::Dismissed))
        .map(|l| (l.id, &scores[&l.id]))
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

/// Whether a human may move a case from one status to another. Archived is final: an archived
/// case is read-only and never reopens.
pub fn can_transition(from: CaseStatus, to: CaseStatus) -> bool {
    use CaseStatus::*;
    matches!(
        (from, to),
        (Open, Solved | Unsolved | Cold)
            | (Solved | Unsolved, Cold)
            | (Solved | Unsolved | Cold, Open | Archived)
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
pub fn render_lead(
    line: &LeadLine,
    links: &[LinkFact],
    score: &Score,
    confidence: &Confidence,
) -> String {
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
    out.push_str(" · ");
    out.push_str(&render_confidence(confidence));
    out
}

/// The lead section appended to the Ask turn message; empty when the case has
/// no leads and no rejected evidence, so such turns are unchanged.
pub fn render_leads(
    lines: &[LeadLine],
    links: &[LinkFact],
    assessment: &Assessment,
    rejected: &[i64],
    failed_sources: &[String],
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
        sources: BTreeSet::new(),
        evidenced: false,
        strong_against: false,
        unverified_support: false,
    };
    let facts: Vec<LeadFact> = lines
        .iter()
        .map(|l| LeadFact {
            id: l.id,
            status: l.status,
        })
        .collect();
    for l in sorted.iter().filter(|l| l.status != LeadStatus::Dismissed) {
        let score = assessment.scores.get(&l.id).unwrap_or(&none);
        let c = confidence(l.id, assessment, &facts, failed_sources);
        out.push(render_lead(l, links, score, &c));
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
    fn score(level: Level, net: i64) -> Score {
        Score {
            level,
            net,
            sources: BTreeSet::new(),
            evidenced: net != 0,
            strong_against: false,
            unverified_support: false,
        }
    }
    fn level_of(links: &[LinkFact], evidence: &[EvidenceFact]) -> Score {
        assess(&[open(1)], links, evidence).scores[&1].clone()
    }

    #[test]
    fn no_admitted_for_link_is_hypothesis() {
        let s = level_of(
            &[link(1, 1, Stance::For, Strength::Strong)],
            &[ev(1, false, "loki")],
        );
        assert_eq!(s, score(Level::Hypothesis, 0));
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
            (Solved, Archived),
            (Unsolved, Archived),
            (Cold, Archived),
        ] {
            assert!(can_transition(a, b), "{a:?} -> {b:?}");
        }
        for (a, b) in [
            (Open, Open),
            (Cold, Solved),
            (Solved, Unsolved),
            (Cold, Cold),
            (Open, Archived),
            (Archived, Open),
            (Archived, Cold),
            (Archived, Archived),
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
        scores.insert(3, score(Level::Medium, 4));
        scores.insert(4, score(Level::Hypothesis, -3));
        scores.insert(5, score(Level::Hypothesis, 0));
        let a = Assessment {
            scores,
            ambiguous: Some((3, 6)),
        };
        let want = "Leads (confidence computed by the platform):\n\
- L-3 [open, medium] Connection pool exhausted on checkout-db · for E-12 strong, E-15 moderate · against E-18 weak · confidence ~40% (uncalibrated estimate)\n\
- L-4 [refuted, hypothesis] Bad deploy at 13:55 · against E-14 strong · reason: no deploy in the window · confidence ~10% (uncalibrated estimate)\n\
- L-5 [open, hypothesis, added by a human, to check] DNS resolution failures · confidence not estimable (no evidence)\n\
Dismissed by a human, do not reopen: L-2 Node pressure\n\
Rejected evidence, do not cite: E-11, E-16\n\
Ambiguous: L-3 and L-6 are equally supported.";
        assert_eq!(render_leads(&lines, &links, &a, &[11, 16], &[]), want);
    }

    #[test]
    fn render_empty_is_empty() {
        let a = assess(&[], &[], &[]);
        assert_eq!(render_leads(&[], &[], &a, &[], &[]), "");
    }

    #[test]
    fn render_lead_includes_confidence() {
        let line = line(1, "Pool exhausted", LeadStatus::Open, Origin::Agent, None);
        let links = [link(1, 10, Stance::For, Strength::Strong)];
        let score = score(Level::Medium, 3);
        let a = Assessment {
            scores: BTreeMap::from([(1, score)]),
            ambiguous: None,
        };
        let facts = [LeadFact {
            id: 1,
            status: LeadStatus::Open,
        }];
        let c = confidence(1, &a, &facts, &[]);
        let out = render_lead(&line, &links, &a.scores[&1], &c);
        assert!(out.contains("confidence ~"), "{out}");
        assert!(out.contains("(uncalibrated estimate)"), "{out}");
    }
}
