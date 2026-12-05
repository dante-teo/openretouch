use std::{io, path::Path};

use crate::assets;

pub(crate) const RENDER_CACHE: &str = "cache-v1";
pub(crate) const REVIEW_CACHE: &str = "review-cache-v1";
pub(crate) const INSPECTION: &str = "inspection-v1";
pub(crate) const TEMP_PREFIX: &str = ".openretouch-stage-";

pub(crate) fn cache_name(directory: &str, name: &str) -> bool {
    assets::is_digest(name)
        || (directory == RENDER_CACHE
            && name
                .strip_prefix(crate::model::SOURCE_CACHE_PREFIX)
                .is_some_and(assets::is_digest))
        || (directory == REVIEW_CACHE
            && name
                .strip_prefix("artifact-")
                .is_some_and(assets::is_digest))
}

pub(crate) fn inspection_name(name: &str) -> bool {
    fn hex(text: &str, len: usize) -> bool {
        text.len() == len && text.bytes().all(|c| c.is_ascii_hexdigit())
    }
    let Some(stem) = name.strip_suffix(".png") else {
        return false;
    };
    let stem = stem
        .rsplit_once("-variant-")
        .filter(|(_, digest)| assets::is_digest(digest))
        .map_or(stem, |(stem, _)| stem);
    let stem = stem.strip_suffix("-unresolved").unwrap_or(stem);
    if let Some(key) = stem.strip_prefix("review-contact-") {
        hex(key, 20)
    } else if let Some(key) = stem
        .strip_prefix("alignment-")
        .or_else(|| stem.strip_prefix("comparison-"))
    {
        assets::is_digest(key)
    } else if let Some(key) = stem.strip_prefix("correction-") {
        hex(key, 24)
    } else if let Some(key) = stem.strip_prefix("review-") {
        key.split_once('-')
            .is_some_and(|(finding, digest)| hex(finding, 24) && hex(digest, 12))
    } else {
        false
    }
}

pub(crate) fn staging_file(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .tempfile_in(directory)
}
