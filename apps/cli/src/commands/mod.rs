//! Command implementations.

mod account;
mod auth;
mod dev;
mod film;
mod image;
mod project;
mod video;

use gflow_core::{
    GfError, Result,
    config::Config,
    flow::Flow,
    paths::Layout,
    profile::{Profile, ProfileName, Profiles},
};
use gflow_wire::ProjectId;

use crate::{
    cli::{Cli, Command},
    output::Output,
};

/// The title of the project gf uses when none is given.
const DEFAULT_PROJECT_TITLE: &str = "gf";

/// What every command needs.
pub struct Context<'a> {
    pub layout: Layout,
    pub config: Config,
    pub profiles: Profiles,
    pub profile_arg: Option<ProfileName>,
    pub out: &'a Output,
}

impl Context<'_> {
    pub async fn profile(&self) -> Result<Profile> {
        self.profiles.resolve(self.profile_arg.as_ref()).await
    }

    pub async fn flow(&self) -> Result<Flow> {
        Flow::new(
            self.profile().await?,
            self.config.clone(),
            self.layout.clone(),
        )
    }
}

/// How a command failed.
#[derive(Debug)]
pub enum Exit {
    /// Not reported yet.
    Failed(GfError),
    /// Already reported, with what was done before it (`Output::fail_with`).
    Reported(GfError),
}

impl From<GfError> for Exit {
    fn from(e: GfError) -> Self {
        Self::Failed(e)
    }
}

pub async fn run(cli: Cli, out: &Output) -> Result<(), Exit> {
    let layout = Layout::from_env()?;
    let config = Config::load(&layout)?;
    let ctx = Context {
        profiles: Profiles::new(layout.clone()),
        layout,
        config,
        profile_arg: cli.profile,
        out,
    };
    let outcome = match cli.command {
        Command::Film(cmd) => return film::run(&ctx, cmd).await,
        Command::Auth(cmd) => auth::run(&ctx, cmd).await,
        Command::Credits => account::credits(&ctx).await,
        Command::Models => account::models(&ctx).await,
        Command::Project(cmd) => project::run(&ctx, cmd).await,
        Command::Upload(args) => image::upload(&ctx, args).await,
        Command::Image(cmd) => image::run(&ctx, cmd).await,
        Command::Video(cmd) => video::run(&ctx, cmd).await,
        Command::Qa { path, out } => film::qa(&ctx, &path, out).await,
        Command::Ledger { lines } => account::ledger(&ctx, usize::from(lines)).await,
        Command::Dev(cmd) => dev::run(&ctx, cmd).await,
    };
    outcome.map_err(Exit::from)
}

/// Run `op` on a connection and always stop its browser afterwards.
pub async fn with_flow<T>(flow: Flow, op: impl AsyncFnOnce(&mut Flow) -> Result<T>) -> Result<T> {
    let mut flow = flow;
    let result = op(&mut flow).await;
    flow.close().await;
    result
}

/// `explicit`, else the newest project titled "gf", created when missing.
pub async fn resolve_project(
    flow: &mut Flow,
    explicit: Option<ProjectId>,
    out: &Output,
) -> Result<ProjectId> {
    if let Some(id) = explicit {
        return Ok(id);
    }
    let projects = flow.list_projects().await?;
    if let Some(found) = projects
        .into_iter()
        .find(|p| p.title == DEFAULT_PROJECT_TITLE)
    {
        return Ok(found.id);
    }
    let created = flow.create_project(DEFAULT_PROJECT_TITLE).await?;
    out.note(&format!(
        "created project {:?} ({})",
        created.title, created.id
    ));
    Ok(created.id)
}
