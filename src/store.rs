//! Persistence of the download list (JSON, written atomically).

use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::config::Paths;
use crate::model::Download;

#[derive(Serialize, Deserialize, Default)]
struct StoredState {
    next_id: u64,
    downloads: Vec<Download>,
}

/// Writes a file atomically; on Unix it is only readable by the current user because it may
/// contain credentials and cookies.
pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, data).with_context(|| format!("writing {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).with_context(|| format!("replacing {}", path.display()))?;
    Ok(())
}

pub fn load(paths: &Paths) -> Result<(Vec<Download>, u64)> {
    match std::fs::read(&paths.state_file) {
        Ok(bytes) => {
            let stored: StoredState = serde_json::from_slice(&bytes)
                .with_context(|| format!("corrupted state file {}", paths.state_file.display()))?;
            let max_id = stored.downloads.iter().map(|d| d.id).max().unwrap_or(0);
            Ok((stored.downloads, stored.next_id.max(max_id + 1)))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok((Vec::new(), 1)),
        Err(e) => Err(e.into()),
    }
}

pub fn save(paths: &Paths, downloads: &[Download], next_id: u64) -> Result<()> {
    #[derive(Serialize)]
    struct Ref<'a> {
        next_id: u64,
        downloads: &'a [Download],
    }
    let bytes = serde_json::to_vec(&Ref { next_id, downloads })?;
    write_private(&paths.state_file, &bytes)
}
