use serde::{Deserialize, Serialize};
use specta::Type;

/// A plain-language statement of what an option weakens or risks. Informational only; never blocks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct TradeoffHint {
    pub text: String,
}
