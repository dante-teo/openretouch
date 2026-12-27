use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
};

use crate::{
    Project, assets, resource,
    storage::{INSPECTION, RENDER_CACHE, REVIEW_CACHE, cache_name, inspection_name, staging_file},
};

pub(crate) const CACHE_LIMIT: u64 = 1_000_000_000;

#[cfg(not(test))]
pub(crate) fn root() -> PathBuf {
    let absolute_env = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.parent().is_some())
    };
    if let Some(directory) = absolute_env("OPENRETOUCH_CACHE_DIR") {
        return directory;
    }
    #[cfg(target_os = "macos")]
    let directory = absolute_env("HOME").map(|home| home.join("Library/Caches"));
    #[cfg(not(target_os = "macos"))]
    let directory = absolute_env("XDG_CACHE_HOME")
        .or_else(|| absolute_env("HOME").map(|home| home.join(".cache")));
    let fallback = || {
        #[cfg(any(target_vendor = "apple", target_os = "linux"))]
        {
            std::env::temp_dir().join(format!("openretouch-{}", unsafe { libc::geteuid() }))
        }
        #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
        {
            std::env::temp_dir().join("openretouch")
        }
    };
    directory.map_or_else(fallback, |path| path.join("openretouch"))
}

fn category_limit(directory: &str) -> Option<u64> {
    let limit = match directory {
        RENDER_CACHE => resource::cache_limit().ok()??,
        REVIEW_CACHE => resource::review_cache_limit().ok()?,
        INSPECTION => resource::inspection_limit().ok()?,
        _ => return None,
    };
    Some(limit.min(CACHE_LIMIT))
}

pub(crate) fn read(path: &Path) -> Option<File> {
    let directory = path.parent()?;
    if category_limit(directory.file_name()?.to_str()?)? == 0 {
        return None;
    }
    assets::open_regular(
        directory.parent()?,
        &Path::new(directory.file_name()?).join(path.file_name()?),
    )
    .ok()
}

pub(crate) fn used(file: &File) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().is_ok_and(|metadata| metadata.nlink() == 1) {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
    }
}

pub(crate) fn fits(path: &Path, bytes: usize) -> bool {
    path.parent()
        .and_then(Path::file_name)
        .and_then(|name| category_limit(name.to_str()?))
        .is_some_and(|limit| bytes as u64 <= limit)
}

pub(crate) fn real_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(directory) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if directory.symlink_metadata()?.is_dir() {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "unsafe cache directory",
                ))
            }
        }
        Err(error) => Err(error),
    }
}

pub(crate) fn prepare(directory: &Path) -> io::Result<()> {
    let base = directory.parent().expect("cache category has a parent");
    fs::create_dir_all(base.parent().expect("cache root has a parent"))?;
    real_directory(base)?;
    real_directory(directory)
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
mod disk {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    use rustix::fs::{
        AtFlags, Dir, FileType, Mode, OFlags, Stat, openat, renameat, statat, unlinkat,
    };

    use super::*;

    const CATEGORIES: [&str; 3] = [RENDER_CACHE, REVIEW_CACHE, INSPECTION];

    struct Entry {
        category: usize,
        name: std::ffi::OsString,
        stat: Stat,
    }

    impl Entry {
        fn bytes(&self) -> u64 {
            self.stat.st_size.max(0) as u64
        }
    }

    fn is_payload(category: &str, name: &str) -> bool {
        if category == INSPECTION {
            inspection_name(name)
        } else {
            cache_name(category, name)
        }
    }

    fn same_entry(parent: &File, name: &OsStr, old: &Stat) -> bool {
        statat(parent, name, AtFlags::SYMLINK_NOFOLLOW).is_ok_and(|current| {
            current.st_dev == old.st_dev
                && current.st_ino == old.st_ino
                && current.st_nlink == 1
                && current.st_size == old.st_size
                && FileType::from_raw_mode(current.st_mode) == FileType::RegularFile
        })
    }

    struct Reservation {
        directories: Vec<Option<File>>,
        target: usize,
        prior: Option<Stat>,
        lock: File,
    }

    fn reserve(
        path: &Path,
        bytes: u64,
        global_limit: u64,
        protected: &[PathBuf],
    ) -> io::Result<Option<Reservation>> {
        let directory = path.parent().expect("cache file has a directory");
        let base = directory.parent().expect("cache category has a parent");
        let category = directory
            .file_name()
            .and_then(OsStr::to_str)
            .unwrap_or_default();
        let name = path.file_name().expect("cache file has a name");
        let Some(target) = CATEGORIES
            .iter()
            .position(|candidate| *candidate == category)
        else {
            return Ok(None);
        };
        let limit = category_limit(category)
            .unwrap_or_default()
            .min(global_limit);
        if limit == 0 || bytes > limit || protected.iter().any(|source| source == path) {
            return Ok(None);
        }
        prepare(directory)?;
        let root = Project::read_directory(base)?;
        let lock = File::from(openat(
            &root,
            "budget.lock",
            OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::WRONLY | OFlags::CLOEXEC,
            Mode::RUSR | Mode::WUSR,
        )?);
        if !lock.metadata()?.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unsafe cache lock",
            ));
        }
        lock.lock()?;

        let mut entries = Vec::new();
        let mut directories = Vec::with_capacity(CATEGORIES.len());
        let mut total = bytes;
        let mut in_category = bytes;
        let mut prior = None;
        for (index, kind) in CATEGORIES.into_iter().enumerate() {
            let parent = match openat(
                &root,
                kind,
                OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::DIRECTORY | OFlags::CLOEXEC,
                Mode::empty(),
            ) {
                Ok(file) => File::from(file),
                Err(rustix::io::Errno::NOENT) => {
                    directories.push(None);
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            for entry in Dir::read_from(&parent)? {
                let entry = entry?;
                let entry = OsStr::from_bytes(entry.file_name().to_bytes());
                if !entry.to_str().is_some_and(|name| is_payload(kind, name)) {
                    continue;
                }
                let stat = statat(&parent, entry, AtFlags::SYMLINK_NOFOLLOW)?;
                let safe = FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile
                    && stat.st_nlink == 1
                    && !protected
                        .iter()
                        .any(|path| *path == base.join(kind).join(entry));
                if index == target && entry == name {
                    if !safe {
                        return Ok(None);
                    }
                    prior = Some(stat);
                } else if FileType::from_raw_mode(stat.st_mode) == FileType::RegularFile {
                    let entry = Entry {
                        category: index,
                        name: entry.to_owned(),
                        stat,
                    };
                    total = total.saturating_add(entry.bytes());
                    if index == target {
                        in_category = in_category.saturating_add(entry.bytes());
                    }
                    if safe {
                        entries.push(entry);
                    }
                }
            }
            directories.push(Some(parent));
        }
        entries.sort_unstable_by(|a, b| {
            (a.stat.st_mtime, a.stat.st_mtime_nsec, a.category, &a.name).cmp(&(
                b.stat.st_mtime,
                b.stat.st_mtime_nsec,
                b.category,
                &b.name,
            ))
        });
        for entry in entries {
            if total <= global_limit && in_category <= limit {
                break;
            }
            if total <= global_limit && entry.category != target {
                continue;
            }
            let parent = directories[entry.category]
                .as_ref()
                .expect("scanned cache category");
            if same_entry(parent, &entry.name, &entry.stat) {
                unlinkat(parent, &entry.name, AtFlags::empty())?;
                total -= entry.bytes();
                if entry.category == target {
                    in_category -= entry.bytes();
                }
            }
        }
        if total > global_limit || in_category > limit {
            return Ok(None);
        }
        Ok(Some(Reservation {
            directories,
            target,
            prior,
            lock,
        }))
    }

    pub(crate) fn write(
        project: &Project,
        path: &Path,
        header: &[u8],
        bytes: u64,
        write_body: impl FnOnce(&mut File) -> io::Result<()>,
    ) -> io::Result<()> {
        let Some(reservation) = reserve(
            path,
            header.len() as u64 + bytes,
            CACHE_LIMIT,
            &reference_paths(project)?,
        )?
        else {
            return Ok(());
        };
        let directory = path.parent().expect("cache file has a directory");
        let parent = reservation.directories[reservation.target]
            .as_ref()
            .expect("destination directory");
        let name = path.file_name().expect("cache filename");
        let mut staged = staging_file(directory)?;
        staged.write_all(header)?;
        write_body(staged.as_file_mut())?;
        if staged.as_file().metadata()?.len() != header.len() as u64 + bytes {
            return Err(io::Error::other("incomplete cache entry"));
        }
        match reservation.prior {
            Some(old) if same_entry(parent, name, &old) => {}
            None if matches!(
                statat(parent, name, AtFlags::SYMLINK_NOFOLLOW),
                Err(rustix::io::Errno::NOENT)
            ) => {}
            _ => return Ok(()),
        }
        renameat(
            parent,
            staged.path().file_name().expect("stage name"),
            parent,
            name,
        )?;
        Ok(())
    }

    fn reference_paths(project: &Project) -> io::Result<Vec<PathBuf>> {
        let paths = (|| {
            project
                .db
                .prepare_cached("SELECT source_path FROM photos WHERE mode = 'reference'")?
                .query_map([], |row| row.get::<_, String>(0).map(PathBuf::from))?
                .collect::<rusqlite::Result<_>>()
        })();
        paths.map_err(io::Error::other)
    }

    pub(super) fn inspection_lock(
        project: &Project,
        path: &Path,
        bytes: u64,
    ) -> crate::Result<File> {
        reserve(path, bytes, CACHE_LIMIT, &reference_paths(project)?)?
            .map(|reservation| reservation.lock)
            .ok_or_else(|| crate::Error::new(
                crate::ErrorCode::Unsupported,
                "automatic evidence exceeds the available cache budget; supply an explicit output directory",
            ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        #[ignore = "integration: platform disk cache"]
        fn rotation_evicts_oldest_across_cache_categories() {
            let cache = tempfile::tempdir().unwrap();
            let first = cache.path().join(RENDER_CACHE).join("a".repeat(64));
            let second = cache.path().join(REVIEW_CACHE).join("b".repeat(64));
            let next = cache
                .path()
                .join(INSPECTION)
                .join(format!("alignment-{}.png", "c".repeat(64)));
            for path in [&first, &second] {
                prepare(path.parent().unwrap()).unwrap();
                fs::write(path, b"123456").unwrap();
            }
            File::options()
                .write(true)
                .open(&first)
                .unwrap()
                .set_modified(std::time::SystemTime::UNIX_EPOCH)
                .unwrap();
            let reservation = reserve(&next, 6, 12, &[]).unwrap().unwrap();
            assert!(!first.exists());
            assert!(second.exists());
            fs::write(next, b"123456").unwrap();
            drop(reservation);
        }
    }
}

#[cfg(any(target_vendor = "apple", target_os = "linux"))]
pub(crate) fn write(project: &Project, path: &Path, header: &[u8], body: &[u8]) -> io::Result<()> {
    disk::write(project, path, header, body.len() as u64, |file| {
        file.write_all(body)
    })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use disk::write as write_stream;

#[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
pub(crate) fn write(
    _project: &Project,
    _path: &Path,
    _header: &[u8],
    _body: &[u8],
) -> io::Result<()> {
    Ok(())
}

pub(crate) fn inspection_lock(
    project: &Project,
    directory: &Path,
    path: &Path,
    bytes: u64,
) -> crate::Result<Option<File>> {
    if directory != project.review_artifact_directory() {
        return Ok(None);
    }
    #[cfg(any(target_vendor = "apple", target_os = "linux"))]
    return disk::inspection_lock(project, path, bytes).map(Some);

    #[cfg(not(any(target_vendor = "apple", target_os = "linux")))]
    {
        let _ = (path, bytes);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "automatic inspection storage requires macOS or Linux",
        )
        .into())
    }
}
