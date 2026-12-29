use std::{
    borrow::Cow,
    fs::{self, OpenOptions},
    io::{self, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params};
use uuid::Uuid;

use crate::{
    color::Raster,
    pipeline::check_size,
    project::{
        hash_path, now, path_text, receipt, revision_in, save_receipt, signature, sync_dir,
        validate_page,
    },
    *,
};

pub fn doctor() -> Diagnostics {
    Diagnostics {
        platform: format!("{}-{}", std::env::consts::ARCH, std::env::consts::OS),
        sqlite: rusqlite::version().into(),
        little_cms: lcms2::version().to_string(),
        render_threads: rayon::current_num_threads(),
        libheif: heif::version(),
        rawtherapee_path: raw::backend().ok(),
        cache_budget_mib: resource::cache_limit()
            .ok()
            .flatten()
            .map(|bytes| bytes / 1024 / 1024),
        memory_budget_mib: resource::budget().ok().map(|bytes| bytes / 1024 / 1024),
        review_cache_budget_mib: resource::review_cache_limit()
            .ok()
            .map(|bytes| bytes / 1024 / 1024),
        inspection_budget_mib: resource::inspection_limit()
            .ok()
            .map(|bytes| bytes / 1024 / 1024),
        stage_budget_mib: resource::stage_limit()
            .ok()
            .flatten()
            .map(|bytes| bytes / 1024 / 1024),
    }
}

fn error(code: ErrorCode, text: impl Into<String>) -> Error {
    Error::new(code, text)
}

fn job_in(db: &Connection, id: Uuid) -> Result<Job> {
    let record: String = db
        .query_row(
            "SELECT record FROM jobs WHERE id = ?1",
            [id.to_string()],
            |row| row.get(0),
        )
        .optional()?
        .ok_or_else(|| error(ErrorCode::NotFound, format!("job {id} was not found")))?;
    Ok(serde_json::from_str(&record)?)
}

fn store_job(db: &Connection, job: &Job) -> Result<()> {
    db.execute(
        "UPDATE jobs SET record = ?1 WHERE id = ?2",
        params![serde_json::to_string(job)?, job.id.to_string()],
    )?;
    Ok(())
}

fn staging(job: &Job) -> PathBuf {
    job.plan
        .path
        .with_file_name(format!(".openretouch-{}-{}.part", job.id, job.attempt))
}

fn failed_job(job: &Job) -> Error {
    let failure = job.error.clone().unwrap_or_else(|| {
        error(
            ErrorCode::JobConflict,
            format!(
                "job {} is {:?}; use jobs retry if interrupted",
                job.id, job.status
            ),
        )
    });
    with_job(failure, job.id)
}

fn with_job(mut failure: Error, id: Uuid) -> Error {
    failure.job_id = Some(id);
    failure
}

fn verify_artifact(job: &Job) -> Result<()> {
    let artifact = job.artifact.as_ref().ok_or_else(|| {
        error(
            ErrorCode::Internal,
            "succeeded job is missing artifact metadata",
        )
    })?;
    if !artifact
        .path
        .symlink_metadata()
        .is_ok_and(|entry| entry.is_file())
        || hash_path(&artifact.path).ok().as_ref() != Some(&artifact.blake3)
    {
        return Err(error(
            ErrorCode::SourceModified,
            format!(
                "job {} output {} is missing or changed",
                job.id,
                artifact.path.display()
            ),
        ));
    }
    Ok(())
}

fn replay_job(job: Job) -> Result<Job> {
    if !matches!(job.status, JobStatus::Succeeded) {
        return Err(failed_job(&job));
    }
    verify_artifact(&job)?;
    Ok(job)
}

#[derive(Clone, Copy)]
pub(crate) struct RenderExecution {
    job: Uuid,
    attempt: u32,
    budget: u64,
    retained: u64,
    pub(crate) preview_filter: Option<PreviewFilter>,
    next_poll: Instant,
}

struct CheckedOutput<'a> {
    project: &'a Project,
    file: &'a mut std::fs::File,
}

impl Write for CheckedOutput<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.project
            .check_render_cancellation()
            .map_err(io::Error::other)?;
        self.file.write(buffer)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.project
            .check_render_cancellation()
            .map_err(io::Error::other)?;
        self.file.flush()
    }
}

impl Seek for CheckedOutput<'_> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.file.seek(position)
    }
}

#[derive(Default)]
pub(crate) struct BatchRaster(Option<(Raster, Mapping)>);

impl Project {
    pub(crate) fn check_render_cancellation(&self) -> Result<()> {
        let Some(mut execution) = self.render_execution.get() else {
            return Ok(());
        };
        let now = Instant::now();
        if now < execution.next_poll {
            return Ok(());
        }
        self.refresh()?;
        let job = job_in(&self.db, execution.job)?;
        if job.attempt != execution.attempt || !matches!(job.status, JobStatus::Running) {
            return Err(error(
                ErrorCode::Canceled,
                format!("job {} is no longer running", job.id),
            ));
        }
        execution.next_poll = now + Duration::from_millis(50);
        self.render_execution.set(Some(execution));
        Ok(())
    }

    pub(crate) fn check_render_bytes(&self, bytes: u64) -> Result<()> {
        match self.render_execution.get() {
            Some(execution) => {
                let required = bytes.saturating_add(execution.retained);
                let mask = self
                    .render_mask
                    .borrow()
                    .as_ref()
                    .map_or(0, |mask| mask.bytes());
                if required.saturating_add(mask) > execution.budget {
                    self.render_mask.take();
                }
                resource::check_budget(required, execution.budget)
            }
            None => resource::check_bytes(bytes),
        }
    }

    pub(crate) fn check_render_pixels(
        &self,
        width: u32,
        height: u32,
        bytes_per_pixel: u64,
    ) -> Result<()> {
        self.check_render_bytes(
            (u64::from(width) * u64::from(height)).saturating_mul(bytes_per_pixel),
        )
    }

    pub(crate) fn with_retained_raster<T>(
        &self,
        raster: &Raster,
        operation: impl FnOnce() -> Result<T>,
    ) -> Result<T> {
        let bytes = raster.pixels.len() as u64 * 16;
        self.check_render_bytes(bytes)?;
        let Some(mut execution) = self.render_execution.get() else {
            return operation();
        };
        let retained = execution.retained;
        execution.retained += bytes;
        self.render_execution.set(Some(execution));
        let result = operation();
        let mut execution = self.render_execution.get().expect("active render");
        execution.retained = retained;
        self.render_execution.set(Some(execution));
        result
    }

    fn plan(&self, request: &RenderRequest) -> Result<RenderPlan> {
        let check_edge = |edge: u32| check_size(edge, 1);
        let kind = match &request.input {
            RenderInput::Single {
                photo,
                selection,
                roi,
                max_edge,
            } => {
                if let Some(edge) = max_edge {
                    check_edge(*edge)?;
                }
                if roi.is_some() && max_edge.is_some() {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "ROI is native resolution; omit max edge",
                    ));
                }
                RenderKind::Single {
                    target: self.target(photo, selection)?,
                    roi: *roi,
                    max_edge: *max_edge,
                }
            }
            RenderInput::OperationComparison {
                photo,
                selection,
                operation,
                max_edge,
                roi,
            } => {
                check_edge(*max_edge)?;
                let after = self.target(photo, selection)?;
                let revision = revision_in(&self.db, after.photo_id, after.revision_id)?;
                if !revision
                    .graph
                    .operations
                    .iter()
                    .any(|op| op.id == *operation)
                {
                    return Err(error(
                        ErrorCode::NotFound,
                        format!("operation {operation} was not found"),
                    ));
                }
                RenderKind::Compare {
                    before: RenderTarget {
                        bypass_operation: Some(*operation),
                        ..after.clone()
                    },
                    after,
                    max_edge: *max_edge,
                    roi: *roi,
                }
            }
            RenderInput::Clipping {
                photo,
                selection,
                max_edge,
            } => {
                check_edge(*max_edge)?;
                RenderKind::Clipping {
                    target: self.target(photo, selection)?,
                    max_edge: *max_edge,
                }
            }
            RenderInput::Compare {
                photo,
                before,
                after,
                max_edge,
                roi,
            } => {
                check_edge(*max_edge)?;
                RenderKind::Compare {
                    before: self.target(photo, before)?,
                    after: self.target(photo, after)?,
                    max_edge: *max_edge,
                    roi: *roi,
                }
            }
            RenderInput::FlyawayEvidence { set, roi } => {
                let saved = self.flyaways(*set)?;
                RenderKind::FlyawayEvidence {
                    set: *set,
                    version: saved.version,
                    target: RenderTarget {
                        photo_id: saved.photo_id,
                        revision_id: saved.revision_id,
                        bypass_operation: None,
                    },
                    candidates: saved.candidates,
                    roi: roi.or(saved.parameters.roi),
                }
            }
            RenderInput::BlemishEvidence { set, roi } => {
                let snapshot = self.blemishes(*set)?;
                RenderKind::BlemishEvidence {
                    set: *set,
                    version: snapshot.version,
                    target: RenderTarget {
                        photo_id: snapshot.photo_id,
                        revision_id: snapshot.revision_id,
                        bypass_operation: None,
                    },
                    spots: snapshot.candidates,
                    roi: roi.or(snapshot.parameters.roi),
                }
            }
            RenderInput::RetouchEvidence {
                photo,
                selection,
                operation,
                view,
                roi,
            } => {
                let target = self.target(photo, selection)?;
                let revision = revision_in(&self.db, target.photo_id, target.revision_id)?;
                if !revision.graph.operations.iter().any(|op| {
                    op.id == *operation && matches!(op.adjustment, Adjustment::Retouch { .. })
                }) {
                    return Err(error(
                        ErrorCode::NotFound,
                        format!("retouch operation {operation} was not found"),
                    ));
                }
                if request.format == OutputFormat::Jpeg
                    && matches!(view, RetouchView::DodgeProposal | RetouchView::BurnProposal)
                {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "dodge and burn proposals require PNG or TIFF to preserve mask alpha",
                    ));
                }
                RenderKind::RetouchEvidence {
                    target,
                    operation: *operation,
                    view: *view,
                    roi: *roi,
                }
            }
            RenderInput::MaskEvidence {
                mask,
                roi,
                transparent,
                boundary,
            } => {
                crate::selection::mask_in(&self.db, *mask)?;
                if *transparent && request.format == OutputFormat::Jpeg {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "transparent mask evidence requires PNG or TIFF",
                    ));
                }
                RenderKind::MaskEvidence {
                    mask: *mask,
                    roi: *roi,
                    transparent: *transparent,
                    boundary: *boundary,
                }
            }
            RenderInput::EffectiveMask {
                photo,
                selection,
                operation,
                roi,
                transparent,
            } => {
                if *transparent && request.format == OutputFormat::Jpeg {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "transparent mask evidence requires PNG or TIFF",
                    ));
                }
                RenderKind::EffectiveMask {
                    target: self.target(photo, selection)?,
                    operation: *operation,
                    roi: *roi,
                    transparent: *transparent,
                }
            }
            RenderInput::SubjectEvidence {
                analysis,
                roi,
                max_edge,
                semantic,
            } => {
                crate::vision::analysis_in(&self.db, *analysis)?;
                if roi.is_some() && max_edge.is_some() {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "ROI is native resolution; omit max edge",
                    ));
                }
                if let Some(edge) = max_edge {
                    check_edge(*edge)?;
                }
                RenderKind::SubjectEvidence {
                    analysis: *analysis,
                    roi: *roi,
                    max_edge: *max_edge,
                    semantic: *semantic,
                }
            }
            RenderInput::MaskContact {
                masks,
                columns,
                cell,
            } => {
                if !(1..=48).contains(&masks.len())
                    || !(1..=12).contains(columns)
                    || !(128..=640).contains(cell)
                {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "mask contact requires 1–48 masks, 1–12 columns and cell edge 128–640",
                    ));
                }
                for mask in masks {
                    crate::selection::mask_in(&self.db, *mask)?;
                }
                RenderKind::MaskContact {
                    masks: masks.clone(),
                    columns: *columns,
                    cell: *cell,
                }
            }
            RenderInput::Contact {
                photos,
                sort,
                descending,
                selection,
                columns,
                cell,
            } => {
                if !(1..=200).contains(&photos.len())
                    || !(1..=20).contains(columns)
                    || !(128..=1024).contains(cell)
                {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "contact sheet requires 1–200 photos, 1–20 columns and cell edge 128–1024 pixels",
                    ));
                }
                let sorted;
                let photos = if let Some(sort) = sort {
                    sorted = self.sort_selection(photos, *sort, *descending)?;
                    &sorted
                } else {
                    photos
                };
                RenderKind::Contact {
                    targets: photos
                        .iter()
                        .map(|photo| self.target(photo, selection))
                        .collect::<Result<_>>()?,
                    columns: *columns,
                    cell: *cell,
                }
            }
            RenderInput::StyleComparison {
                style,
                targets,
                strengths,
                roi,
                cell,
            } => {
                if !(1..=10).contains(&strengths.len())
                    || targets.is_empty()
                    || targets.len() > 200 / strengths.len()
                    || !(128..=1600).contains(cell)
                    || (roi.is_some() && targets.len() != 1)
                {
                    return Err(error(
                        ErrorCode::InvalidArgument,
                        "style comparison needs 1–10 strengths, up to 200 panels, and edge 128–1600; native ROI requires one photo",
                    ));
                }
                if let Some(roi) = roi {
                    check_size(roi.width, roi.height)?;
                }
                for &strength in strengths {
                    crate::style::check_strength(strength)?;
                }
                let targets = targets
                    .iter()
                    .map(|target| {
                        let target = self.target(&target.photo, &target.selection)?;
                        revision_in(&self.db, target.photo_id, target.revision_id)?
                            .graph
                            .style(*style)?;
                        Ok(target)
                    })
                    .collect::<Result<_>>()?;
                RenderKind::StyleComparison {
                    style: *style,
                    targets,
                    strengths: strengths.clone(),
                    roi: *roi,
                    cell: *cell,
                }
            }
        };
        let preview_filter = match &kind {
            RenderKind::Single {
                max_edge: Some(_), ..
            }
            | RenderKind::Clipping { .. }
            | RenderKind::Compare { roi: None, .. }
            | RenderKind::SubjectEvidence {
                roi: None,
                max_edge: Some(_),
                ..
            }
            | RenderKind::Contact { .. }
            | RenderKind::StyleComparison { roi: None, .. } => Some(PreviewFilter::Area),
            _ => None,
        };
        Ok(RenderPlan {
            kind,
            preview_filter,
            path: request.path.clone(),
            format: request.format,
            quality: request.quality,
            options: request.options.clone(),
        })
    }

    fn retouch_evidence_metadata(
        &self,
        kind: &RenderKind,
    ) -> Result<Option<crate::RetouchEvidence>> {
        Ok(match kind {
            RenderKind::RetouchEvidence {
                target,
                operation,
                view,
                ..
            } => {
                let revision = revision_in(&self.db, target.photo_id, target.revision_id)?;
                revision
                    .graph
                    .operations
                    .iter()
                    .find(|op| {
                        op.id == *operation && matches!(op.adjustment, Adjustment::Retouch { .. })
                    })
                    .ok_or_else(|| {
                        error(
                            ErrorCode::InvalidGraph,
                            "retouch evidence is missing its operation",
                        )
                    })?;
                Some(crate::RetouchEvidence::Operation {
                    photo_id: target.photo_id,
                    revision_id: target.revision_id,
                    operation_id: *operation,
                    view: *view,
                })
            }
            RenderKind::FlyawayEvidence {
                target,
                set,
                version,
                ..
            } => Some(crate::RetouchEvidence::Flyaways {
                photo_id: target.photo_id,
                revision_id: target.revision_id,
                set_id: *set,
                version: *version,
            }),
            RenderKind::BlemishEvidence {
                target,
                set,
                version,
                ..
            } => Some(crate::RetouchEvidence::Blemishes {
                photo_id: target.photo_id,
                revision_id: target.revision_id,
                set_id: *set,
                version: *version,
            }),
            _ => None,
        })
    }

    fn selection_evidence(&self, kind: &RenderKind) -> Result<Option<SelectionEvidence>> {
        let mut operation = None;
        let mut legend = Vec::new();
        let mut analyses = Vec::new();
        let masks = match kind {
            RenderKind::MaskEvidence { mask, .. } => vec![*mask],
            RenderKind::MaskContact { masks, .. } => masks.clone(),
            RenderKind::EffectiveMask {
                target,
                operation: id,
                ..
            } => {
                let revision = revision_in(&self.db, target.photo_id, target.revision_id)?;
                let local = revision
                    .graph
                    .operations
                    .iter()
                    .find_map(|op| {
                        if op.id == *id
                            && let Adjustment::Localized { masks, .. } = &op.adjustment
                        {
                            Some(masks)
                        } else {
                            None
                        }
                    })
                    .ok_or_else(|| {
                        error(
                            ErrorCode::InvalidGraph,
                            "effective mask is missing its localized operation",
                        )
                    })?;
                operation = Some(*id);
                legend.push("Teal shows effective coverage after exclusion, protection and operation strength".into());
                local.ids().collect()
            }
            RenderKind::SubjectEvidence {
                analysis, semantic, ..
            } => {
                analyses.push(*analysis);
                legend = crate::vision::evidence_legend(
                    &crate::vision::analysis_in(&self.db, *analysis)?,
                    *semantic,
                );
                Vec::new()
            }
            _ => return Ok(None),
        };
        if legend.is_empty() {
            legend.push("Teal shows selected coverage. Panel labels are mask ID prefixes.".into());
        }
        for id in &masks {
            let mask = crate::selection::mask_in(&self.db, *id)?;
            for analysis in mask.model_analysis {
                if !analyses.contains(&analysis) {
                    analyses.push(analysis);
                }
            }
        }
        Ok(Some(SelectionEvidence {
            masks,
            analyses,
            operation,
            legend,
        }))
    }

    pub fn render(&mut self, request: RenderRequest, request_id: Option<&str>) -> Result<Job> {
        self.render_with_batch_raster(request, request_id, None)
    }

    pub(crate) fn render_with_batch_raster(
        &mut self,
        mut request: RenderRequest,
        request_id: Option<&str>,
        reuse: Option<&mut BatchRaster>,
    ) -> Result<Job> {
        let absolute = std::path::absolute(&request.path)?;
        let name = absolute
            .file_name()
            .ok_or_else(|| error(ErrorCode::InvalidArgument, "output needs a file name"))?;
        request.path = absolute
            .parent()
            .expect("absolute path with file name has a parent")
            .canonicalize()?
            .join(name);
        path_text(&request.path)?;
        if request.path.starts_with(&self.root) || request.path.starts_with(self.cache_root()) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "choose an output outside OpenRetouch working storage",
            ));
        }
        request.options.validate(request.format)?;
        resource::cache_limit()?;
        resource::stage_limit()?;
        if !matches!(
            &request.input,
            RenderInput::Single {
                roi: None,
                max_edge: None,
                ..
            }
        ) && (request.options.needs_resize()
            || request.options.sharpening != 0.0
            || !request.options.watermarks.is_empty())
        {
            return Err(error(
                ErrorCode::InvalidArgument,
                "delivery settings require a full single-photo export",
            ));
        }
        if !(1..=100).contains(&request.quality) {
            return Err(error(
                ErrorCode::InvalidArgument,
                "JPEG quality must be 1–100",
            ));
        }
        let key = signature("render", &request)?;
        let read = self.db.unchecked_transaction()?;
        if let Some(id) = receipt(&read, request_id, &key)? {
            let job = job_in(&read, id)?;
            drop(read);
            return replay_job(job);
        }
        let plan = self.plan(&request)?;
        drop(read);
        let id = Uuid::new_v4();
        let _lock = self.lifecycle_lock(id)?;
        let tx = self.write_transaction()?;
        if let Some(id) = receipt(&tx, request_id, &key)? {
            let job = job_in(&tx, id)?;
            drop(tx);
            return replay_job(job);
        }
        let job = Job {
            id,
            status: JobStatus::Running,
            plan,
            attempt: 1,
            created_at: now(),
            updated_at: now(),
            artifact: None,
            error: None,
        };
        tx.execute(
            "INSERT INTO jobs(id, record) VALUES (?1,?2)",
            params![id.to_string(), serde_json::to_string(&job)?],
        )?;
        save_receipt(&tx, request_id, &key, &id)?;
        self.commit(tx)?;
        self.run_job(job, reuse).map_err(|e| with_job(e, id))
    }

    pub fn verified_artifact(&self, id: Uuid) -> Result<Artifact> {
        let job = job_in(&self.db, id)?;
        if !matches!(job.status, JobStatus::Succeeded) {
            return Err(error(
                ErrorCode::JobConflict,
                "artifact requires a succeeded job",
            ));
        }
        verify_artifact(&job)?;
        job.artifact.ok_or_else(|| {
            error(
                ErrorCode::InvalidProject,
                "successful job is missing its artifact",
            )
        })
    }

    pub fn job(&self, id: Uuid) -> Result<Job> {
        job_in(&self.db, id)
    }

    pub fn jobs(&self, offset: u32, limit: u32) -> Result<Page<Job>> {
        validate_page(offset, limit)?;
        let tx = self.db.unchecked_transaction()?;
        let total =
            tx.query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get::<_, i64>(0))? as u64;
        let mut query =
            tx.prepare("SELECT record FROM jobs ORDER BY seq DESC LIMIT ?1 OFFSET ?2")?;
        let records = query.query_map(params![limit, offset], |row| row.get::<_, String>(0))?;
        let items = records
            .map(|record| Ok(serde_json::from_str(&record?)?))
            .collect::<Result<_>>()?;
        Ok(Page {
            items,
            total,
            offset,
            limit,
        })
    }

    pub fn cancel_job(&mut self, id: Uuid, request_id: Option<&str>) -> Result<Job> {
        let tx = self.write_transaction()?;
        let key = signature("jobs cancel", &id)?;
        if let Some(saved) = receipt(&tx, request_id, &key)? {
            return Ok(saved);
        }
        let mut job = job_in(&tx, id)?;
        match job.status {
            JobStatus::Running => {
                job.updated_at = now();
                job.status = JobStatus::Canceled;
                job.error = Some(error(ErrorCode::Canceled, format!("job {id} was canceled")));
                store_job(&tx, &job)?;
            }
            JobStatus::Canceled => {}
            _ => {
                return Err(error(
                    ErrorCode::JobConflict,
                    "only running jobs can be canceled; a prepared output can be recovered with jobs retry",
                ));
            }
        }
        save_receipt(&tx, request_id, &key, &job)?;
        self.commit(tx)?;
        Ok(job)
    }

    pub fn retry_job(&mut self, id: Uuid, request_id: Option<&str>) -> Result<Job> {
        self.retry_with_batch_raster(id, request_id, None)
    }

    pub(crate) fn retry_with_batch_raster(
        &mut self,
        id: Uuid,
        request_id: Option<&str>,
        reuse: Option<&mut BatchRaster>,
    ) -> Result<Job> {
        let _lock = self.lifecycle_lock(id)?;
        let tx = self.write_transaction()?;
        let mut job = job_in(&tx, id)?;
        let key = signature("jobs retry", &id)?;
        if let Some(attempt) = receipt::<u32>(&tx, request_id, &key)? {
            if attempt != job.attempt {
                return Err(error(
                    ErrorCode::JobConflict,
                    "the requested attempt has been superseded",
                ));
            }
            drop(tx);
            return replay_job(job);
        }
        if matches!(job.status, JobStatus::Succeeded) {
            verify_artifact(&job)?;
        } else if !matches!(job.status, JobStatus::Prepared)
            || (job.plan.path.symlink_metadata().is_err()
                && job.artifact.as_ref().is_none_or(|artifact| {
                    hash_path(&staging(&job)).ok().as_ref() != Some(&artifact.blake3)
                }))
        {
            let attempt = job
                .attempt
                .checked_add(1)
                .ok_or_else(|| error(ErrorCode::Internal, "job attempt counter overflow"))?;
            let abandoned = staging(&job);
            match fs::remove_file(&abandoned) {
                Ok(()) => sync_dir(abandoned.parent().expect("staging path is absolute"))?,
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(with_job(
                        error(
                            ErrorCode::Io,
                            format!(
                                "could not remove abandoned render output {}: {e}",
                                abandoned.display()
                            ),
                        ),
                        id,
                    ));
                }
            }
            job.status = JobStatus::Running;
            job.updated_at = now();
            job.artifact = None;
            job.error = None;
            job.attempt = attempt;
            store_job(&tx, &job)?;
        }
        save_receipt(&tx, request_id, &key, &job.attempt)?;
        self.commit(tx)?;
        match job.status {
            JobStatus::Succeeded => Ok(job),
            JobStatus::Prepared => self.publish(job).map_err(|e| with_job(e, id)),
            _ => self.run_job(job, reuse).map_err(|e| with_job(e, id)),
        }
    }

    fn run_job(&mut self, job: Job, reuse: Option<&mut BatchRaster>) -> Result<Job> {
        self.begin_progress(&job);
        let result = self.execute_job(job, reuse);
        self.end_progress();
        result
    }

    fn execute_job(&mut self, job: Job, reuse: Option<&mut BatchRaster>) -> Result<Job> {
        let _profile = crate::render_profile::RenderProfile::begin(
            job.id,
            job.attempt,
            self.progress.json_profiles,
        );
        let result = resource::budget().and_then(|budget| {
            self.render_execution.set(Some(RenderExecution {
                job: job.id,
                attempt: job.attempt,
                budget,
                retained: 0,
                preview_filter: job.plan.preview_filter,
                next_poll: Instant::now(),
            }));
            let result = self.prepare_output(&job, reuse);
            self.render_mask.take();
            self.render_execution.set(None);
            result
        });
        let tx = self.write_transaction()?;
        let mut current = job_in(&tx, job.id)?;
        if matches!(current.status, JobStatus::Canceled) {
            if result.is_ok() {
                let _ = fs::remove_file(staging(&job));
            }
            return Err(failed_job(&current));
        }
        current.updated_at = now();
        match result {
            Ok(artifact) => {
                current.status = JobStatus::Prepared;
                current.artifact = Some(artifact);
            }
            Err(error) => {
                current.status = JobStatus::Failed;
                current.error = Some(error);
            }
        }
        store_job(&tx, &current)?;
        self.commit(tx)?;
        if matches!(current.status, JobStatus::Failed) {
            return Err(failed_job(&current));
        }
        self.report_progress(crate::ExportStage::Publishing, None);
        crate::render_profile::measure("publish", || self.publish(current))
    }

    fn prepare_output(&self, job: &Job, reuse: Option<&mut BatchRaster>) -> Result<Artifact> {
        self.check_render_cancellation()?;
        let dest = &job.plan.path;
        if dest.symlink_metadata().is_ok() {
            return Err(output_collision(dest));
        }
        if let Some(shared) = reuse {
            if let RenderKind::Single {
                target,
                roi: None,
                max_edge: None,
            } = &job.plan.kind
                && target.bypass_operation.is_none()
            {
                if let Some((_, mapping)) = &shared.0
                    && mapping.photo_id == target.photo_id
                    && mapping.revision_id == target.revision_id
                {
                    let photo = self.photo(&target.photo_id.to_string())?;
                    let revision = revision_in(&self.db, photo.id, target.revision_id)?;
                    self.checked_stages(&photo, &revision)?;
                    self.open_verified_source(&photo)?;
                } else {
                    shared.0 = None;
                    shared.0 = Some(self.render_target(target, None, None)?);
                }
                let (raster, mapping) = shared.0.as_ref().expect("rendered batch raster");
                let result =
                    self.prepare_delivery(job, Cow::Borrowed(raster), vec![mapping.clone()]);
                if !result
                    .as_ref()
                    .is_err_and(|error| error.code == ErrorCode::Unsupported)
                {
                    return result;
                }
            }
            shared.0 = None;
        }
        let (raster, mappings) = self.raster(&job.plan.kind)?;
        self.prepare_delivery(job, Cow::Owned(raster), mappings)
    }

    fn delivery_raster<'a>(
        &self,
        job: &Job,
        mut raster: Cow<'a, Raster>,
        mappings: &mut [Mapping],
    ) -> Result<Cow<'a, Raster>> {
        let options = &job.plan.options;
        if options.needs_resize() {
            raster = crate::render_profile::measure("delivery_resize", || {
                crate::delivery::resize(self, raster, options, &mut mappings[0])
            })?;
        }
        if options.sharpening != 0.0 || !options.watermarks.is_empty() {
            if let Cow::Borrowed(base) = raster {
                self.check_render_bytes(base.pixels.len() as u64 * 16)?;
                let mut pixels = Vec::new();
                pixels.try_reserve_exact(base.pixels.len()).map_err(|_| {
                    error(ErrorCode::Unsupported, "could not allocate delivery raster")
                })?;
                pixels.extend_from_slice(&base.pixels);
                raster = Cow::Owned(Raster {
                    pixels,
                    width: base.width,
                    height: base.height,
                });
            }
            let editable = raster.to_mut();
            if options.sharpening != 0.0 {
                self.check_render_bytes(
                    editable.pixels.len() as u64 * 16
                        + crate::adjustment::detail::scratch_bytes(
                            editable.width,
                            editable.height,
                            0.65,
                        ),
                )?;
                crate::adjustment::detail::apply(
                    editable,
                    crate::DetailKind::Sharpening,
                    options.sharpening,
                    0.65,
                    0.008,
                    None,
                );
            }
            for watermark in &options.watermarks {
                self.check_render_cancellation()?;
                crate::watermark::apply(self, editable, watermark)?;
            }
        }
        if let Cow::Owned(ref derivative) = raster {
            self.check_render_bytes(export::workspace_bytes(
                derivative,
                job.plan.format,
                options,
            ))?;
        }
        Ok(raster)
    }

    fn portrait_profile(&self, plan: &RenderPlan) -> Result<Option<Vec<u8>>> {
        let RenderKind::Single {
            target,
            roi: None,
            max_edge: None,
        } = &plan.kind
        else {
            return Ok(None);
        };
        if target.bypass_operation.is_some()
            || plan.format != OutputFormat::Png
            || plan.options.profile != ExportProfile::Srgb
            || plan.options.bits == Some(16)
            || plan.options.needs_resize()
        {
            return Ok(None);
        }
        let accepted: bool = self.db.query_row(
            "SELECT EXISTS(SELECT 1 FROM external_preparations e, json_each(e.record,'$.portraits') p
            WHERE json_extract(p.value,'$.accepted_photo')=?1
            AND json_extract(p.value,'$.refinement.accepted_revision')=?2)",
            params![target.photo_id.to_string(), target.revision_id.to_string()],
            |row| row.get(0),
        )?;
        if !accepted {
            return Ok(None);
        }
        let photo = self.photo(&target.photo_id.to_string())?;
        use image::ImageDecoder;
        let mut decoder = image::ImageReader::with_format(
            io::BufReader::new(self.open_verified_source(&photo)?),
            image::ImageFormat::Png,
        )
        .into_decoder()?;
        Ok(Some(decoder.icc_profile()?.unwrap_or_default()))
    }

    fn prepare_delivery(
        &self,
        job: &Job,
        raster: Cow<'_, Raster>,
        mut mappings: Vec<Mapping>,
    ) -> Result<Artifact> {
        let raster = match raster {
            Cow::Owned(_) => self.delivery_raster(job, raster, &mut mappings)?,
            Cow::Borrowed(base) => self
                .with_retained_raster(base, || self.delivery_raster(job, raster, &mut mappings))?,
        };
        self.check_render_cancellation()?;
        mappings
            .iter_mut()
            .for_each(Mapping::set_artifact_transform_id);
        let (width, height) = (raster.width, raster.height);
        self.report_progress(crate::ExportStage::Encoding, None);
        let path = staging(job);
        let mut file = OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&path)?;
        let result = (|| {
            let options = &job.plan.options;
            let encoding = match self.portrait_profile(&job.plan)? {
                Some(icc) => export::Encoding::portrait(icc),
                None => export::Encoding::new(job.plan.format, options)?,
            };
            let color_interpretation = encoding.interpretation(&options.profile)?;
            let bits_per_sample = encoding.bits();
            let metadata = if options.metadata == MetadataPolicy::Strip {
                export::Metadata::default()
            } else if let RenderKind::Single { target, .. } = &job.plan.kind {
                let photo = self.photo(&target.photo_id.to_string())?;
                let mut original = self.open_verified_source(&photo)?;
                self.read_photo_source(&photo, &mut original, photo.development(None), |file| {
                    export::Metadata::from_file(file, &options.metadata)
                })?
            } else {
                return Err(error(
                    ErrorCode::InvalidArgument,
                    "metadata preservation requires a single photo",
                ));
            };
            crate::render_profile::measure("encode", || {
                export::encode(
                    raster.as_ref(),
                    &encoding,
                    job.plan.quality,
                    options,
                    &metadata,
                    &mut CheckedOutput {
                        project: self,
                        file: &mut file,
                    },
                )
            })?;
            drop(raster);
            self.check_render_cancellation()?;
            crate::render_profile::measure("verify_output", || {
                export::verify(&path, &encoding, (width, height))
            })?;
            if let Some(sampling) = options.jpeg_subsampling {
                export::verify_subsampling(&path, sampling)?;
            }
            let metadata_fields = metadata.verify(&path)?;
            self.check_render_cancellation()?;
            let icc_blake3 = (!encoding.icc.is_empty())
                .then(|| blake3::hash(&encoding.icc).to_hex().to_string());
            file.sync_all()?;
            sync_dir(path.parent().expect("staging path is absolute"))?;
            let blake3 = self.hash_render_file(&mut file)?;
            Ok(Artifact {
                path: job.plan.path.clone(),
                width,
                height,
                format: job.plan.format,
                bits_per_sample,
                draft_thumbnail: matches!(
                    job.plan.kind,
                    RenderKind::Contact { .. }
                        | RenderKind::MaskContact { .. }
                        | RenderKind::StyleComparison { roi: None, .. }
                ),
                color_interpretation,
                icc_blake3,
                metadata_fields,
                mappings,
                selection: self.selection_evidence(&job.plan.kind)?,
                retouch: self.retouch_evidence_metadata(&job.plan.kind)?,
                blake3,
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(path);
        }
        result
    }

    fn publish(&mut self, mut job: Job) -> Result<Job> {
        let stage = staging(&job);
        let artifact = job.artifact.as_ref().ok_or_else(|| {
            error(
                ErrorCode::Internal,
                "prepared job is missing artifact metadata",
            )
        })?;
        let tx = self.write_transaction()?;
        let dest = &job.plan.path;
        if hash_path(&stage).ok().as_ref() != Some(&artifact.blake3) {
            return Err(error(
                ErrorCode::SourceModified,
                format!("prepared output for job {} is missing or changed", job.id),
            ));
        }
        if let Err(e) = fs::hard_link(&stage, dest) {
            if e.kind() != io::ErrorKind::AlreadyExists {
                return Err(e.into());
            }
            if !same_file(&stage, dest)? {
                job.status = JobStatus::Failed;
                job.updated_at = now();
                job.artifact = None;
                job.error = Some(output_collision(dest));
                store_job(&tx, &job)?;
                self.commit(tx)?;
                let _ = fs::remove_file(stage);
                return Err(failed_job(&job));
            }
        }
        sync_dir(dest.parent().expect("output path is absolute"))?;
        verify_artifact(&job)?;
        job.status = JobStatus::Succeeded;
        job.updated_at = now();
        store_job(&tx, &job)?;
        self.commit(tx)?;
        let _ = fs::remove_file(stage);
        Ok(job)
    }
}

fn output_collision(path: &Path) -> Error {
    error(
        ErrorCode::OutputCollision,
        format!("output {} already exists", path.display()),
    )
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let a = fs::symlink_metadata(a)?;
    let b = fs::symlink_metadata(b)?;
    Ok(a.is_file() && b.is_file() && a.dev() == b.dev() && a.ino() == b.ino())
}

#[cfg(not(unix))]
fn same_file(_a: &Path, _b: &Path) -> Result<bool> {
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::stages, pipeline::cached, project::hash_path};
    use tempfile::TempDir;

    fn fixture() -> (TempDir, Project, Photo) {
        let dir = tempfile::tempdir().unwrap();
        let project_path = dir.path().join("test.json");
        let source = dir.path().join("source.png");
        image::RgbImage::from_pixel(12, 8, image::Rgb([96, 79, 110]))
            .save(&source)
            .unwrap();
        Project::create(&project_path, None).unwrap();
        let mut project = Project::open(&project_path).unwrap();
        let photo = project
            .import(&[source], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        (dir, project, photo)
    }

    pub(crate) fn target(photo: &Photo, revision_id: Uuid) -> RenderTarget {
        RenderTarget {
            photo_id: photo.id,
            revision_id,
            bypass_operation: None,
        }
    }

    fn exposure(ev: f64) -> Edit {
        Edit::Add {
            adjustment: Adjustment::Exposure { ev },
            strength: 1.0,
            index: None,
        }
    }

    fn store_running(project: &Project, photo: &Photo, path: PathBuf) -> Job {
        let job = Job {
            id: Uuid::new_v4(),
            status: JobStatus::Running,
            attempt: 1,
            created_at: now(),
            updated_at: now(),
            artifact: None,
            error: None,
            plan: RenderPlan {
                path,
                format: OutputFormat::Png,
                quality: 90,
                preview_filter: None,
                options: ExportOptions::default(),
                kind: RenderKind::Single {
                    target: target(photo, photo.initial_revision),
                    roi: None,
                    max_edge: None,
                },
            },
        };
        let tx = project.write_transaction().unwrap();
        tx.execute(
            "INSERT INTO jobs(id, record) VALUES (?1,?2)",
            params![job.id.to_string(), serde_json::to_string(&job).unwrap()],
        )
        .unwrap();
        project.commit(tx).unwrap();
        job
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn retries_abandoned_staging_and_recovers_already_linked_output() {
        let (dir, project, photo) = fixture();
        let abandoned = store_running(&project, &photo, dir.path().join("run-again.png"));
        fs::write(staging(&abandoned), b"partial").unwrap();
        let mut pending = store_running(&project, &photo, dir.path().join("linked.png"));
        pending.artifact = Some(project.prepare_output(&pending, None).unwrap());
        pending.status = JobStatus::Prepared;
        let tx = project.write_transaction().unwrap();
        store_job(&tx, &pending).unwrap();
        project.commit(tx).unwrap();
        fs::hard_link(staging(&pending), &pending.plan.path).unwrap();
        let root = project.file.path.clone();
        project.begin_progress(&abandoned);
        project.report_progress(ExportStage::Inference, Some((8, 15)));
        let mut reopened = Project::open(&root).unwrap();
        assert_eq!(
            reopened.job_progress(&abandoned).unwrap().completed_tiles,
            Some(8)
        );
        drop(project);
        assert!(reopened.job_progress(&abandoned).is_none());
        assert_eq!(
            reopened.cancel_job(pending.id, None).unwrap_err().code,
            ErrorCode::JobConflict
        );
        assert!(matches!(
            reopened.job(pending.id).unwrap().status,
            JobStatus::Prepared
        ));
        let active_worker = reopened.lifecycle_lock(abandoned.id).unwrap();
        assert_eq!(
            reopened.retry_job(abandoned.id, None).unwrap_err().code,
            ErrorCode::JobConflict
        );
        assert_eq!(fs::read(staging(&abandoned)).unwrap(), b"partial");
        drop(active_worker);
        assert_eq!(
            reopened
                .retry_job(abandoned.id, Some("retry"))
                .unwrap()
                .attempt,
            2
        );
        assert_eq!(
            reopened
                .retry_job(abandoned.id, Some("retry"))
                .unwrap()
                .attempt,
            2
        );
        assert!(abandoned.plan.path.exists());
        assert!(!staging(&abandoned).exists());
        let recovered = reopened.retry_job(pending.id, None).unwrap();
        assert!(matches!(recovered.status, JobStatus::Succeeded));
        assert_eq!(recovered.attempt, 1);
        assert_eq!(
            hash_path(&pending.plan.path).unwrap(),
            recovered.artifact.unwrap().blake3
        );
        assert!(!staging(&pending).exists());
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn cancel_receipt_can_be_replayed_without_canceling_a_new_attempt() {
        let (dir, mut project, photo) = fixture();
        let job = store_running(&project, &photo, dir.path().join("retry-cancel.png"));
        assert!(matches!(
            project.cancel_job(job.id, Some("cancel")).unwrap().status,
            JobStatus::Canceled
        ));
        assert_eq!(
            project.run_job(job.clone(), None).unwrap_err().code,
            ErrorCode::Canceled
        );
        assert!(!job.plan.path.exists());
        assert!(matches!(
            project.retry_job(job.id, None).unwrap().status,
            JobStatus::Succeeded
        ));
        assert!(matches!(
            project.cancel_job(job.id, Some("cancel")).unwrap().status,
            JobStatus::Canceled
        ));
        assert!(matches!(
            project.job(job.id).unwrap().status,
            JobStatus::Succeeded
        ));
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn running_checkpoint_observes_cancellation_from_another_connection() {
        let (dir, mut project, photo) = fixture();
        let job = store_running(&project, &photo, dir.path().join("cancel-before-write.png"));
        project.render_execution.set(Some(RenderExecution {
            job: job.id,
            attempt: job.attempt,
            budget: 3072 * 1024 * 1024,
            retained: 0,
            preview_filter: None,
            next_poll: Instant::now(),
        }));
        project.check_render_cancellation().unwrap();
        let mut canceler = Project::open(&project.file.path).unwrap();
        canceler.cancel_job(job.id, None).unwrap();
        let mut execution = project.render_execution.get().unwrap();
        execution.next_poll = Instant::now();
        project.render_execution.set(Some(execution));
        let mut file = tempfile::tempfile().unwrap();
        let result = CheckedOutput {
            project: &project,
            file: &mut file,
        }
        .write(b"incomplete");
        assert!(result.is_err());
        assert_eq!(file.metadata().unwrap().len(), 0);
        project.render_execution.set(None);
        assert_eq!(
            project.run_job(job.clone(), None).unwrap_err().code,
            ErrorCode::Canceled
        );
        assert!(!staging(&job).exists());
        assert!(!job.plan.path.exists());
        assert!(matches!(
            project.retry_job(job.id, None).unwrap().status,
            JobStatus::Succeeded
        ));
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn resized_delivery_drops_a_shared_base_when_only_owned_work_fits() {
        let (dir, project, photo) = fixture();
        let mut job = store_running(&project, &photo, dir.path().join("small.png"));
        job.plan.options.resize = Some(ExportResize {
            max_long_edge: Some(6),
            ..ExportResize::default()
        });
        project.render_execution.set(Some(RenderExecution {
            job: job.id,
            attempt: job.attempt,
            budget: 6_800,
            retained: 0,
            preview_filter: None,
            next_poll: Instant::now(),
        }));
        let mut base = BatchRaster::default();
        let shared_result = project.prepare_output(&job, Some(&mut base)).unwrap();
        assert!(
            base.0.is_none(),
            "delivery must release the shared raster to fit"
        );
        assert_eq!((shared_result.width, shared_result.height), (6, 4));
        fs::remove_file(staging(&job)).unwrap();

        project.render_execution.set(None);
        let independent = project.prepare_output(&job, None).unwrap();
        assert_eq!(shared_result.blake3, independent.blake3);
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn changed_operation_preserves_prefix_cache_and_rebuilds_corrupt_entries() {
        let (_dir, mut project, photo) = fixture();
        let id = &photo.short_id;
        let first = project.edit(id, exposure(0.25), None, None).unwrap();
        let initial = project.edit(id, exposure(0.5), None, None).unwrap();
        let old_stages = stages(&photo, &initial.graph).unwrap();
        project
            .render_target(&target(&photo, initial.id), None, None)
            .unwrap();
        let cache = project.cache_root().join("cache-v1");
        assert!(
            old_stages
                .iter()
                .all(|stage| cached(&cache, stage).is_some())
        );
        let revised = project
            .edit(
                id,
                Edit::Update {
                    id: initial.graph.operations[1].id,
                    adjustment: Some(Adjustment::Exposure { ev: 1.0 }),
                    enabled: None,
                    strength: None,
                },
                Some(initial.id),
                None,
            )
            .unwrap();
        let new_stages = stages(&photo, &revised.graph).unwrap();
        assert_eq!(old_stages[1].key, new_stages[1].key);
        assert_ne!(old_stages[2].key, new_stages[2].key);
        assert!(cached(&cache, &new_stages[2]).is_none());
        let before = project
            .render_target(&target(&photo, first.id), None, None)
            .unwrap()
            .0;
        let rendered = project
            .render_target(&target(&photo, revised.id), None, None)
            .unwrap()
            .0;
        assert_eq!(rendered.pixels[0][0], 2.0 * before.pixels[0][0]);
        let replace_with_wrong_checkpoint = || {
            fs::copy(
                cache.join(&old_stages[2].key),
                cache.join(&new_stages[2].key),
            )
            .unwrap();
        };
        replace_with_wrong_checkpoint();
        assert!(cached(&cache, &new_stages[2]).is_none());
        assert_eq!(
            project
                .render_target(&target(&photo, revised.id), None, None)
                .unwrap()
                .0
                .pixels,
            rendered.pixels
        );
        assert!(cached(&cache, &new_stages[2]).is_some());

        replace_with_wrong_checkpoint();
        let roi = PixelRegion {
            x: 2,
            y: 1,
            width: 1,
            height: 1,
        };
        let cropped = project
            .render_target(&target(&photo, revised.id), Some(roi), None)
            .unwrap()
            .0;
        assert_eq!(
            cropped.pixels,
            [rendered.pixels[(roi.y * rendered.width + roi.x) as usize]]
        );
        assert_eq!(
            project
                .render_target(&target(&photo, revised.id), None, None)
                .unwrap()
                .0
                .pixels,
            rendered.pixels
        );
        assert!(cached(&cache, &new_stages[2]).is_some());
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn cold_and_warm_crops_match_masked_detail_across_filter_bands() {
        let (dir, mut project, _) = fixture();
        let source = dir.path().join("detail.jpg");
        image::RgbImage::from_fn(143, 271, |x, y| {
            image::Rgb([
                ((x * 13 + y * 5) % 256) as u8,
                ((x * 11 + y * 17) % 256) as u8,
                ((x * 3 + y * 7) % 256) as u8,
            ])
        })
        .save(&source)
        .unwrap();
        let photo = project
            .import(&[source], ImportMode::Copy, None)
            .unwrap()
            .remove(0);
        for kind in [
            DetailKind::Sharpening,
            DetailKind::LuminanceNoiseReduction,
            DetailKind::ChromaNoiseReduction,
        ] {
            project
                .edit(
                    &photo.short_id,
                    Edit::Add {
                        adjustment: Adjustment::Photographic {
                            parameters: Photographic::Detail {
                                kind,
                                amount: 0.7,
                                radius: 2.7,
                                threshold: 0.07,
                            },
                            mask: Some(Mask::Rectangle {
                                rect: Rect {
                                    x: 17.0,
                                    y: 20.0,
                                    width: 120.0,
                                    height: 248.0,
                                },
                            }),
                        },
                        strength: 1.0,
                        index: None,
                    },
                    None,
                    None,
                )
                .unwrap();
        }
        let current = project
            .revision(&photo.short_id, &Selection::Current)
            .unwrap();
        let requested = target(&photo, current.id);
        let full = project.render_target(&requested, None, None).unwrap().0;
        fs::remove_dir_all(project.cache_root().join(storage::RENDER_CACHE)).unwrap();
        let roi = PixelRegion {
            x: 0,
            y: 110,
            width: 41,
            height: 161,
        };
        let expected = pipeline::region(&full, roi).pixels;
        for _ in 0..2 {
            let actual = project
                .render_target(&requested, Some(roi), None)
                .unwrap()
                .0;
            assert_eq!(actual.pixels, expected);
        }
    }

    fn rotate(rotate_degrees: f64) -> Edit {
        Edit::Add {
            adjustment: Adjustment::Geometry {
                parameters: Composition {
                    canvas: Canvas::Expand,
                    rotate_degrees,
                    ..Composition::default()
                },
            },
            strength: 1.0,
            index: None,
        }
    }

    #[test]
    #[ignore = "integration: render pipeline"]
    fn fused_rotations_ignore_resampled_prefix_and_survive_no_op_edits() {
        let (_dir, mut project, photo) = fixture();
        let first = project
            .edit(&photo.short_id, rotate(17.0), None, None)
            .unwrap();
        let first_raster = project
            .render_target(&target(&photo, first.id), None, None)
            .unwrap()
            .0;
        let fused = project
            .edit(&photo.short_id, rotate(-11.0), Some(first.id), None)
            .unwrap();
        let stages = stages(&photo, &fused.graph).unwrap();
        let cache = project.cache_root().join("cache-v1");
        assert!(cached(&cache, &stages[1]).is_some());
        let final_stage = &stages[2];
        let resampled_twice = geometry::warp(
            first_raster,
            final_stage.step.unwrap(),
            final_stage.geometry.width,
            final_stage.geometry.height,
            Resample::Bilinear,
        )
        .unwrap();
        let with_prefix = project
            .render_target(&target(&photo, fused.id), None, None)
            .unwrap()
            .0;
        fs::remove_dir_all(&cache).unwrap();
        let cold = project
            .render_target(&target(&photo, fused.id), None, None)
            .unwrap()
            .0;
        assert_eq!(with_prefix.pixels, cold.pixels);
        assert_ne!(resampled_twice.pixels, cold.pixels);
        let expected = cold.pixels;
        let id = &photo.short_id;
        let insert_exposure = |ev| Edit::Add {
            adjustment: Adjustment::Exposure { ev },
            strength: 1.0,
            index: Some(1),
        };
        let neutral = project.edit(id, insert_exposure(0.0), None, None).unwrap();
        let active = project.edit(id, insert_exposure(0.5), None, None).unwrap();
        let disabled = project
            .edit(
                id,
                Edit::Update {
                    id: active.graph.operations[1].id,
                    adjustment: None,
                    enabled: Some(false),
                    strength: None,
                },
                None,
                None,
            )
            .unwrap();
        let render = |revision| {
            project
                .render_target(&target(&photo, revision), None, None)
                .unwrap()
                .0
                .pixels
        };
        for (case, revision) in [("neutral", neutral.id), ("disabled", disabled.id)] {
            assert_eq!(render(revision), expected, "{case} warm");
            fs::remove_dir_all(&cache).unwrap();
            assert_eq!(render(revision), expected, "{case} cold");
            assert_eq!(render(fused.id), expected);
        }
    }

    #[test]
    fn invalid_crop_order_rolls_back_without_losing_revision() {
        let (_dir, mut project, photo) = fixture();
        let add_crop = |width| Edit::Add {
            adjustment: Adjustment::Crop {
                rect: Rect {
                    x: 1.0,
                    y: 1.0,
                    width,
                    height: 5.0,
                },
            },
            strength: 1.0,
            index: None,
        };
        let start = project
            .edit(&photo.short_id, add_crop(10.0), None, None)
            .unwrap();
        let current = project
            .edit(&photo.short_id, add_crop(5.0), Some(start.id), None)
            .unwrap();
        let invalid = project
            .edit(
                &photo.short_id,
                Edit::Move {
                    id: current.graph.operations[1].id,
                    index: 0,
                },
                Some(current.id),
                None,
            )
            .unwrap_err();
        assert_eq!(invalid.code, ErrorCode::InvalidGraph);
        assert_eq!(
            project.photo(&photo.short_id).unwrap().current_revision,
            current.id
        );
        assert_eq!(project.history(&photo.short_id, 0, 10).unwrap().total, 3);
    }
}
