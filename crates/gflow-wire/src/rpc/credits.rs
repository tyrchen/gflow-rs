//! `nzlxg`: the credit balance.

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Envelope, RpcCall, WireError, jspb};

const RPC: &str = "nzlxg";

/// The balance read.
#[must_use]
pub fn credits() -> RpcCall {
    RpcCall::from_root(RPC, json!([]))
}

/// The account's Flow credit balance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Credits {
    /// Credits left, as the account menu shows them.
    pub balance: u64,
    /// When the allowance refreshes, in Unix seconds, when Flow says.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refreshes_at: Option<i64>,
    /// The pricing tier (`1`–`3`) the model catalog's per-tier costs are keyed by, read from
    /// `[3]`: 1 on a 50-credit account without an AI plan (whose catalog prices no 11–15 s Omni
    /// clip), 3 on a 25,000-credit Ultra account.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier: Option<u8>,
}

impl Credits {
    /// Parse the `nzlxg` reply `[balance, _, int, int, _, balance, [refresh_ts]]`.
    ///
    /// At zero, JSPB omits the default-zero fields and `[0]`/`[5]` arrive as null; that reads
    /// as 0 only when the rest keeps its measured shape, so a truncated reply still fails.
    ///
    /// # Errors
    ///
    /// [`WireError::Drift`] when the frame is missing or its balance is not a non-negative
    /// integer.
    pub fn from_envelope(envelope: &Envelope) -> Result<Self, WireError> {
        let payload = envelope
            .payload(RPC)
            .ok_or_else(|| WireError::drift(RPC, "no reply frame"))?;
        Self::from_payload(payload)
    }

    fn from_payload(payload: &Value) -> Result<Self, WireError> {
        let items = payload.as_array().map_or(&[][..], Vec::as_slice);
        let balance = match items.first() {
            Some(Value::Number(n)) => n.as_u64(),
            Some(Value::Null) if is_zero_balance_frame(items) => Some(0),
            _ => None,
        }
        .ok_or_else(|| WireError::drift(RPC, "[0] is not a non-negative integer balance"))?;
        let tier = jspb::i64_at(payload, &[3])
            .and_then(|t| u8::try_from(t).ok())
            .filter(|t| (1..=3).contains(t));
        Ok(Self {
            balance,
            refreshes_at: jspb::i64_at(payload, &[6, 0]),
            tier,
        })
    }
}

fn is_zero_balance_frame(items: &[Value]) -> bool {
    let int = |i: usize| items.get(i).is_some_and(|v| v.as_i64().is_some());
    items.len() >= 7
        && items.get(5).is_some_and(Value::is_null)
        && items
            .get(1)
            .is_some_and(|v| v.is_null() || v.as_i64().is_some())
        && int(2)
        && int(3)
        && items.get(6).is_some_and(Value::is_array)
}

#[cfg(test)]
mod tests {
    use rstest::rstest;
    use serde_json::json;

    use super::*;

    #[rstest]
    #[case(json!([50, 3, 8, 1, null, 50, [1_764_000_000]]), 50, Some(1_764_000_000))]
    #[case(json!([25050, 2, 3, 3, null, 25050, [1_798_492_266, 841_000_000]]), 25050, Some(1_798_492_266))]
    #[case(json!([null, 1, 2, 2, null, null, [1_764_000_000]]), 0, Some(1_764_000_000))]
    #[case(json!([null, null, 2, 2, null, null, []]), 0, None)]
    fn test_should_parse_balance(
        #[case] payload: Value,
        #[case] balance: u64,
        #[case] refresh: Option<i64>,
    ) {
        let c = Credits::from_payload(&payload).expect("parse");
        assert_eq!((c.balance, c.refreshes_at), (balance, refresh));
    }

    #[test]
    fn test_should_read_tier() {
        let tier = |p: Value| Credits::from_payload(&p).expect("parse").tier;
        assert_eq!(tier(json!([25050, 2, 3, 3, null, 25050, []])), Some(3));
        assert_eq!(tier(json!([50, 3, 8, 1, null, 50, []])), Some(1));
        assert_eq!(tier(json!([50, 3, 8, 9, null, 50, []])), None);
    }

    #[rstest]
    #[case(json!([]))]
    #[case(json!([null]))]
    #[case(json!([-1, 3, 8, 1, null, 50, []]))]
    #[case(json!(["50"]))]
    fn test_should_reject_malformed_balance(#[case] payload: Value) {
        assert!(matches!(
            Credits::from_payload(&payload),
            Err(WireError::Drift { .. })
        ));
    }
}
