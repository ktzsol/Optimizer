use serde::{Deserialize, Serialize};
use specta::Type;

/// Error returned by fallible commands. With tauri-specta's `Throw` mode the UI receives
/// this as a rejected promise; framework errors (bad arguments, capability denials) arrive
/// as plain strings, so the UI must narrow before reading `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(tag = "kind", content = "message", rename_all = "camelCase")]
pub enum AppError {
    /// The operation needs administrator rights the process doesn't have.
    NotElevated(String),
    /// The request was understood but deliberately not carried out (read-only entry, stale
    /// scan, unexpected data format). Nothing was changed.
    Refused(String),
    /// The thing the request refers to no longer exists.
    NotFound(String),
    /// An OS API call failed.
    Os(String),
    /// Anything unexpected (panicked worker, poisoned lock, ...).
    Internal(String),
}

impl std::fmt::Display for AppError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotElevated(m) => write!(f, "not elevated: {m}"),
            Self::Refused(m) => write!(f, "refused: {m}"),
            Self::NotFound(m) => write!(f, "not found: {m}"),
            Self::Os(m) => write!(f, "os error: {m}"),
            Self::Internal(m) => write!(f, "internal error: {m}"),
        }
    }
}

impl std::error::Error for AppError {}
