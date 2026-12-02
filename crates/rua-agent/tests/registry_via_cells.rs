//! Agent identity persistence contracts: `AgentCells` file writes/deletes and
//! `AgentProfileStore` reads. The old Agent Registry types that mixed these
//! concerns with an in-memory cache were removed; the assertions below target
//! the real persistence layer that production uses.
#[path = "registry_via_cells/agent_cells.rs"]
mod agent_cells;
#[path = "registry_via_cells/profile_store.rs"]
mod profile_store;
