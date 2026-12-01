//! `HTrJv`: Flow's model catalog.
//!
//! Each family is `[display_name, [[usage_key, …], …], enabled, family_key, alias, _, [y, m, d]]`;
//! the date slot is present only on families Flow is retiring.

use serde::Serialize;
use serde_json::{Value, json};

use crate::{Envelope, RpcCall, WireError, jspb};

const RPC: &str = "HTrJv";

/// The catalog read (sent with empty arguments, as each project load does).
#[must_use]
pub fn model_catalog() -> RpcCall {
    RpcCall::from_root(RPC, json!([]))
}

/// A calendar date without a time zone, as Flow writes retirement dates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct CivilDate {
    /// Year.
    pub year: i32,
    /// Month, 1–12.
    pub month: u8,
    /// Day, 1–31.
    pub day: u8,
}

/// One model family as the catalog lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelFamily {
    /// Flow's family key (`macaron_cookie`, `veo_3_1_lite`, `beluga_display`, …).
    pub key: String,
    /// The menu name (`Omni 1.2 Flash`).
    pub display_name: String,
    /// Whether the family is enabled for the account.
    pub enabled: bool,
    /// When Flow retires the family, if it said so.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retires_on: Option<CivilDate>,
    /// The usage keys (wire keys) the family offers, with their prices.
    pub usages: Vec<Usage>,
}

/// One usage key and what it costs on each pricing tier.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    /// The wire key (`macaron_cookie_i2v_8s`, `BELUGA`, …).
    pub key: String,
    /// `(tier, credits)`; `None` credits: not offered on that tier.
    pub costs: Vec<(u8, Option<u64>)>,
    /// The clip length the key produces, for video keys.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub duration_s: Option<u32>,
}

impl Usage {
    /// The price on `tier`, or `None` when the key is not offered there.
    #[must_use]
    pub fn cost_on(&self, tier: u8) -> Option<u64> {
        self.costs
            .iter()
            .find(|(t, _)| *t == tier)
            .and_then(|(_, c)| *c)
    }

    /// Parse `[key, _, _, _, [[tier, [[null, credits]]], …], …, (16) duration, …]`.
    fn parse(entry: &Value) -> Option<Self> {
        let key = jspb::str_at(entry, &[0])?.to_owned();
        let costs =
            jspb::at(entry, &[4])
                .and_then(Value::as_array)
                .map_or_else(Vec::new, |tiers| {
                    tiers
                        .iter()
                        .filter_map(|t| {
                            let tier = u8::try_from(jspb::i64_at(t, &[0])?).ok()?;
                            Some((tier, jspb::at(t, &[1, 0, 1]).and_then(Value::as_u64)))
                        })
                        .collect()
                });
        let duration_s = jspb::i64_at(entry, &[16]).and_then(|d| u32::try_from(d).ok());
        Some(Self {
            key,
            costs,
            duration_s,
        })
    }
}

/// The usage named `key` in any family.
#[must_use]
pub fn find_usage<'a>(families: &'a [ModelFamily], key: &str) -> Option<&'a Usage> {
    families
        .iter()
        .flat_map(|f| f.usages.iter())
        .find(|u| u.key == key)
}

/// Every family in an `HTrJv` reply, in order.
///
/// # Errors
///
/// [`WireError::Drift`] when the reply has no frame or lists no family at all.
pub fn parse_model_catalog(envelope: &Envelope) -> Result<Vec<ModelFamily>, WireError> {
    let payload = envelope
        .payload(RPC)
        .ok_or_else(|| WireError::drift(RPC, "no reply frame"))?;
    let families = families(payload);
    if families.is_empty() {
        return Err(WireError::drift(RPC, "the catalog lists no model family"));
    }
    Ok(families)
}

fn families(payload: &Value) -> Vec<ModelFamily> {
    let mut found = Vec::new();
    walk(payload, &mut found);
    found
}

fn walk(node: &Value, found: &mut Vec<ModelFamily>) {
    let Some(items) = node.as_array() else { return };
    if let Some(family) = family(items) {
        found.push(family);
        return;
    }
    for child in items {
        walk(child, found);
    }
}

fn family(items: &[Value]) -> Option<ModelFamily> {
    let display_name = items.first()?.as_str()?;
    let key = items.get(3)?.as_str()?;
    let usages = items.get(1)?.as_array()?;
    jspb::str_at(usages.first()?, &[0])?;
    Some(ModelFamily {
        key: key.to_owned(),
        display_name: display_name.to_owned(),
        enabled: items.get(2).and_then(Value::as_bool).unwrap_or(false),
        retires_on: items.get(6).and_then(civil_date),
        usages: usages.iter().filter_map(Usage::parse).collect(),
    })
}

fn civil_date(slot: &Value) -> Option<CivilDate> {
    let parts = slot.as_array().filter(|p| p.len() == 3)?;
    let year = i32::try_from(parts.first()?.as_i64()?).ok()?;
    let month = u8::try_from(parts.get(1)?.as_i64()?)
        .ok()
        .filter(|m| (1..=12).contains(m))?;
    let day = u8::try_from(parts.get(2)?.as_i64()?)
        .ok()
        .filter(|d| (1..=31).contains(d))?;
    Some(CivilDate { year, month, day })
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::envelope::tests::envelope;

    #[test]
    fn test_should_parse_families_with_usages_and_retirement() {
        let payload = json!([[
            [
                "Omni 1.2 Flash",
                [["macaron_cookie_t2v_4s", 1], ["macaron_cookie_i2v_4s"]],
                true,
                "macaron_cookie",
                "omni"
            ],
            [
                "Veo 3.1 Fast",
                [["veo_3_1_t2v_fast"]],
                true,
                "veo_3_1_fast",
                "fast",
                null,
                [2026, 12, 5]
            ]
        ]]);
        let families =
            parse_model_catalog(&Envelope::parse(&envelope(&[(RPC, payload)]))).expect("parse");
        assert_eq!(families.len(), 2);
        let keys: Vec<_> = families[0].usages.iter().map(|u| u.key.as_str()).collect();
        assert_eq!(keys, ["macaron_cookie_t2v_4s", "macaron_cookie_i2v_4s"]);
        assert!(families[0].retires_on.is_none());
        assert_eq!(
            families[1].retires_on,
            Some(CivilDate {
                year: 2026,
                month: 12,
                day: 5
            })
        );
    }

    #[test]
    fn test_should_parse_the_live_catalog_recorded_2026_12_01() {
        let payload: Value =
            serde_json::from_str(include_str!("../../fixtures/htrjv-2026-12-01.json"))
                .expect("fixture");
        let all = families(&payload);
        let omni = all
            .iter()
            .find(|f| f.key == "macaron_cookie")
            .expect("Omni 1.2 Flash");
        assert_eq!(omni.display_name, "Omni 1.2 Flash");
        let i2v = find_usage(&all, "macaron_cookie_i2v_8s_360p").expect("i2v 360p key");
        assert_eq!((i2v.cost_on(3), i2v.duration_s), (Some(8), Some(8)));
        let price = |key: &str, tier: u8| find_usage(&all, key).and_then(|u| u.cost_on(tier));
        assert_eq!(price("macaron_cookie_t2v_8s", 1), Some(24));
        assert_eq!(price("macaron_cookie_t2v_15s", 1), None);
        assert_eq!(price("veo_3_1_i2v_lite", 3), Some(5));
        assert!(omni.usages.len() > 100);
        let veo_fast = all
            .iter()
            .find(|f| f.key == "veo_3_1_fast")
            .expect("Veo Fast");
        assert_eq!(
            veo_fast.retires_on,
            Some(CivilDate {
                year: 2026,
                month: 12,
                day: 5
            })
        );
        assert!(
            all.iter()
                .any(|f| f.key == "beluga_display" && f.usages.iter().any(|u| u.key == "BELUGA"))
        );
    }

    #[test]
    fn test_should_fail_on_catalog_without_families() {
        let env = Envelope::parse(&envelope(&[(RPC, json!([[1, 2]]))]));
        assert!(matches!(
            parse_model_catalog(&env),
            Err(WireError::Drift { .. })
        ));
    }
}
