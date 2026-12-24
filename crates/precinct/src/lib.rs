//! The precinct: the agent engine that runs cases against the team's MCP tools.

pub mod cache;
pub mod handover;
pub mod leads;
pub mod limier;
pub mod prompt;
pub mod recipe;
pub mod run;
pub mod toolset;
pub mod worker;

use basile_connectors::llm::Llm;
use basile_connectors::mcp::Registry;
use basile_store::PgPool;
use std::sync::Arc;
use toolset::ToolKit;

/// What the engine needs from the host application: the store, the model, the sources and the
/// read-only switch. Cloning is cheap, the shared parts are `Arc`s.
#[derive(Clone)]
pub struct Precinct {
    pub pool: PgPool,
    pub llm: Option<Arc<Llm>>,
    pub mcp: Arc<Registry>,
    pub read_only_mode: bool,
    /// The components this host wires, one per case kind.
    pub components: &'static [Declaration],
}

/// A kind of record a mission's tools can write. A call that would write a kind its component
/// does not declare is refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Write {
    /// The result of a source tool call.
    Evidence,
    /// Leads and their evidence links.
    Lead,
    /// Learned map entries and relations, and their misses.
    Learned,
    /// Proposals that wait for a human decision.
    Proposal,
}

/// The prompts of a kind that runs the plan, fetch, synthesis pipeline.
#[derive(Clone, Copy)]
pub struct Pipeline {
    /// System prompt of the plan call; the engine appends the plan's JSON Schema.
    pub plan: &'static str,
    /// Appended to the system prompt once the sources were fetched by code.
    pub synthesis: &'static str,
}

/// What a component gives the engine: the case kind it runs and how a run of that kind is set up.
pub struct Declaration {
    /// The `case.kind` this component runs.
    pub kind: &'static str,
    pub system_prompt: &'static str,
    /// Run this kind on `basile_agent`, which offers the source tools and nothing else; the
    /// fields below then have no effect.
    pub agent: bool,
    /// The prompts of pipeline mode; `None` keeps this kind on the tool loop.
    pub pipeline: Option<Pipeline>,
    /// The internal tools a run of this kind is offered.
    pub tool_kit: ToolKit,
    /// The record kinds this component's tools may write.
    pub writes: &'static [Write],
}

impl Precinct {
    /// The component that runs cases of `kind`, if one is wired.
    pub fn declaration(&self, kind: &str) -> Option<&'static Declaration> {
        self.components.iter().find(|d| d.kind == kind)
    }
}
