use std::path::Path;

use crate::models::LinkPreviewData;

#[allow(dead_code)]
pub async fn fetch_link_preview(_url: String) -> Option<LinkPreviewData> {
    None
}

#[allow(dead_code)]
pub fn cache_dir_size_bytes(_dir: &Path) -> u64 {
    0
}

#[allow(dead_code)]
pub fn clear_media_cache_keep_active() -> anyhow::Result<u64> {
    Ok(0)
}
