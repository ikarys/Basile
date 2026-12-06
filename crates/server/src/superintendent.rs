//! Periodic platform reviews that file proposals; they never apply anything.

use basile_domain::proposal::{AliasReview, ProposalKind};
use basile_domain::settings::{DEFS, SettingDef};
use basile_store::proposals::NewProposal;
use basile_store::{cases, settings, usage};
use serde_json::json;
use time::{Duration, OffsetDateTime};

use crate::AppState;

/// Days of runs the platform review reads.
const WINDOW_DAYS: u32 = 7;
/// Below this many runs in the window the figures are noise, so the model is not called.
const MIN_RUNS: i64 = 10;
/// Actor and usage tool of the platform review.
const SUPERINTENDENT: &str = "superintendent";

/// File a pending platform proposal for each learned alias the counts single out; returns how many
/// were new. Safe to run from several replicas: the proposal fingerprint is unique.
pub async fn review_casebook(pool: &basile_store::PgPool) -> Result<usize, basile_store::Error> {
    let mut conn = basile_store::acquire(pool).await?;
    let aliases = basile_store::map::list(&mut conn, None, None, None, None).await?;
    let mut filed = 0;

    for alias in aliases {
        let Some(action) =
            basile_domain::proposal::alias_review(&alias.status, alias.hits, alias.misses_in_a_row)
        else {
            continue;
        };

        let review = AliasReview {
            action,
            alias_id: alias.id,
            entity: alias.entity,
            source: alias.source,
            selector: alias.selector,
            hits: alias.hits,
            misses_in_a_row: alias.misses_in_a_row,
        };
        let fingerprint = review.fingerprint();
        let payload = serde_json::json!(review);
        let justification: Vec<i64> = alias.evidence_id.into_iter().collect();

        filed += usize::from(
            basile_store::proposals::propose(
                &mut conn,
                NewProposal {
                    kind: ProposalKind::Superintendent,
                    team_id: None,
                    case_id: None,
                    run_id: None,
                    fingerprint: &fingerprint,
                    payload,
                    justification: &justification,
                },
            )
            .await?
            .is_some(),
        );
    }

    Ok(filed)
}

/// When the review interval is set and has elapsed, ask the model which setting changes the run
/// figures justify, and file each as a pending platform proposal; returns how many were new.
pub async fn review_platform(state: &AppState) -> anyhow::Result<usize> {
    let Some(llm) = state.llm.as_ref() else {
        return Ok(0);
    };
    let mut conn = basile_store::acquire(&state.pool).await?;
    let hours = settings::load(&mut conn)
        .await?
        .superintendent_interval_hours;
    if hours == 0 {
        return Ok(0);
    }
    // ponytail: replicas can pass this check in the same minute; the extra call costs one
    // completion and files nothing new, since fingerprints are unique.
    let last = usage::last_at(&mut conn, SUPERINTENDENT).await?;
    if last.is_some_and(|at| at > OffsetDateTime::now_utc() - Duration::hours(hours.into())) {
        return Ok(0);
    }
    let stats = cases::component_stats(
        &mut conn,
        OffsetDateTime::now_utc() - Duration::days(WINDOW_DAYS.into()),
    )
    .await?;
    if stats.iter().map(|s| s.runs).sum::<i64>() < MIN_RUNS {
        return Ok(0);
    }
    let stored = settings::rows(&mut conn).await?;
    let current: Vec<(SettingDef, i64)> = DEFS
        .iter()
        .map(|d| {
            let value = stored
                .iter()
                .find(|(k, _)| k == d.key)
                .map_or(d.default, |(_, v)| *v);
            (*d, value)
        })
        .collect();
    drop(conn);

    let brief = basile_superintendent::brief(WINDOW_DAYS, &stats, &current);
    let completion = llm
        .chat(
            basile_superintendent::SYSTEM_PROMPT,
            vec![json!({ "role": "user", "content": brief })],
            json!([]),
            None,
        )
        .await?;
    let changes = basile_superintendent::proposals(&completion.content, &current);

    let mut tx = basile_store::begin(&state.pool).await?;
    let tokens = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
    usage::record(
        &mut tx,
        SUPERINTENDENT,
        SUPERINTENDENT,
        llm.model(),
        tokens(completion.prompt_tokens),
        tokens(completion.completion_tokens),
        tokens(completion.cached_tokens),
    )
    .await?;
    let mut filed = 0;
    for change in changes {
        filed += usize::from(
            basile_store::proposals::propose(
                &mut tx,
                NewProposal {
                    kind: ProposalKind::SettingChange,
                    team_id: None,
                    case_id: None,
                    run_id: None,
                    fingerprint: &change.fingerprint(),
                    payload: json!(change),
                    justification: &[],
                },
            )
            .await?
            .is_some(),
        );
    }
    basile_store::commit(tx).await?;
    Ok(filed)
}
