use crate::{Batch, BatchStatus, Job, JobStatus, Project, RenderKind, Result};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    fs::{File, TryLockError},
    io::Read,
    path::PathBuf,
    time::Instant,
};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ExportStage {
    Preparing,
    LoadingModel,
    Inference,
    Compositing,
    Encoding,
    Publishing,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, JsonSchema)]
pub struct ExportProgress {
    pub job_id: Uuid,
    pub attempt: u32,
    pub photo_id: Uuid,
    pub batch_id: Option<Uuid>,
    pub photo_index: usize,
    pub photo_count: usize,
    pub stage: ExportStage,
    pub completed_tiles: Option<u32>,
    pub total_tiles: Option<u32>,
    pub elapsed_ms: u64,
    pub updated_at: i64,
}

#[derive(Default)]
pub(crate) struct Progress {
    pub(crate) photo_observer: Option<fn(usize, usize, &crate::BatchPhoto)>,
    observer: Option<fn(&ExportProgress)>,
    pub(crate) json_profiles: bool,
    snapshot: Cell<Option<File>>,
    pub(crate) batch: Option<(Uuid, usize, usize)>,
    active: Cell<Option<(Instant, ExportProgress)>>,
}

fn snapshot_path(job: Uuid, attempt: u32) -> PathBuf {
    PathBuf::from("progress-v1").join(format!("{job}-{attempt}.json"))
}

impl Project {
    pub fn set_progress_observer(&mut self, observer: fn(&ExportProgress)) {
        self.progress.observer = Some(observer);
    }

    pub fn set_batch_photo_observer(&mut self, observer: fn(usize, usize, &crate::BatchPhoto)) {
        self.progress.photo_observer = Some(observer);
    }

    pub fn set_json_render_profiles(&mut self, enabled: bool) {
        self.progress.json_profiles = enabled;
    }

    pub(crate) fn begin_progress(&self, job: &Job) {
        let RenderKind::Single { target, .. } = &job.plan.kind else {
            return;
        };
        let (batch_id, photo_index, photo_count) = self
            .progress
            .batch
            .map_or((None, 1, 1), |(id, i, n)| (Some(id), i, n));
        self.progress.active.set(Some((
            Instant::now(),
            ExportProgress {
                job_id: job.id,
                attempt: job.attempt,
                photo_id: target.photo_id,
                batch_id,
                photo_index,
                photo_count,
                stage: ExportStage::Preparing,
                completed_tiles: None,
                total_tiles: None,
                elapsed_ms: 0,
                updated_at: 0,
            },
        )));
        self.report_progress(ExportStage::Preparing, None);
    }

    pub(crate) fn end_progress(&self) {
        self.progress.snapshot.take();
        if let Some((_, p)) = self.progress.active.take() {
            let path = self.cache_root().join(snapshot_path(p.job_id, p.attempt));
            if crate::cache::prepare(path.parent().unwrap()).is_ok() {
                let _ = std::fs::remove_file(path);
            }
        }
    }

    pub(crate) fn report_progress(&self, stage: ExportStage, tiles: Option<(u32, u32)>) {
        let Some((start, mut p)) = self.progress.active.get() else {
            return;
        };
        let elapsed = start.elapsed().as_millis() as u64;
        if p.updated_at != 0
            && stage == p.stage
            && tiles == p.completed_tiles.zip(p.total_tiles)
            && elapsed - p.elapsed_ms < 5000
        {
            return;
        }
        p.stage = stage;
        (p.completed_tiles, p.total_tiles) = tiles.unzip();
        p.elapsed_ms = elapsed;
        p.updated_at = crate::project::now();
        self.progress.active.set(Some((start, p)));
        if let Some(observer) = self.progress.observer {
            observer(&p);
        }
        let _ = self.save_progress(&p);
    }

    fn save_progress(&self, p: &ExportProgress) -> Result<()> {
        let path = self.cache_root().join(snapshot_path(p.job_id, p.attempt));
        let dir = path.parent().unwrap();
        crate::cache::prepare(dir)?;
        let mut file = crate::storage::staging_file(dir)?;
        serde_json::to_writer(file.as_file_mut(), p)?;
        file.as_file().try_lock().map_err(std::io::Error::from)?;
        let published = file.persist(path).map_err(|e| e.error)?;
        self.progress.snapshot.set(Some(published));
        Ok(())
    }

    pub fn job_progress(&self, job: &Job) -> Option<ExportProgress> {
        if !matches!(job.status, JobStatus::Running | JobStatus::Prepared) {
            return None;
        }
        let path = snapshot_path(job.id, job.attempt);
        let file = (0..2).find_map(|_| {
            let file = crate::assets::open_regular(&self.cache_root(), &path).ok()?;
            matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock)).then_some(file)
        })?;
        let p: ExportProgress = serde_json::from_reader(file.take(2048)).ok()?;
        let RenderKind::Single { target, .. } = &job.plan.kind else {
            return None;
        };
        (p.job_id == job.id && p.attempt == job.attempt && target.photo_id == p.photo_id)
            .then_some(p)
    }

    pub fn batch_progress(&self, batch: &Batch) -> Option<ExportProgress> {
        if batch.status != BatchStatus::Running {
            return None;
        }
        for item in batch
            .photos
            .iter()
            .filter(|item| item.status == BatchStatus::Running)
        {
            for index in 0..item.outputs.len() {
                let key = crate::batch::output_request(batch.id, item.photo, index);
                if let Some(p) = self.output_progress(&key)
                    && p.batch_id == Some(batch.id)
                    && p.photo_id == item.photo
                {
                    return Some(p);
                }
            }
        }
        None
    }

    fn output_progress(&self, key: &str) -> Option<ExportProgress> {
        let raw: String = self
            .db
            .query_row("SELECT response FROM requests WHERE id=?1", [key], |row| {
                row.get(0)
            })
            .ok()?;
        let job = self.job(serde_json::from_str(&raw).ok()?).ok()?;
        self.job_progress(&job)
    }
}
