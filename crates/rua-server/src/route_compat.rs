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

pub const COMPAT_ROUTE_LEDGER: &[CompatRouteEntry] = &[];
