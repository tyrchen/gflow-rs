//! `gf auth`.

use std::time::Duration;

use gf_core::{
    GfError, Result,
    chrome::{find_chrome, launch_for_login},
    flow::Flow,
    profile::ProfileName,
};
use serde_json::json;
use tokio::time::timeout;

use super::Context;
use crate::{cli::AuthCommand, output::table};

const DEFAULT_PROFILE: &str = "default";

pub async fn run(ctx: &Context<'_>, cmd: AuthCommand) -> Result<()> {
    match cmd {
        AuthCommand::Login { timeout } => login(ctx, Duration::from_secs(timeout)).await,
        AuthCommand::Status => status(ctx).await,
        AuthCommand::List => list(ctx).await,
        AuthCommand::Use { name } => {
            ctx.profiles.set_default(&name).await?;
            ctx.out.ok(&json!({ "default": name }), || {
                format!("default profile: {name}")
            });
            Ok(())
        }
        AuthCommand::Logout { yes } => logout(ctx, yes).await,
    }
}

async fn login(ctx: &Context<'_>, wait: Duration) -> Result<()> {
    let name = match &ctx.profile_arg {
        Some(name) => name.clone(),
        None => DEFAULT_PROFILE.parse::<ProfileName>()?,
    };
    let first = ctx.profiles.list().await?.is_empty();
    let profile = ctx.profiles.ensure(&name).await?;
    let chrome = find_chrome(ctx.config.chrome_path.as_deref()).await?;
    let mut child = launch_for_login(
        &chrome,
        &profile.chrome_dir(),
        &format!("{}/", flow_wire::ORIGIN),
        ctx.config.proxy.as_deref(),
    )?;
    ctx.out.note(&format!(
        "A Chrome window opened for profile {name:?}.\n  1. Sign in to Google and wait until \
         Google Flow loads.\n  2. Quit that Chrome ({}).\ngf then checks the session (waiting up \
         to {} min).",
        if cfg!(target_os = "macos") {
            "Cmd+Q"
        } else {
            "close its window"
        },
        wait.as_secs() / 60
    ));
    let Ok(status) = timeout(wait, child.wait()).await else {
        let _ = child.kill().await;
        return Err(GfError::Usage(format!(
            "the sign-in did not finish within {} s",
            wait.as_secs()
        )));
    };
    status.map_err(GfError::io("waiting for Chrome"))?;
    let flow = Flow::new(profile, ctx.config.clone(), ctx.layout.clone())?;
    let credits = super::with_flow(flow, async |flow| flow.verify_signed_in().await).await?;
    if first {
        ctx.profiles.set_default(&name).await?;
    }
    ctx.out
        .ok(&json!({ "profile": name, "credits": credits }), || {
            format!(
                "signed in as profile {name:?}; balance {} credits",
                credits.balance
            )
        });
    Ok(())
}

async fn status(ctx: &Context<'_>) -> Result<()> {
    let flow = ctx.flow().await?;
    let name = flow.profile().name.clone();
    let credits = super::with_flow(flow, async |flow| flow.credits().await).await?;
    ctx.out.ok(
        &json!({ "profile": name, "signedIn": true, "credits": credits }),
        || format!("profile {name:?}: signed in, {} credits", credits.balance),
    );
    Ok(())
}

async fn list(ctx: &Context<'_>) -> Result<()> {
    let names = ctx.profiles.list().await?;
    let default = ctx.profiles.default_name().await?;
    let rows: Vec<Vec<String>> = names
        .iter()
        .map(|n| {
            vec![
                if Some(n) == default.as_ref() {
                    "*".into()
                } else {
                    String::new()
                },
                n.to_string(),
            ]
        })
        .collect();
    ctx.out
        .ok(&json!({ "profiles": names, "default": default }), || {
            if rows.is_empty() {
                "no profiles: run `gf auth login`".into()
            } else {
                table(&["", "PROFILE"], &rows)
            }
        });
    Ok(())
}

async fn logout(ctx: &Context<'_>, yes: bool) -> Result<()> {
    let profile = ctx.profile().await?;
    if !yes {
        return Err(GfError::Usage(format!(
            "this deletes profile {:?} and its Google session; pass --yes to confirm",
            profile.name.as_str()
        )));
    }
    ctx.profiles.remove(&profile.name).await?;
    ctx.out.ok(&json!({ "removed": profile.name }), || {
        format!("removed profile {:?}", profile.name.as_str())
    });
    Ok(())
}
