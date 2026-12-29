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

pub(crate) struct Package {
    pub(crate) path: PathBuf,
    staging: tempfile::TempDir,
}

impl Package {
    pub(crate) fn new(project: &Project, path: &Path) -> Result<Self> {
        let path = project.retained_review_directory(path)?;
        let name = path
            .file_name()
            .ok_or_else(|| Error::argument("supply a new review directory"))?;
        let parent = path.parent().unwrap().canonicalize()?;
        let path = parent.join(name);
        crate::project::path_text(&path)?;
        if path.starts_with(&project.root) || path.starts_with(project.cache_root()) {
            return Err(Error::argument(
                "choose a review directory outside working storage",
            ));
        }
        if path.symlink_metadata().is_ok() {
            return Err(Error::new(
                ErrorCode::OutputCollision,
                format!(
                    "{} already exists, choose a new review directory",
                    path.display()
                ),
            ));
        }
        Ok(Self {
            path,
            staging: tempfile::Builder::new()
                .prefix(crate::storage::TEMP_PREFIX)
                .tempdir_in(parent)?,
        })
    }

    pub(crate) fn directory(&self) -> &Path {
        self.staging.path()
    }

    pub(crate) fn finish(self, manifest: &impl serde::Serialize) -> Result<()> {
        let json = serde_json::to_string(manifest)?;
        fs::write(self.directory().join("manifest.json"), &json)?;
        let html = include_str!("export_review.html").replacen(
            "{{MANIFEST}}",
            &json.replace('<', "\\u003c"),
            1,
        );
        fs::write(self.directory().join("index.html"), html)?;
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            use rustix::fs::{CWD, RenameFlags, renameat_with};
            renameat_with(
                CWD,
                self.directory(),
                CWD,
                &self.path,
                RenameFlags::NOREPLACE,
            )
            .map_err(std::io::Error::from)?;
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        fs::rename(self.directory(), &self.path)?;
        let _ = self.staging.keep();
        Ok(())
    }
}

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
    let staged = stage_png(directory, raster, bits)?;
    persist_png(project, directory, name, staged)
}

pub(crate) fn stage_png(
    directory: &Path,
    raster: &Raster,
    bits: Option<u8>,
) -> Result<tempfile::NamedTempFile> {
    let mut staged = crate::storage::staging_file(directory)?;
    let options = ExportOptions {
        bits,
        ..Default::default()
    };
    export::encode(
        raster,
        &export::Encoding::new(OutputFormat::Png, &options)?,
        90,
        &options,
        &Metadata::default(),
        staged.as_file_mut(),
    )?;
    Ok(staged)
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
