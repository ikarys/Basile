//! The hand-over from an alert analysis to an investigation.

use basile_domain::investigation::left_open;
use basile_domain::run::RunStatus;
use basile_store::cases::{self, AddRun};
use basile_store::{jobs, settings};
use serde_json::json;
use uuid::Uuid;

use crate::Precinct;
use crate::leads::{status_of, turn_section};
use crate::toolset::{available_connectors, map_for, snapshot_toolset, with_memory_tools};
use crate::worker;

/// Case kind of the alert analyst; the component crates are out of reach from here.
const ANALYSIS: &str = "alert";
/// Component kind of the investigator.
const INVESTIGATION: &str = "ask";
/// Fixed so no model text from the analysis reaches the next run's question.
const QUESTION: &str = "Confirm or refute the leads the alert analysis left open.";

/// Queue an investigator run on the alert case of `run_id` when that analysis succeeded with
/// leads still open and none supported. Only the case's latest run hands over, checked under the
/// case lock, so a retried job or a second call adds nothing; a new alert batch gets its own.
pub async fn after(p: &Precinct, run_id: Uuid) -> anyhow::Result<()> {
    let Some(investigator) = p.declaration(INVESTIGATION) else {
        return Ok(());
    };
    let mut conn = basile_store::acquire(&p.pool).await?;
    let Some(run) = cases::get_run(&mut conn, run_id).await? else {
        return Ok(());
    };
    if run.component.is_some() || RunStatus::parse(&run.status) != Some(RunStatus::Succeeded) {
        return Ok(());
    }
    let case_id = run.case_id.0;
    let Some(case) = cases::get(&mut conn, case_id).await? else {
        return Ok(());
    };
    let Some(team_id) = case.team_id.as_ref().map(|t| t.0) else {
        return Ok(());
    };
    let statuses: Vec<_> = basile_store::leads::for_case(&mut conn, case_id)
        .await?
        .iter()
        .map(status_of)
        .collect();
    if &*case.kind != ANALYSIS || !left_open(&statuses) {
        return Ok(());
    }
    drop(conn);

    let connectors: Vec<String> = available_connectors(p, team_id)
        .await?
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    let toolset = snapshot_toolset(p, team_id, &connectors, None).await?;
    let toolset = with_memory_tools(toolset, &connectors, investigator.tool_kit);
    let map = map_for(p, &connectors).await?;

    let mut tx = basile_store::begin(&p.pool).await?;
    cases::lock(&mut tx, case_id).await?;
    if cases::run_for_case(&mut tx, case_id)
        .await?
        .is_none_or(|latest| latest.id.0 != run_id)
    {
        return Ok(());
    }
    let leads = turn_section(&mut tx, case_id).await?;
    let budget = settings::load(&mut tx).await?.budget();
    let AddRun::Added(next) = cases::add_run(
        &mut tx,
        case_id,
        QUESTION,
        &connectors,
        None,
        serde_json::to_value(&toolset)?,
        serde_json::to_value(budget)?,
        &map,
        &leads,
        false,
        None,
    )
    .await?
    else {
        return Ok(());
    };
    cases::set_component(&mut tx, next.id.0, INVESTIGATION).await?;
    jobs::enqueue(
        &mut tx,
        worker::KIND,
        json!({ "run_id": next.id.0 }),
        "precinct",
    )
    .await?;
    basile_store::commit(tx).await?;
    Ok(())
}
