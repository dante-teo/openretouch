use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};

use crate::{
    Project, Result, cache,
    color::{Pixel, Raster},
    render_profile, storage,
};

fn rgb8([r, g, b, _]: Pixel) -> [u8; 3] {
    [r, g, b].map(|v| (v * 255.).round() as u8)
}

fn unpack([r, g, b]: [u8; 3]) -> Pixel {
    [r, g, b, 255].map(|v| f32::from(v) / 255.)
}

pub(super) fn packs_exactly(p: Pixel) -> bool {
    unpack(rgb8(p)).map(f32::to_bits) == p.map(f32::to_bits)
}

pub(super) fn read_row(input: &mut impl Read, row: &mut [Pixel], packed: bool) -> io::Result<()> {
    if !packed {
        return input.read_exact(bytemuck::cast_slice_mut(row));
    }
    let mut bytes = [[0; 3]; 1024];
    for chunk in row.chunks_mut(bytes.len()) {
        let rgb = &mut bytes[..chunk.len()];
        input.read_exact(bytemuck::cast_slice_mut(rgb))?;
        for (out, &pixel) in chunk.iter_mut().zip(rgb.iter()) {
            *out = unpack(pixel);
        }
    }
    Ok(())
}

fn stamp(hash: &mut blake3::Hasher, path: &Path) -> io::Result<()> {
    let record = path.metadata()?;
    if !record.is_file() {
        return Err(io::Error::other("expected a runtime file"));
    }
    hash.update(path.as_os_str().as_encoded_bytes());
    hash.update(&record.dev().to_le_bytes());
    hash.update(&record.ino().to_le_bytes());
    hash.update(&record.len().to_le_bytes());
    hash.update(&record.mtime().to_le_bytes());
    hash.update(&record.mtime_nsec().to_le_bytes());
    hash.update(&record.ctime().to_le_bytes());
    hash.update(&record.ctime_nsec().to_le_bytes());
    Ok(())
}

fn entries(directory: &Path) -> io::Result<Vec<PathBuf>> {
    let mut paths = fs::read_dir(directory)?
        .map(|e| e.map(|e| e.path()))
        .collect::<io::Result<Vec<_>>>()?;
    paths.sort_unstable();
    Ok(paths)
}

fn stamp_tree(hash: &mut blake3::Hasher, directory: &Path, depth: usize) -> io::Result<()> {
    if depth == 0 {
        return Err(io::Error::other("unrecognized runtime layout"));
    }
    for path in entries(directory)? {
        if matches!(
            path.file_name().and_then(|n| n.to_str()),
            Some(".cache" | "__pycache__")
        ) {
            continue;
        }
        if path.symlink_metadata()?.is_dir() {
            stamp_tree(hash, &path, depth - 1)?;
        } else {
            stamp(hash, &path)?;
        }
    }
    Ok(())
}

fn installation(root: &Path) -> io::Result<blake3::Hash> {
    let mut hash = blake3::Hasher::new();
    stamp(&mut hash, &root.join(".venv/bin/python"))?;
    stamp_tree(&mut hash, &root.join("model"), 8)?;
    let lib = root.join(".venv/lib");
    if lib.try_exists()? {
        for python in entries(&lib)? {
            let packages = python.join("site-packages");
            if !packages.is_dir() {
                continue;
            }
            for path in entries(&packages)? {
                if path.extension().is_some_and(|e| e == "dist-info") {
                    for name in ["METADATA", "RECORD", "direct_url.json"] {
                        let file = path.join(name);
                        if file.try_exists()? {
                            stamp(&mut hash, &file)?;
                        }
                    }
                } else if path
                    .file_name()
                    .is_some_and(|name| name == "kandinsky_image_sr")
                {
                    stamp_tree(&mut hash, &path, 8)?;
                }
            }
        }
    }
    Ok(hash.finalize())
}

pub(super) struct Entry {
    path: PathBuf,
    bytes: u64,
    root: PathBuf,
    installation: blake3::Hash,
    key: blake3::Hash,
}

impl Entry {
    pub(super) fn new(
        project: &Project,
        root: PathBuf,
        image: &Raster,
        target: (u32, u32),
        worker: super::Inference,
    ) -> Option<Self> {
        let bytes = u64::from(target.0) * u64::from(target.1) * 16;
        let directory = project.cache_root().join(storage::RENDER_CACHE);
        if !cache::fits(
            &directory.join("quality"),
            bytes as usize / 16 * 3 + blake3::OUT_LEN,
        ) {
            return None;
        }
        let installation = installation(&root).ok()?;
        let mut hash = blake3::Hasher::new();
        hash.update(b"openretouch-quality-worker-v2");
        hash.update(include_bytes!("../kandinsky.py"));
        hash.update(installation.as_bytes());
        for name in [
            "OPENRETOUCH_REQUIRE_GPU",
            "CUDA_VISIBLE_DEVICES",
            "PYTORCH_ENABLE_MPS_FALLBACK",
        ] {
            hash.update(format!("{name}={:?}", std::env::var_os(name)).as_bytes());
        }
        hash.update(&[worker.factor, worker.creativity]);
        for value in [image.width, image.height, target.0, target.1] {
            hash.update(&value.to_le_bytes());
        }
        hash.update(bytemuck::cast_slice(&image.pixels));
        let key = hash.finalize();
        Some(Self {
            path: directory.join(key.to_hex().as_str()),
            bytes,
            root,
            installation,
            key,
        })
    }

    fn hasher(&self) -> blake3::Hasher {
        blake3::Hasher::new_keyed(self.key.as_bytes())
    }

    pub(super) fn read(&self, project: &Project) -> Result<Option<(File, bool)>> {
        let Some(mut file) = cache::read(&self.path) else {
            return Ok(None);
        };
        let mut digest = [0; blake3::OUT_LEN];
        let Some(bytes) = file
            .metadata()
            .ok()
            .and_then(|m| m.len().checked_sub(digest.len() as u64))
        else {
            return Ok(None);
        };
        let packed = bytes == self.bytes / 16 * 3;
        if (!packed && bytes != self.bytes)
            || !cache::fits(&self.path, bytes as usize + digest.len())
            || file.read_exact(&mut digest).is_err()
        {
            return Ok(None);
        }
        let mut hash = self.hasher();
        let mut buffer = [0; 65536];
        let mut left = bytes;
        while left > 0 {
            project.check_render_cancellation()?;
            let chunk = left.min(buffer.len() as u64) as usize;
            if file.read_exact(&mut buffer[..chunk]).is_err() {
                return Ok(None);
            }
            hash.update(&buffer[..chunk]);
            left -= chunk as u64;
        }
        if hash.finalize().as_bytes() != &digest
            || file.seek(SeekFrom::Start(digest.len() as u64)).is_err()
        {
            return Ok(None);
        }
        cache::used(&file);
        render_profile::record_bytes("quality_cache_hit", bytes as usize);
        Ok(Some((file, packed)))
    }

    pub(super) fn save(self, project: &Project, packed: bool, mut file: File) {
        if installation(&self.root).ok() != Some(self.installation) {
            return;
        }
        let count = self.bytes / 16;
        let size = count * if packed { 3 } else { 16 };
        let _ = cache::write_stream(project, &self.path, &[0; blake3::OUT_LEN], size, |out| {
            file.rewind()?;
            let mut hash = self.hasher();
            let mut samples = vec![[0.; 4]; 4096];
            let mut rgb = vec![[0; 3]; 4096];
            let mut left = count as usize;
            while left > 0 {
                project
                    .check_render_cancellation()
                    .map_err(io::Error::other)?;
                let len = left.min(samples.len());
                let samples = &mut samples[..len];
                file.read_exact(bytemuck::cast_slice_mut(samples))?;
                let bytes = if packed {
                    for (out, &pixel) in rgb.iter_mut().zip(samples.iter()) {
                        *out = rgb8(pixel);
                    }
                    bytemuck::cast_slice(&rgb[..len])
                } else {
                    bytemuck::cast_slice(samples)
                };
                hash.update(bytes);
                out.write_all(bytes)?;
                left -= len;
            }
            out.rewind()?;
            out.write_all(hash.finalize().as_bytes())
        });
    }
}

#[test]
fn packed_storage_requires_bit_exact_opaque_channels() {
    let row: Vec<_> = (0..=255).map(|n| unpack([n, n / 2, 255 - n])).collect();
    assert!(row.iter().copied().all(packs_exactly));
    assert!(!packs_exactly([0.5, 0., 0., 1.]));
    assert!(!packs_exactly([0., 0., 0., 0.9]));
    let rgb: Vec<_> = row.iter().copied().map(rgb8).collect();
    let mut back = vec![[0.; 4]; 256];
    read_row(&mut bytemuck::cast_slice(&rgb), &mut back, true).unwrap();
    assert_eq!(row, back);
}
