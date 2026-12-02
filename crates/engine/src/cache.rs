use std::{
    fs::{self, File},
    io::{self, Write},
    path::Path,
};

use crate::{
    package, resource,
    storage::{RENDER_CACHE, REVIEW_CACHE, cache_name, inspection_name, staging_file},
};

fn limit(directory: &Path) -> Option<u64> {
    match directory.file_name()?.to_str()? {
        RENDER_CACHE => resource::cache_limit().ok().flatten(),
        REVIEW_CACHE => resource::review_cache_limit().ok(),
        _ => None,
    }
}

pub(crate) fn read(path: &Path) -> Option<File> {
    let directory = path.parent()?;
    if limit(directory)? == 0 {
        return None;
    }
    package::open_regular(
        directory.parent()?,
        &Path::new(directory.file_name()?).join(path.file_name()?),
    )
    .ok()
}

pub(crate) fn used(file: &File) {
    if file.metadata().is_ok_and(|metadata| single_link(&metadata)) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

pub(crate) fn fits(path: &Path, bytes: usize) -> bool {
    path.parent()
        .and_then(limit)
        .is_some_and(|limit| bytes as u64 <= limit)
}

pub(crate) fn real_directory(directory: &Path) -> io::Result<()> {
    match fs::create_dir(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if directory.symlink_metadata()?.is_dir() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsafe storage directory",
                ))
            }
        }
        Err(error) => Err(error),
    }
}

fn budget_lock(directory: &Path) -> io::Result<(File, File)> {
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    {
        use rustix::fs::{Mode, OFlags, openat};
        let parent = crate::Project::read_directory(directory)?;
        let file = File::from(openat(
            &parent,
            "budget.lock",
            OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        if !file.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe budget lock",
            ));
        }
        file.lock()?;
        Ok((parent, file))
    }
    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    {
        let _ = directory;
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "safe storage budgets require macOS or Linux",
        ))
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(crate) fn write(
    project: &crate::Project,
    path: &Path,
    header: &[u8],
    body: &[u8],
) -> io::Result<()> {
    use rustix::fs::{AtFlags, Dir, FileType, renameat, statat, unlinkat};
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let Some(directory) = path.parent() else {
        return Ok(());
    };
    let Some(limit) = limit(directory) else {
        return Ok(());
    };
    let bytes = (header.len() + body.len()) as u64;
    if limit == 0 || bytes > limit {
        return Ok(());
    }
    let name = directory
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    real_directory(directory)?;
    let (parent, _lock) = budget_lock(directory)?;
    let mut used = bytes;
    let mut evict = Vec::new();
    let mut references = project
        .db
        .prepare_cached("SELECT source_path FROM photos WHERE mode = 'reference'")
        .map_err(io::Error::other)?;
    let protected = references
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(io::Error::other)?
        .collect::<rusqlite::Result<std::collections::BTreeSet<_>>>()
        .map_err(io::Error::other)?;
    let filename = path.file_name().expect("cache path has a name");
    let mut destination = None;
    for entry in Dir::read_from(&parent)? {
        let entry = entry?;
        let entry = OsStr::from_bytes(entry.file_name().to_bytes());
        if !entry.to_str().is_some_and(|file| cache_name(name, file)) {
            continue;
        }
        let stat = statat(&parent, entry, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(stat.st_mode) != FileType::RegularFile
            || stat.st_nlink != 1
            || directory
                .join(entry)
                .to_str()
                .is_some_and(|path| protected.contains(path))
        {
            if entry == filename {
                return Ok(());
            }
            continue;
        }
        if entry == filename {
            destination = Some(stat);
        } else {
            used = used.saturating_add(stat.st_size.max(0) as u64);
            evict.push(((stat.st_mtime, stat.st_mtime_nsec), entry.to_owned(), stat));
        }
    }
    evict.sort_unstable_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    let same_entry = |name: &OsStr, old: &rustix::fs::Stat| {
        statat(&parent, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|current| {
            current.st_mode == old.st_mode
                && current.st_dev == old.st_dev
                && current.st_ino == old.st_ino
                && current.st_nlink == 1
                && (current.st_ctime, current.st_ctime_nsec) == (old.st_ctime, old.st_ctime_nsec)
        })
    };
    for (_, entry, stat) in evict {
        if used <= limit {
            break;
        }
        if same_entry(&entry, &stat) {
            // Readers holding this immutable file can finish after the unlink.
            unlinkat(&parent, &entry, AtFlags::empty())?;
            used -= stat.st_size.max(0) as u64;
        }
    }
    if used > limit {
        return Ok(());
    }
    let mut staged = staging_file(directory)?;
    staged.write_all(header)?;
    staged.write_all(body)?;
    match destination {
        Some(stat) if same_entry(filename, &stat) => {}
        None if matches!(
            statat(&parent, filename, AtFlags::SYMLINK_NOFOLLOW),
            Err(rustix::io::Errno::NOENT)
        ) => {}
        _ => return Ok(()),
    }
    renameat(
        &parent,
        staged.path().file_name().expect("stage has a name"),
        &parent,
        filename,
    )?;
    Ok(())
}

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
pub(crate) fn write(
    _project: &crate::Project,
    _path: &Path,
    _header: &[u8],
    _body: &[u8],
) -> io::Result<()> {
    Ok(())
}

#[cfg(unix)]
fn single_link(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    metadata.nlink() == 1
}

#[cfg(not(unix))]
fn single_link(_metadata: &fs::Metadata) -> bool {
    false
}

pub(crate) fn inspection_lock(
    project: &crate::Project,
    directory: &Path,
    path: &Path,
    bytes: u64,
) -> crate::Result<Option<File>> {
    if directory != project.review_artifact_directory() {
        return Ok(None);
    }
    let (_, lock) = budget_lock(directory)?;
    let limit = resource::inspection_limit()?;
    let mut used = bytes;
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        if entry.path() != path && entry.file_name().to_str().is_some_and(inspection_name) {
            let metadata = entry.path().symlink_metadata()?;
            if metadata.is_file() {
                used = used.saturating_add(metadata.len());
            }
        }
    }
    if used > limit {
        return Err(crate::Error::new(
            crate::ErrorCode::Unsupported,
            format!(
                "automatic evidence would exceed its {limit}-byte project budget. Reclaim inspection files or supply an explicit output directory."
            ),
        ));
    }
    Ok(Some(lock))
}
