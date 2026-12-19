use crate::storage::Store;
use rand::{rngs::OsRng, RngCore};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    path::Path,
};

fn load_hub_key_synced(path: &Path) -> std::io::Result<[u8; 32]> {
    load_hub_key_inner(path, true)
}
fn load_hub_key_inner(path: &Path, sync: bool) -> std::io::Result<[u8; 32]> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "hub key must be a regular, non-symlink file",
        ));
    }
    if meta.permissions().mode() & 0o777 != 0o600 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "existing hub key must have mode 0600",
        ));
    }
    let file = File::open(path)?;
    let opened = file.metadata()?;
    if meta.dev() != opened.dev() || meta.ino() != opened.ino() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "hub key changed while opening",
        ));
    }
    if opened.permissions().mode() & 0o777 != 0o600 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "existing hub key must have mode 0600",
        ));
    }
    let mut bytes = Vec::new();
    (&file).take(33).read_to_end(&mut bytes)?;
    if bytes.len() != 32 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "existing hub key must be exactly 32 bytes; refusing to rotate",
        ));
    }
    if sync {
        file.sync_all()?;
    }
    Ok(bytes.try_into().unwrap())
}
pub(super) fn load_or_bind_hub_key(store: &Store, path: &Path) -> std::io::Result<[u8; 32]> {
    store
        .bootstrap_hub_identity(
            || match fs::symlink_metadata(path) {
                Ok(_) => load_hub_key_synced(path),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    let mut key = [0; 32];
                    OsRng.fill_bytes(&mut key);
                    Ok(key)
                }
                Err(e) => Err(e),
            },
            |_| load_hub_key_synced(path),
            |key| publish_hub_key(path, key),
        )
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

fn publish_hub_key(path: &Path, key: &[u8; 32]) -> std::io::Result<[u8; 32]> {
    publish_hub_key_with(path, key, |_| Ok(()))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PublishCheckpoint {
    TempSynced,
    Linked,
    CollisionWinnerSynced,
}
fn publish_hub_key_with<F>(
    path: &Path,
    key: &[u8; 32],
    mut checkpoint: F,
) -> std::io::Result<[u8; 32]>
where
    F: FnMut(PublishCheckpoint) -> std::io::Result<()>,
{
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let name = path.file_name().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "hub key path has no filename",
        )
    })?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(0o600);
    let (mut file, temp_path) = loop {
        let candidate = parent.join(format!(
            ".{}.{}.tmp",
            name.to_string_lossy(),
            hex::encode(rand::random::<[u8; 8]>())
        ));
        match options.open(&candidate) {
            Ok(f) => break (f, candidate),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    };
    let result = (|| {
        file.write_all(key)?;
        file.sync_all()?;
        checkpoint(PublishCheckpoint::TempSynced)?;
        drop(file);
        let published = match fs::hard_link(&temp_path, path) {
            Ok(()) => {
                checkpoint(PublishCheckpoint::Linked)?;
                *key
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let winner = load_hub_key_synced(path)?;
                checkpoint(PublishCheckpoint::CollisionWinnerSynced)?;
                winner
            }
            Err(e) => return Err(e),
        };
        fs::remove_file(&temp_path)?;
        File::open(parent)?.sync_all()?;
        Ok(published)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod tests;
