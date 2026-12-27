//! Disposable L1 bar cache.
//!
//! Cache files are versioned, fingerprinted against the source `.scid`
//! (path, size, mtime, schema) and written atomically. Corruption or mismatch
//! is a cache miss; the canonical `.scid` is re-read. Disable with
//! `--no-cache` or `LEVIATHAN_NO_CACHE=1`.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use sha2::{Digest, Sha256};

use crate::scid::BarColumns;

const CACHE_MAGIC: &[u8; 8] = b"LVCACHE1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceFingerprint {
    pub path: String,
    pub size: u64,
    pub mtime_ns: u128,
    pub start: usize,
    pub limit: Option<usize>,
}

impl SourceFingerprint {
    pub fn from_path(path: &Path, start: usize, limit: Option<usize>) -> Result<Self, String> {
        let md = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let mtime_ns = md
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        Ok(Self {
            path: path.display().to_string(),
            size: md.len(),
            mtime_ns,
            start,
            limit,
        })
    }

    pub fn digest(&self) -> String {
        let mut h = Sha256::new();
        h.update(self.path.as_bytes());
        h.update(self.size.to_le_bytes());
        h.update(self.mtime_ns.to_le_bytes());
        h.update((self.start as u64).to_le_bytes());
        h.update(self.limit.unwrap_or(usize::MAX).to_le_bytes());
        h.update(b"leviathan-cache-v1");
        format!("{:x}", h.finalize())
    }

    pub fn cache_write(&self, cache_dir: &Path, bars: &BarColumns) -> Result<PathBuf, String> {
        fs::create_dir_all(cache_dir).map_err(|e| format!("{}: {e}", cache_dir.display()))?;
        let digest = self.digest();
        let final_path = cache_dir.join(format!("{digest}.nvc"));
        let tmp_path = cache_dir.join(format!("{digest}.nvc.tmp"));
        let mut f =
            fs::File::create(&tmp_path).map_err(|e| format!("{}: {e}", tmp_path.display()))?;
        f.write_all(CACHE_MAGIC).map_err(|e| e.to_string())?;
        f.write_all(digest.as_bytes()).map_err(|e| e.to_string())?;
        let n = bars.len() as u64;
        f.write_all(&n.to_le_bytes()).map_err(|e| e.to_string())?;
        let cols: [&Vec<f64>; 8] = [
            &bars.open,
            &bars.high,
            &bars.low,
            &bars.close,
            &bars.volume,
            &bars.buy_vol,
            &bars.sell_vol,
            &bars.num_trades,
        ];
        let ts_bytes =
            unsafe { std::slice::from_raw_parts(bars.ts.as_ptr() as *const u8, bars.ts.len() * 8) };
        f.write_all(ts_bytes).map_err(|e| e.to_string())?;
        for col in cols {
            let bytes =
                unsafe { std::slice::from_raw_parts(col.as_ptr() as *const u8, col.len() * 8) };
            f.write_all(bytes).map_err(|e| e.to_string())?;
        }
        f.flush().map_err(|e| e.to_string())?;
        drop(f);
        // Atomic replace; tolerate concurrent writer on Windows.
        if let Err(e) = fs::rename(&tmp_path, &final_path) {
            let _ = fs::remove_file(&tmp_path);
            if !final_path.exists() {
                return Err(format!("cache rename failed: {e}"));
            }
        }
        Ok(final_path)
    }

    pub fn try_read(reader: &Path, expected_digest: &str) -> Option<BarColumns> {
        let data = fs::read(reader).ok()?;
        if data.len() < 80 || &data[0..8] != CACHE_MAGIC {
            return None;
        }
        if std::str::from_utf8(&data[8..72]).ok()? != expected_digest {
            return None;
        }
        let n = u64::from_le_bytes(data[72..80].try_into().ok()?) as usize;
        let col_bytes = n.checked_mul(8)?;
        let expected_len = 80usize.checked_add(col_bytes.checked_mul(9)?)?;
        if data.len() != expected_len {
            return None;
        }
        let read_i64 = |off: usize| -> Vec<i64> {
            data[off..off + col_bytes]
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| i64::from_le_bytes(*c))
                .collect()
        };
        let read_f64 = |off: usize| -> Vec<f64> {
            data[off..off + col_bytes]
                .as_chunks::<8>()
                .0
                .iter()
                .map(|c| f64::from_le_bytes(*c))
                .collect()
        };
        let ts = read_i64(80);
        let mut base = 80 + col_bytes;
        let mut next = || {
            let v = read_f64(base);
            base += col_bytes;
            v
        };
        Some(BarColumns {
            ts,
            open: next(),
            high: next(),
            low: next(),
            close: next(),
            volume: next(),
            buy_vol: next(),
            sell_vol: next(),
            num_trades: next(),
        })
    }
}

pub fn cache_enabled(no_cache_flag: bool) -> bool {
    if no_cache_flag {
        return false;
    }
    !matches!(
        std::env::var("LEVIATHAN_NO_CACHE").as_deref(),
        Ok("1") | Ok("true") | Ok("TRUE")
    )
}

pub fn default_cache_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("LEVIATHAN_CACHE_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir);
        }
    }
    PathBuf::from(".leviathan-cache")
}
