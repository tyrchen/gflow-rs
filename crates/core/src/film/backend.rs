//! What the film pipeline needs from Flow, as a trait: [`crate::flow::Flow`] in production, a
//! scripted fake in tests (the clip state machine's billing guarantees are tested against it).

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use gflow_wire::{
    MediaId, ProjectId, WorkflowId,
    rpc::{
        Credits, ImageRecord, ImageRequest, ModelFamily, ProjectSummary, VideoAspect, VideoStart,
    },
};

use crate::{
    Result,
    config::Config,
    flow::{Flow, Settlement, VideoJob},
    lyria::MusicModel,
    video::VideoSpec,
};

/// The Flow operations a film run uses. Each has [`Flow`]'s contract (billing rules included).
#[allow(
    async_fn_in_trait,
    reason = "used only as a generic bound inside this workspace; no Send bound is needed"
)]
pub trait FilmBackend {
    /// The configuration in use.
    fn config(&self) -> &Config;
    /// See [`Flow::credits`].
    async fn credits(&mut self) -> Result<Credits>;
    /// See [`Flow::model_catalog`].
    async fn model_catalog(&mut self) -> Result<Vec<ModelFamily>>;
    /// See [`Flow::create_project`].
    async fn create_project(&mut self, title: &str) -> Result<ProjectSummary>;
    /// See [`Flow::upload_image`].
    async fn upload_image(&mut self, project: &ProjectId, path: &Path) -> Result<MediaId>;
    /// See [`Flow::generate_images`].
    async fn generate_images(
        &mut self,
        project: &ProjectId,
        request: &ImageRequest,
    ) -> Result<Vec<ImageRecord>>;
    /// See [`Flow::save_image`].
    async fn save_image(&self, image: &ImageRecord, dir: &Path) -> Result<PathBuf>;
    /// See [`Flow::submit_video`].
    async fn submit_video(
        &mut self,
        project: &ProjectId,
        prompt: &str,
        spec: &VideoSpec,
        start: Option<VideoStart>,
        max_credits: u64,
    ) -> Result<VideoJob>;
    /// See [`Flow::finish_video`].
    async fn finish_video(&mut self, job: &VideoJob, timeout: Duration) -> Result<Settlement>;
    /// See [`Flow::download_video`].
    async fn download_video(
        &mut self,
        project: &ProjectId,
        record_id: &str,
        dir: &Path,
    ) -> Result<PathBuf>;
    /// See [`Flow::upscale_1080p`].
    async fn upscale_1080p(
        &mut self,
        project: &ProjectId,
        workflow: &WorkflowId,
        aspect: VideoAspect,
    ) -> Result<VideoJob>;
    /// See [`Flow::compose_music`].
    async fn compose_music(&mut self, model: MusicModel, prompt: &str) -> Result<Vec<u8>>;
}

impl FilmBackend for Flow {
    fn config(&self) -> &Config {
        Self::config(self)
    }

    async fn credits(&mut self) -> Result<Credits> {
        Self::credits(self).await
    }

    async fn model_catalog(&mut self) -> Result<Vec<ModelFamily>> {
        Self::model_catalog(self).await
    }

    async fn create_project(&mut self, title: &str) -> Result<ProjectSummary> {
        Self::create_project(self, title).await
    }

    async fn upload_image(&mut self, project: &ProjectId, path: &Path) -> Result<MediaId> {
        Self::upload_image(self, project, path).await
    }

    async fn generate_images(
        &mut self,
        project: &ProjectId,
        request: &ImageRequest,
    ) -> Result<Vec<ImageRecord>> {
        Self::generate_images(self, project, request).await
    }

    async fn save_image(&self, image: &ImageRecord, dir: &Path) -> Result<PathBuf> {
        Self::save_image(self, image, dir).await
    }

    async fn submit_video(
        &mut self,
        project: &ProjectId,
        prompt: &str,
        spec: &VideoSpec,
        start: Option<VideoStart>,
        max_credits: u64,
    ) -> Result<VideoJob> {
        Self::submit_video(self, project, prompt, spec, start, max_credits).await
    }

    async fn finish_video(&mut self, job: &VideoJob, timeout: Duration) -> Result<Settlement> {
        Self::finish_video(self, job, timeout).await
    }

    async fn download_video(
        &mut self,
        project: &ProjectId,
        record_id: &str,
        dir: &Path,
    ) -> Result<PathBuf> {
        Self::download_video(self, project, record_id, dir).await
    }

    async fn upscale_1080p(
        &mut self,
        project: &ProjectId,
        workflow: &WorkflowId,
        aspect: VideoAspect,
    ) -> Result<VideoJob> {
        Self::upscale_1080p(self, project, workflow, aspect).await
    }

    async fn compose_music(&mut self, model: MusicModel, prompt: &str) -> Result<Vec<u8>> {
        Self::compose_music(self, model, prompt).await
    }
}
