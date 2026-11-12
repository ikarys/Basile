//! The precinct: the agent engine that runs cases against the team's MCP tools.

pub mod toolset;

use basile_connectors::llm::Llm;
use basile_connectors::mcp::McpServer;
use basile_store::PgPool;
use std::sync::Arc;

/// What the engine needs from the host application: the store, the model, the sources and the
/// read-only switch. Cloning is cheap, the shared parts are `Arc`s.
#[derive(Clone)]
pub struct Precinct {
    pub pool: PgPool,
    pub llm: Option<Arc<Llm>>,
    pub mcp: Arc<Vec<McpServer>>,
    pub read_only_mode: bool,
}
