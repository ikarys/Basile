//! Periodic platform review that files proposals from counts; it never applies anything.

use basile_domain::proposal::{AliasReview, ProposalKind};
use basile_store::proposals::NewProposal;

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
