//! `gf credits`, `gf models`.

use gflow_core::{Result, ledger::Ledger};
use serde_json::json;

use super::{Context, with_flow};
use crate::output::table;

pub async fn credits(ctx: &Context<'_>) -> Result<()> {
    let credits = with_flow(ctx.flow().await?, async |flow| flow.credits().await).await?;
    ctx.out
        .ok(&credits, || format!("{} credits", credits.balance));
    Ok(())
}

pub async fn ledger(ctx: &Context<'_>, lines: usize) -> Result<()> {
    let ledger = Ledger::new(ctx.layout.ledger_file());
    let entries = ledger.tail(lines).await?;
    let rows: Vec<Vec<String>> = entries
        .iter()
        .map(|e| {
            vec![
                utc(e.at),
                format!("{:?}", e.event).to_lowercase(),
                e.wire_key.clone(),
                e.estimate.to_string(),
                e.charged.map_or_else(String::new, |c| c.to_string()),
                e.record_id.clone().unwrap_or_default(),
                e.note.clone().unwrap_or_default(),
            ]
        })
        .collect();
    ctx.out.ok(
        &json!({ "file": ledger.path(), "entries": entries }),
        || {
            if rows.is_empty() {
                "the ledger is empty".into()
            } else {
                table(
                    &[
                        "AT (UTC)", "EVENT", "KEY", "EST", "CHARGED", "RECORD", "NOTE",
                    ],
                    &rows,
                )
            }
        },
    );
    Ok(())
}

/// `YYYY-MM-DD HH:MM` (UTC) for Unix seconds (Howard Hinnant's civil-from-days).
fn utc(secs: u64) -> String {
    let days = i64::try_from(secs / 86_400).unwrap_or_default();
    let rem = secs % 86_400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

pub async fn models(ctx: &Context<'_>) -> Result<()> {
    let families = with_flow(ctx.flow().await?, async |flow| flow.model_catalog().await).await?;
    let rows: Vec<Vec<String>> = families
        .iter()
        .map(|f| {
            vec![
                f.key.clone(),
                f.display_name.clone(),
                if f.enabled { "yes" } else { "no" }.into(),
                f.retires_on.map_or_else(String::new, |d| {
                    format!("{}-{:02}-{:02}", d.year, d.month, d.day)
                }),
                f.usages.len().to_string(),
            ]
        })
        .collect();
    ctx.out.ok(&json!({ "families": families }), || {
        table(&["FAMILY", "NAME", "ENABLED", "RETIRES", "KEYS"], &rows)
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::utc;

    #[test]
    fn test_should_format_utc_timestamps() {
        assert_eq!(utc(0), "1970-01-01 00:00");
        assert_eq!(utc(1_796_101_884), "2026-12-01 05:11");
        assert_eq!(utc(951_782_400), "2000-02-29 00:00");
    }
}
