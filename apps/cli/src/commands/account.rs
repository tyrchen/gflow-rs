//! `gf credits`, `gf models`.

use gf_core::Result;
use serde_json::json;

use super::{Context, with_flow};
use crate::output::table;

pub async fn credits(ctx: &Context<'_>) -> Result<()> {
    let credits = with_flow(ctx.flow().await?, async |flow| flow.credits().await).await?;
    ctx.out
        .ok(&credits, || format!("{} credits", credits.balance));
    Ok(())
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
