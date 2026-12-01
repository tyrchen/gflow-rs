//! `gf`: make videos with your Google Flow credits from the terminal.

#![forbid(unsafe_code)]

mod cli;
mod commands;
mod output;

use std::{process::ExitCode, time::Duration};

use clap::Parser;
use gflow_core::GfError;
use tracing_subscriber::EnvFilter;

use crate::{cli::Cli, commands::Exit, output::Output};

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => return usage_failure(&e),
    };
    let filter = match cli.verbose {
        0 => "warn",
        1 => "info,gflow_core=info",
        _ => "debug,gflow_core=debug,hyper=info,rustls=info",
    };
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(filter)),
        )
        .with_writer(std::io::stderr)
        .with_target(false)
        .init();
    let output = Output::new(cli.json);
    let runtime = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime,
        Err(e) => {
            output.fail(&GfError::io("starting the async runtime")(e));
            return ExitCode::from(1);
        }
    };
    let outcome = runtime.block_on(async {
        tokio::select! {
            outcome = commands::run(cli, &output) => outcome,
            () = interrupted() => Err(Exit::Failed(GfError::Interrupted)),
        }
    });
    // Dropping the runtime cancels every task; Chrome processes are killed with their handles.
    runtime.shutdown_timeout(Duration::from_secs(5));
    match outcome {
        Ok(()) => ExitCode::SUCCESS,
        Err(Exit::Failed(e)) => {
            output.fail(&e);
            ExitCode::from(e.exit_code())
        }
        Err(Exit::Reported(e)) => ExitCode::from(e.exit_code()),
    }
}

/// Clap's own output for help and version; a usage failure otherwise, as JSON when `--json` is
/// on the command line.
fn usage_failure(e: &clap::Error) -> ExitCode {
    use clap::error::ErrorKind;
    if matches!(
        e.kind(),
        ErrorKind::DisplayHelp
            | ErrorKind::DisplayVersion
            | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
    ) || !std::env::args().any(|a| a == "--json")
    {
        let _ = e.print();
        return ExitCode::from(u8::try_from(e.exit_code()).unwrap_or(2));
    }
    let message = e.render().to_string();
    let message = message
        .lines()
        .next()
        .unwrap_or("invalid arguments")
        .trim_start_matches("error: ")
        .to_owned();
    Output::new(true).fail(&GfError::Usage(message));
    ExitCode::from(2)
}

/// Ctrl-C, or SIGTERM on Unix.
async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
