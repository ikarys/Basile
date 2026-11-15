//! The lead tools of an investigation and the lead section of the turn message.
//!
//! Every rule is checked against the database on each call: the model's arguments are hostile
//! and the case may have changed (closed, lead dismissed, evidence rejected) since the last turn.
//! Titles, reasons and question text are never logged.

use std::collections::HashMap;

use basile_domain::confidence::{Confidence, best_live_lead, confidence, render_confidence};
use basile_domain::investigation::{
    Assessment, EvidenceFact, LeadFact, LeadLine, LeadStatus, LinkFact, MAX_LEADS, MAX_LINKS,
    Origin, Stance, Strength, assess, check_reason, check_title, render_lead, render_leads,
};
use basile_forensics::redact;
use basile_store::PgConnection;
use basile_store::cases;
use basile_store::leads::{self, Lead, LeadLink};
use serde_json::{Value, json};
use uuid::Uuid;

/// Whether `name` is one of the lead tools.
pub fn is_lead_tool(name: &str) -> bool {
    matches!(name, "lead_open" | "lead_link" | "lead_set")
}

/// Stored leads always have an id; the model type is optional only for unsaved rows.
fn id_of(lead: &Lead) -> i64 {
    lead.id.0.unwrap_or_default()
}

fn fact(lead: &Lead) -> LeadFact {
    LeadFact {
        id: id_of(lead),
        status: status_of(lead),
    }
}

pub fn status_of(lead: &Lead) -> LeadStatus {
    LeadStatus::parse(&lead.status).unwrap_or(LeadStatus::Open)
}

fn link_fact(link: &LeadLink) -> Option<LinkFact> {
    Some(LinkFact {
        lead_id: link.lead_id.0,
        evidence_id: link.evidence_id.0,
        stance: Stance::parse(&link.stance)?,
        strength: Strength::parse(&link.strength)?,
    })
}

struct Loaded {
    leads: Vec<Lead>,
    links: Vec<LeadLink>,
    evidence: Vec<EvidenceFact>,
    failed_sources: Vec<String>,
}

async fn load(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<Loaded> {
    Ok(Loaded {
        leads: leads::for_case(conn, case_id).await?,
        links: leads::links_for_case(conn, case_id).await?,
        evidence: leads::evidence_facts(conn, case_id).await?,
        failed_sources: cases::failed_sources(conn, case_id).await?,
    })
}

impl Loaded {
    fn assessment(&self) -> Assessment {
        let facts: Vec<LeadFact> = self.leads.iter().map(fact).collect();
        assess(&facts, &self.link_facts(false), &self.evidence)
    }

    /// The links of the case; with `admitted_only`, those to evidence a human has not rejected.
    fn link_facts(&self, admitted_only: bool) -> Vec<LinkFact> {
        self.links
            .iter()
            .filter_map(link_fact)
            .filter(|l| {
                !admitted_only
                    || self
                        .evidence
                        .iter()
                        .any(|e| e.id == l.evidence_id && e.admitted)
            })
            .collect()
    }

    fn line(&self, lead: &Lead) -> LeadLine {
        LeadLine {
            id: id_of(lead),
            title: lead.title.to_string(),
            status: status_of(lead),
            origin: Origin::parse(&lead.origin).unwrap_or(Origin::Agent),
            reason: lead.reason.as_ref().map(|r| r.to_string()),
        }
    }

    /// The model's line for one lead, as the tools return it.
    fn rendered(&self, lead_id: i64) -> Option<String> {
        let lead = self.leads.iter().find(|l| id_of(l) == lead_id)?;
        let assessment = self.assessment();
        let score = assessment.scores.get(&lead_id)?;
        let facts: Vec<LeadFact> = self.leads.iter().map(fact).collect();
        let c = confidence(lead_id, &assessment, &facts, &self.failed_sources);
        Some(render_lead(
            &self.line(lead),
            &self.link_facts(true),
            score,
            &c,
        ))
    }
}

/// Leads, links, assessment and per-lead platform confidence of a case, for the case view.
pub struct Snapshot {
    pub leads: Vec<Lead>,
    pub links: Vec<LeadLink>,
    pub assessment: Assessment,
    /// Keyed by lead id; every lead of the case has an entry.
    pub confidence: HashMap<i64, Confidence>,
}

/// Leads, their links and the computed confidence of a case.
pub async fn snapshot(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<Snapshot> {
    let loaded = load(conn, case_id).await?;
    let assessment = loaded.assessment();
    let facts: Vec<LeadFact> = loaded.leads.iter().map(fact).collect();
    let confidence = facts
        .iter()
        .map(|f| {
            (
                f.id,
                confidence(f.id, &assessment, &facts, &loaded.failed_sources),
            )
        })
        .collect();
    Ok(Snapshot {
        leads: loaded.leads,
        links: loaded.links,
        assessment,
        confidence,
    })
}

/// The lead section of the next turn message; empty for a case with no leads and no rejected
/// evidence.
pub async fn turn_section(conn: &mut PgConnection, case_id: Uuid) -> anyhow::Result<String> {
    let loaded = load(conn, case_id).await?;
    let lines: Vec<LeadLine> = loaded.leads.iter().map(|l| loaded.line(l)).collect();
    let rejected: Vec<i64> = loaded
        .evidence
        .iter()
        .filter(|e| !e.admitted)
        .map(|e| e.id)
        .collect();
    Ok(render_leads(
        &lines,
        &loaded.link_facts(true),
        &loaded.assessment(),
        &rejected,
        &loaded.failed_sources,
    ))
}

/// The platform confidence of the case's best live lead, prefixed with that lead's id and title
/// so it cannot be read as the confidence of another lead; `None` when the case has no live lead.
pub async fn conclusion_confidence(
    conn: &mut PgConnection,
    case_id: Uuid,
) -> anyhow::Result<Option<String>> {
    let loaded = load(conn, case_id).await?;
    let assessment = loaded.assessment();
    let facts: Vec<LeadFact> = loaded.leads.iter().map(fact).collect();
    let Some(lead_id) = best_live_lead(&assessment, &facts) else {
        return Ok(None);
    };
    let c = confidence(lead_id, &assessment, &facts, &loaded.failed_sources);
    let rendered = render_confidence(&c);
    Ok(Some(
        match loaded.leads.iter().find(|l| id_of(l) == lead_id) {
            Some(lead) => format!("L-{lead_id} {}: {rendered}", lead.title),
            None => rendered,
        },
    ))
}

fn refused(message: &str) -> anyhow::Result<String> {
    Ok(json!({ "refused": message }).to_string())
}

/// A checked and redacted text; redaction can lengthen it, so it is checked again.
fn clean(
    raw: &Value,
    check: fn(&str) -> Result<String, &'static str>,
    what: &'static str,
) -> Result<String, &'static str> {
    let text = raw.as_str().ok_or(what)?;
    check(&redact(&check(text)?))
}

/// Run one lead tool. Success is the lead's updated line; a refusal is `{"refused": ...}`, never
/// an error. `Err` is only a storage failure.
///
/// `conn` must be inside a transaction the caller commits: the case row is locked first, so the
/// open check, the counts and the write cannot interleave with a human action (a 21st lead, a
/// dismissal overwritten by `lead_set`).
pub async fn tool(
    conn: &mut PgConnection,
    case_id: Uuid,
    tool: &str,
    args: &Value,
) -> anyhow::Result<String> {
    let open = cases::lock(conn, case_id)
        .await?
        .is_some_and(|c| &*c.status == "open");
    if !open {
        return refused("The case is closed.");
    }
    let loaded = load(conn, case_id).await?;
    let lead_id = match tool {
        "lead_open" => {
            let title = match clean(&args["title"], check_title, "The title must be text.") {
                Ok(title) => title,
                Err(message) => return refused(message),
            };
            if loaded.leads.len() >= MAX_LEADS {
                return refused("Refused: the case already has 20 leads.");
            }
            let key = title.to_lowercase();
            if loaded.leads.iter().any(|l| {
                status_of(l) == LeadStatus::Dismissed && l.title.trim().to_lowercase() == key
            }) {
                return refused(
                    "Refused: a human dismissed a lead with this title; do not reopen it.",
                );
            }
            let links = match &args["links"] {
                Value::Null => Vec::new(),
                Value::Array(items) => {
                    if items.len() > MAX_LINKS {
                        return refused("Refused: a lead can have at most 50 evidence links.");
                    }
                    let mut parsed = Vec::with_capacity(items.len());
                    for item in items {
                        let Some(evidence_id) = item.get("evidence_id").and_then(Value::as_i64)
                        else {
                            return refused("evidence_id must be an integer.");
                        };
                        let (Some(stance), Some(strength)) = (
                            item.get("stance")
                                .and_then(Value::as_str)
                                .and_then(Stance::parse),
                            item.get("strength")
                                .and_then(Value::as_str)
                                .and_then(Strength::parse),
                        ) else {
                            return refused(
                                "stance is for or against; strength is weak, moderate or strong.",
                            );
                        };
                        let Some(evidence) = loaded.evidence.iter().find(|e| e.id == evidence_id)
                        else {
                            return refused("No such evidence in this case.");
                        };
                        if !evidence.admitted {
                            return refused("Refused: this evidence was rejected by a human.");
                        }
                        parsed.push((evidence_id, stance, strength));
                    }
                    parsed
                }
                _ => return refused("links must be an array."),
            };
            let status = if !args["status"].is_null() {
                match args["status"].as_str().and_then(LeadStatus::parse) {
                    Some(s @ (LeadStatus::Supported | LeadStatus::Refuted)) => Some(s),
                    _ => return refused("status is supported or refuted."),
                }
            } else {
                None
            };
            let reason = if !args["reason"].is_null() {
                match clean(&args["reason"], check_reason, "The reason must be text.") {
                    Ok(reason) => Some(reason),
                    Err(message) => return refused(message),
                }
            } else {
                None
            };
            if status.is_some() != reason.is_some() {
                return refused("status and reason must be given together.");
            }
            if status == Some(LeadStatus::Supported)
                && !links.iter().any(|(_, stance, _)| stance == &Stance::For)
            {
                return refused(
                    "Refused: a supported lead needs at least one piece of evidence linked for it.",
                );
            }
            let lead_id = leads::create(conn, case_id, &title, Origin::Agent, None).await?;
            for (evidence_id, stance, strength) in links {
                leads::link(conn, lead_id, evidence_id, stance, strength).await?;
            }
            if let (Some(status), Some(reason)) = (status, reason) {
                leads::set_status(conn, lead_id, status, Some(&reason)).await?;
            }
            lead_id
        }
        "lead_link" => {
            let (Some(lead_id), Some(evidence_id)) =
                (args["lead_id"].as_i64(), args["evidence_id"].as_i64())
            else {
                return refused("lead_id and evidence_id must be integers.");
            };
            let (Some(stance), Some(strength)) = (
                args["stance"].as_str().and_then(Stance::parse),
                args["strength"].as_str().and_then(Strength::parse),
            ) else {
                return refused("stance is for or against; strength is weak, moderate or strong.");
            };
            let Some(lead) = loaded.leads.iter().find(|l| id_of(l) == lead_id) else {
                return refused("No such lead in this case.");
            };
            let Some(evidence) = loaded.evidence.iter().find(|e| e.id == evidence_id) else {
                return refused("No such evidence in this case.");
            };
            if !evidence.admitted {
                return refused("Refused: this evidence was rejected by a human.");
            }
            if status_of(lead) == LeadStatus::Dismissed {
                return refused("Refused: a human dismissed this lead.");
            }
            let mine: Vec<&LeadLink> = loaded
                .links
                .iter()
                .filter(|k| k.lead_id.0 == lead_id)
                .collect();
            if mine.len() >= MAX_LINKS && !mine.iter().any(|k| k.evidence_id.0 == evidence_id) {
                return refused("Refused: the lead already has 50 evidence links.");
            }
            leads::link(conn, lead_id, evidence_id, stance, strength).await?;
            lead_id
        }
        "lead_set" => {
            let Some(lead_id) = args["lead_id"].as_i64() else {
                return refused("lead_id must be an integer.");
            };
            let status = match args["status"].as_str().and_then(LeadStatus::parse) {
                Some(s @ (LeadStatus::Supported | LeadStatus::Refuted)) => s,
                _ => return refused("status is supported or refuted."),
            };
            let reason = match clean(&args["reason"], check_reason, "The reason must be text.") {
                Ok(reason) => reason,
                Err(message) => return refused(message),
            };
            let Some(lead) = loaded.leads.iter().find(|l| id_of(l) == lead_id) else {
                return refused("No such lead in this case.");
            };
            if status_of(lead) == LeadStatus::Dismissed {
                return refused("Refused: a human dismissed this lead.");
            }
            let has_support = loaded
                .link_facts(true)
                .iter()
                .any(|l| l.lead_id == lead_id && l.stance == Stance::For);
            if status == LeadStatus::Supported && !has_support {
                return refused(
                    "Refused: link at least one piece of evidence for this lead first.",
                );
            }
            leads::set_status(conn, lead_id, status, Some(&reason)).await?;
            lead_id
        }
        _ => return refused("Unknown lead tool."),
    };
    let after = load(conn, case_id).await?;
    match after.rendered(lead_id) {
        Some(line) => Ok(line),
        None => Ok(json!({ "refused": "No such lead in this case." }).to_string()),
    }
}
