#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompatRouteStatus {
    Active,

    Deprecated,
}

#[derive(Debug, Clone, Copy)]
pub struct CompatRouteEntry {
    pub surface: &'static str,
    pub status: CompatRouteStatus,
    pub compat_routes: &'static [&'static str],
    pub canonical_routes: &'static [&'static str],
    pub retention_reason: &'static str,
    pub exit_condition: &'static str,
}

pub const COMPAT_ROUTE_LEDGER: &[CompatRouteEntry] = &[
    CompatRouteEntry {
        surface: "agent_app",
        status: CompatRouteStatus::Deprecated,
        compat_routes: &["/api/agent/stream_query", "/api/agent/query"],
        canonical_routes: &[
            "/api/chats/{chatId}/console/submit",
            "/api/chats/{chatId}/console/live",
        ],
        retention_reason: "Old AgentApp clients receive an explicit deprecated 404 instead of falling through to an unknown-route response.",
        exit_condition: "Remove after telemetry or release notes confirm no AgentApp callers remain and no client depends on the explicit deprecated 404 shape.",
    },
];
