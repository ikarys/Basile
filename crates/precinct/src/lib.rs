//! The precinct: the agent engine that runs cases against the team's MCP tools.

pub mod cache;
pub mod leads;
pub mod prompt;
pub mod run;
pub mod toolset;
pub mod worker;

use basile_connectors::llm::Llm;
use basile_connectors::mcp::McpServer;
use basile_store::PgPool;
use std::sync::Arc;
use toolset::ToolKit;

/// What the engine needs from the host application: the store, the model, the sources and the
/// read-only switch. Cloning is cheap, the shared parts are `Arc`s.
#[derive(Clone)]
pub struct Precinct {
    pub pool: PgPool,
    pub llm: Option<Arc<Llm>>,
    pub mcp: Arc<Vec<McpServer>>,
    pub read_only_mode: bool,
    /// The components this host wires, one per case kind.
    pub components: &'static [Declaration],
}

/// What a component gives the engine: the case kind it runs and how a run of that kind is set up.
pub struct Declaration {
    /// The `case.kind` this component runs.
    pub kind: &'static str,
    pub system_prompt: &'static str,
    /// The internal tools a run of this kind is offered.
    pub tool_kit: ToolKit,
}

impl Precinct {
    /// The component that runs cases of `kind`, if one is wired.
    pub fn declaration(&self, kind: &str) -> Option<&'static Declaration> {
        self.components.iter().find(|d| d.kind == kind)
    }
}
