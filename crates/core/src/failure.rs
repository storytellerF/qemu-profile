//! Stable operation categories for clients. Preserve underlying OS errors in
//! the diagnostic chain and avoid deriving codes by matching display text.
use std::fmt;

#[derive(Debug)]
pub enum Failure {
    LaunchChanged,
    RevisionChanged,
    LeaseRetained,
    ScopeDenied,
    ShutdownPending,
    PortUnavailable(u16),
}

impl Failure {
    pub fn code(err: &anyhow::Error) -> &'static str {
        if matches!(
            err.downcast_ref::<std::fs::TryLockError>(),
            Some(std::fs::TryLockError::WouldBlock)
        ) {
            return "operation_in_progress";
        }
        match err.downcast_ref::<Self>() {
            Some(Self::LaunchChanged) => "launch_changed",
            Some(Self::RevisionChanged) => "revision_changed",
            Some(Self::LeaseRetained) => "lease_retained",
            Some(Self::ScopeDenied) => "scope_denied",
            Some(Self::ShutdownPending) => "shutdown_pending",
            Some(Self::PortUnavailable(_)) => "port_unavailable",
            None => "operation_failed",
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::LaunchChanged => "Requested launch is no longer current",
            Self::RevisionChanged => "Profile changed. Refresh before continuing",
            Self::LeaseRetained => "Active or retained lease. Check status before recovery",
            Self::ScopeDenied => "Dedicated guest requires matching operator scope",
            Self::ShutdownPending => "Shutdown still pending. No automatic escalation",
            Self::PortUnavailable(port) => return write!(f, "Loopback port {port} is unavailable"),
        })
    }
}

impl std::error::Error for Failure {}
