use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{
    Error, ErrorCode, ExportOptions, ExternalAsset, OutputFormat, Project, Result,
    color::Raster,
    export::{self, Metadata},
    project::hash_path,
};

pub(crate) fn directory(project: &Project, directory: &Path) -> Result<PathBuf> {
    if directory == project.review_artifact_directory() {
        crate::cache::prepare(directory)?;
        return Ok(directory.to_owned());
    }
    let directory = project.retained_review_directory(directory)?;
    fs::create_dir_all(&directory)?;
    project.retained_review_directory(&directory.canonicalize()?)
}

pub(crate) fn publish(
    project: &Project,
    directory: &Path,
    name: &str,
    raster: &Raster,
    bits: Option<u8>,
) -> Result<(PathBuf, String)> {
    let mut staged = crate::storage::staging_file(directory)?;
    let options = ExportOptions {
        bits,
        ..Default::default()
    };
    let profile = options.profile.icc()?;
    export::encode(
        raster,
        OutputFormat::Png,
        90,
        &options,
        &Metadata::default(),
        &profile,
        staged.as_file_mut(),
    )?;
    persist_png(project, directory, name, staged)
}

pub(crate) fn persist_png(
    project: &Project,
    directory: &Path,
    name: &str,
    mut staged: tempfile::NamedTempFile,
) -> Result<(PathBuf, String)> {
    let hash = crate::project::hash_file(staged.as_file_mut())?;
    let bytes = staged.as_file().metadata()?.len();
    let managed = directory == project.review_artifact_directory();
    for filename in [format!("{name}.png"), format!("{name}-variant-{hash}.png")] {
        let path = directory.join(filename);
        let _lock = crate::cache::inspection_lock(project, directory, &path, bytes)?;
        match staged.persist_noclobber(&path) {
            Ok(_) => return Ok((path, hash)),
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = if managed {
                    crate::assets::open_regular(
                        directory,
                        Path::new(path.file_name().expect("managed filename")),
                    )
                    .map_err(Error::from)
                    .and_then(|mut file| {
                        let digest = crate::project::hash_file(&mut file)?;
                        if digest == hash {
                            crate::cache::used(&file);
                        }
                        Ok(digest)
                    })
                } else {
                    hash_path(&path)
                };
                if existing.as_ref().ok() == Some(&hash) {
                    return Ok((path, hash));
                }
                staged = error.file;
            }
            Err(error) => return Err(error.error.into()),
        }
    }
    Err(Error::new(
        ErrorCode::OutputCollision,
        "inspection output paths are occupied by different files",
    ))
}

pub(crate) fn external_evidence(
    project: &Project,
    kind: &str,
    raster: &Raster,
) -> Result<ExternalAsset> {
    let directory = directory(project, &project.review_artifact_directory())?;
    let pixels = blake3::hash(bytemuck::cast_slice(&raster.pixels));
    let key = blake3::hash(&serde_json::to_vec(&(
        pixels.to_string(),
        raster.width,
        raster.height,
    ))?);
    let (path, blake3) = publish(
        project,
        &directory,
        &format!("{kind}-{key}"),
        raster,
        Some(8),
    )?;
    Ok(ExternalAsset {
        path: path.clone(),
        blake3,
        width: raster.width,
        height: raster.height,
        bytes: path.metadata()?.len(),
    })
}
