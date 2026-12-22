//! Content-addressed SHA-256 disk blob store for immutable published snapshots.
//!
//! Layout: `<root>/<first-2-hex>/<64-hex-sha256>.json`
//! All writes are atomic (`temp file in same directory -> sync_all -> rename`)
//! and all reads verify regular-file metadata (no symlinks), size bounds, and
//! full SHA-256 digest integrity before returning bytes.

use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use ring::digest::{SHA256, digest};

use crate::{PublishSnapshot, WorkshareError, compute_elements_sha256};

/// Maximum allowed snapshot blob payload size (32 MiB).
pub const MAX_BLOB_BYTES: usize = 32 * 1024 * 1024;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobMetadata {
    pub blob_sha256: String,
    pub size_bytes: usize,
}

#[derive(Debug, Clone)]
pub struct SnapshotBlobStore {
    root: PathBuf,
}

impl SnapshotBlobStore {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, WorkshareError> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(&root).map_err(|e| WorkshareError::Persistence(format!("create blob root failed: {e}")))?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Serialize and atomically store a `PublishSnapshot` under its SHA-256 content digest.
    pub fn put_snapshot(&self, snapshot: &PublishSnapshot) -> Result<BlobMetadata, WorkshareError> {
        let bytes =
            serde_json::to_vec(snapshot).map_err(|e| WorkshareError::Persistence(format!("serialize snapshot blob failed: {e}")))?;
        self.put_bytes(&bytes)
    }

    /// Atomically store raw bytes under their SHA-256 hex digest.
    pub fn put_bytes(&self, bytes: &[u8]) -> Result<BlobMetadata, WorkshareError> {
        if bytes.len() > MAX_BLOB_BYTES {
            return Err(WorkshareError::InvalidInput(format!(
                "snapshot blob size {} exceeds maximum {} bytes",
                bytes.len(),
                MAX_BLOB_BYTES
            )));
        }
        let blob_sha256 = sha256_hex(bytes);
        let final_path = self.blob_path(&blob_sha256)?;
        let parent = final_path.parent().ok_or_else(|| WorkshareError::Persistence("blob path missing parent directory".to_string()))?;
        fs::create_dir_all(parent).map_err(|e| WorkshareError::Persistence(format!("create blob shard dir failed: {e}")))?;

        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(".{blob_sha256}.tmp.{}.{seq}", std::process::id());
        let tmp_path = parent.join(tmp_name);

        let write_result = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp_path)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&tmp_path, &final_path)?;
            #[cfg(unix)]
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path);
            return Err(WorkshareError::Persistence(format!("atomic blob write failed: {err}")));
        }

        Ok(BlobMetadata { blob_sha256, size_bytes: bytes.len() })
    }

    /// Read and cryptographically verify raw blob bytes by their 64-char lowercase hex SHA-256 digest.
    pub fn get_bytes(&self, blob_sha256: &str) -> Result<Vec<u8>, WorkshareError> {
        let path = self.blob_path(blob_sha256)?;
        if let Ok(root_meta) = fs::symlink_metadata(&self.root)
            && !root_meta.file_type().is_dir()
        {
            return Err(WorkshareError::Persistence("blob root is not a real directory".to_string()));
        }
        if let Some(parent) = path.parent()
            && let Ok(parent_meta) = fs::symlink_metadata(parent)
            && !parent_meta.file_type().is_dir()
        {
            return Err(WorkshareError::Persistence("blob shard directory is not a real directory".to_string()));
        }
        let mut opts = OpenOptions::new();
        opts.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            if let Some(flag) = o_nofollow_flag() {
                opts.custom_flags(flag);
            }
        }
        let file = opts.open(&path).map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                WorkshareError::SnapshotNotFound(format!("blob {blob_sha256}"))
            } else {
                WorkshareError::Persistence(format!("open blob failed: {e}"))
            }
        })?;
        let meta = file.metadata().map_err(|e| WorkshareError::Persistence(format!("fstat blob failed: {e}")))?;
        if !meta.file_type().is_file() {
            return Err(WorkshareError::Persistence("blob path is not a regular file".to_string()));
        }
        if meta.len() > MAX_BLOB_BYTES as u64 {
            return Err(WorkshareError::Persistence(format!("stored blob exceeds maximum allowed size ({MAX_BLOB_BYTES} bytes)")));
        }
        let mut bytes = Vec::with_capacity(meta.len() as usize);
        file.take(MAX_BLOB_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| WorkshareError::Persistence(format!("read blob failed: {e}")))?;
        if bytes.len() > MAX_BLOB_BYTES {
            return Err(WorkshareError::Persistence(format!("stored blob exceeds maximum allowed size ({MAX_BLOB_BYTES} bytes)")));
        }
        let actual = sha256_hex(&bytes);
        if actual != blob_sha256 {
            return Err(WorkshareError::Persistence(format!("blob integrity mismatch: expected {blob_sha256}, computed {actual}")));
        }
        Ok(bytes)
    }

    /// Read, verify blob SHA-256, deserialize `PublishSnapshot`, and verify internal element SHA-256.
    pub fn get_snapshot(&self, blob_sha256: &str) -> Result<PublishSnapshot, WorkshareError> {
        let bytes = self.get_bytes(blob_sha256)?;
        let snap: PublishSnapshot =
            serde_json::from_slice(&bytes).map_err(|e| WorkshareError::Persistence(format!("deserialize snapshot blob failed: {e}")))?;
        let expected_elem_hash = compute_elements_sha256(&snap.elements)?;
        if snap.sha256 != expected_elem_hash {
            return Err(WorkshareError::Persistence(format!(
                "snapshot element integrity mismatch: header {}, computed {}",
                snap.sha256, expected_elem_hash
            )));
        }
        Ok(snap)
    }

    pub fn exists(&self, blob_sha256: &str) -> Result<bool, WorkshareError> {
        let path = self.blob_path(blob_sha256)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) => Ok(meta.file_type().is_file()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(WorkshareError::Persistence(format!("stat blob failed: {e}"))),
        }
    }

    /// Resolve a strictly validated 64-char lowercase hex SHA-256 digest to its sharded disk path.
    pub fn blob_path(&self, blob_sha256: &str) -> Result<PathBuf, WorkshareError> {
        if !is_valid_sha256_hex(blob_sha256) {
            return Err(WorkshareError::InvalidInput("blob_sha256 must be exactly 64 lowercase ASCII hex characters".to_string()));
        }
        let prefix = &blob_sha256[..2];
        Ok(self.root.join(prefix).join(format!("{blob_sha256}.json")))
    }
}

#[cfg(unix)]
fn o_nofollow_flag() -> Option<i32> {
    #[cfg(all(target_os = "linux", any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64")))]
    {
        Some(0x0002_0000)
    }
    #[cfg(all(target_os = "linux", any(target_arch = "aarch64", target_arch = "arm")))]
    {
        Some(0x0001_0000)
    }
    #[cfg(any(target_os = "macos", target_os = "ios", target_os = "freebsd", target_os = "openbsd", target_os = "netbsd"))]
    {
        Some(0x0100)
    }
    #[cfg(not(any(
        all(
            target_os = "linux",
            any(target_arch = "x86_64", target_arch = "x86", target_arch = "riscv64", target_arch = "aarch64", target_arch = "arm")
        ),
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "openbsd",
        target_os = "netbsd"
    )))]
    {
        None
    }
}

pub fn is_valid_sha256_hex(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let d = digest(&SHA256, bytes);
    let mut out = String::with_capacity(64);
    for b in d.as_ref() {
        out.push_str(&format!("{b:02x}"));
    }
    out
}
