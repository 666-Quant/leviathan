//! Sierra Chart `.scid` L1 reader.
//!
//! Layout: 56-byte header (`"SCID"`, u32 header_size, u32 record_size=40,
//! u32 version) followed by 40-byte little-endian records:
//! `i64 ts_us` (microseconds since 1899-12-30), `f32 OHLC`,
//! `u32 num_trades, total_vol, bid_vol, ask_vol`.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use memmap2::Mmap;
use serde::{Deserialize, Serialize};

pub const SCID_HEADER_LEN: usize = 56;
pub const SCID_RECORD_LEN: usize = 40;
/// 1899-12-30 00:00:00 UTC expressed in Unix epoch microseconds.
pub const SC_EPOCH_OFFSET_US: i64 = 2_209_161_600_000_000;

#[inline]
pub fn sc_us_to_unix_ns(ts_us: i64) -> i64 {
    (ts_us - SC_EPOCH_OFFSET_US).saturating_mul(1000)
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScidHeader {
    pub header_size: u64,
    pub record_size: u64,
    pub version: u32,
    pub count: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScidRecord {
    pub ts_ns: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub num_trades: u32,
    pub total_vol: u32,
    pub bid_vol: u32,
    pub ask_vol: u32,
}

impl ScidRecord {
    #[inline]
    pub fn decode(bytes: &[u8]) -> Self {
        let ts_us = i64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        let f = |o: usize| f32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        let u = |o: usize| u32::from_le_bytes([bytes[o], bytes[o + 1], bytes[o + 2], bytes[o + 3]]);
        Self {
            ts_ns: sc_us_to_unix_ns(ts_us),
            open: f(8) as f64,
            high: f(12) as f64,
            low: f(16) as f64,
            close: f(20) as f64,
            num_trades: u(24),
            total_vol: u(28),
            bid_vol: u(32),
            ask_vol: u(36),
        }
    }
}

/// Memory-mapped `.scid` file with validated header and zero-copy record access.
pub struct ScidFile {
    _file: File,
    mmap: Mmap,
    pub path: std::path::PathBuf,
    pub header: ScidHeader,
}

impl ScidFile {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .len();
        if len < SCID_HEADER_LEN as u64 {
            return Err(format!(
                "invalid SCID {}: file too small ({len} bytes)",
                path.display()
            ));
        }
        let mmap = unsafe { Mmap::map(&file) }.map_err(|e| format!("{}: {e}", path.display()))?;
        let bytes: &[u8] = &mmap;
        if &bytes[0..4] != b"SCID" {
            return Err(format!(
                "invalid SCID {}: bad signature {:?}",
                path.display(),
                &bytes[0..4]
            ));
        }
        let hsize = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]) as u64;
        let rsize = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as u64;
        let version = u32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]);
        let header_size = if (SCID_HEADER_LEN as u64..=4096).contains(&hsize) && hsize <= len {
            hsize
        } else {
            SCID_HEADER_LEN as u64
        };
        if rsize != 0 && rsize != SCID_RECORD_LEN as u64 {
            return Err(format!(
                "invalid SCID {}: unsupported record size {rsize}",
                path.display()
            ));
        }
        if len <= header_size {
            return Err(format!(
                "invalid SCID {}: empty or header-only file",
                path.display()
            ));
        }
        let body = len - header_size;
        if body % SCID_RECORD_LEN as u64 != 0 {
            return Err(format!(
                "invalid SCID {}: truncated trailing record ({} bytes)",
                path.display(),
                body % SCID_RECORD_LEN as u64
            ));
        }
        let count = body / SCID_RECORD_LEN as u64;
        Ok(Self {
            _file: file,
            mmap,
            path: path.to_path_buf(),
            header: ScidHeader {
                header_size,
                record_size: SCID_RECORD_LEN as u64,
                version,
                count,
            },
        })
    }

    #[inline]
    pub fn record(&self, idx: usize) -> ScidRecord {
        let off = self.header.header_size as usize + idx * SCID_RECORD_LEN;
        ScidRecord::decode(&self.mmap[off..off + SCID_RECORD_LEN])
    }

    pub fn records(&self) -> ScidRecords<'_> {
        ScidRecords {
            bytes: &self.mmap,
            base: self.header.header_size as usize,
            count: self.header.count as usize,
            pos: 0,
        }
    }

    pub fn len(&self) -> usize {
        self.header.count as usize
    }

    pub fn is_empty(&self) -> bool {
        self.header.count == 0
    }
}

pub struct ScidRecords<'a> {
    bytes: &'a [u8],
    base: usize,
    count: usize,
    pos: usize,
}

impl<'a> Iterator for ScidRecords<'a> {
    type Item = ScidRecord;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.count {
            return None;
        }
        let off = self.base + self.pos * SCID_RECORD_LEN;
        self.pos += 1;
        Some(ScidRecord::decode(&self.bytes[off..off + SCID_RECORD_LEN]))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.count - self.pos;
        (rem, Some(rem))
    }
}

/// Columnar OHLCV bars (aligned with the shared timestamp column).
#[derive(Clone, Debug, Default)]
pub struct BarColumns {
    pub ts: Vec<i64>,
    pub open: Vec<f64>,
    pub high: Vec<f64>,
    pub low: Vec<f64>,
    pub close: Vec<f64>,
    pub volume: Vec<f64>,
    pub buy_vol: Vec<f64>,
    pub sell_vol: Vec<f64>,
    pub num_trades: Vec<f64>,
}

impl BarColumns {
    pub fn len(&self) -> usize {
        self.ts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ts.is_empty()
    }

    /// Validate strict timestamp monotonicity, finite/positive OHLC and
    /// high/low consistency. Fails closed with row context.
    pub fn validate(&self, label: &str) -> Result<(), String> {
        let n = self.ts.len();
        if n == 0 {
            return Err(format!("invalid bars ({label}): empty table"));
        }
        if self.open.len() != n
            || self.high.len() != n
            || self.low.len() != n
            || self.close.len() != n
        {
            return Err(format!("invalid bars ({label}): column length mismatch"));
        }
        let mut prev = i64::MIN;
        for i in 0..n {
            let ts = self.ts[i];
            if ts <= 0 {
                return Err(format!(
                    "invalid bars ({label}): non-positive ts at row {i}"
                ));
            }
            if i > 0 && ts <= prev {
                return Err(format!(
                    "invalid bars ({label}): non-increasing/duplicate ts at row {i}"
                ));
            }
            prev = ts;
            let (o, h, l, c) = (self.open[i], self.high[i], self.low[i], self.close[i]);
            for (name, v) in [("open", o), ("high", h), ("low", l), ("close", c)] {
                if !v.is_finite() || v <= 0.0 {
                    return Err(format!(
                        "invalid bars ({label}): {name} must be finite and positive at row {i}, got {v}"
                    ));
                }
            }
            if h < o.max(c) {
                return Err(format!(
                    "invalid bars ({label}): high < max(open, close) at row {i}"
                ));
            }
            if l > o.min(c) {
                return Err(format!(
                    "invalid bars ({label}): low > min(open, close) at row {i}"
                ));
            }
        }
        Ok(())
    }
}

/// Raw pointer wrapper used only to write disjoint output chunks from Rayon
/// workers; every thread writes a disjoint `[block_start, block_end)` range.
#[derive(Clone, Copy)]
struct SendPtr<T>(*mut T);
unsafe impl<T> Send for SendPtr<T> {}
unsafe impl<T> Sync for SendPtr<T> {}
impl<T> SendPtr<T> {
    #[inline(always)]
    unsafe fn write(&self, i: usize, v: T) {
        *self.0.add(i) = v;
    }
}

/// Parallel `.scid` column loader. Decoding/validation/repair is deterministic
/// per record and writes disjoint blocks; output values are identical to the
/// former sequential loader. `include_volumes=false` skips the four volume
/// columns (used by the benchmark OHLC path to save memory/bandwidth).
fn load_scid_columns(
    path: &Path,
    start: usize,
    limit: Option<usize>,
    include_volumes: bool,
) -> Result<BarColumns, String> {
    use rayon::prelude::*;
    use std::io::{Seek, SeekFrom};
    let file = ScidFile::open(path)?;
    let total = file.len();
    if start >= total {
        return Err(format!(
            "scid {}: start row {start} >= record count {total}",
            path.display()
        ));
    }
    let take = limit.unwrap_or(total - start).min(total - start);
    if take == 0 {
        return Ok(BarColumns::default());
    }
    let base = file.header.header_size as usize;
    // Release the mmap before decoding: block reads use a small buffer per
    // worker instead, keeping RSS low and avoiding mapped-file page residency.
    drop(file);
    let mut ts: Vec<i64> = Vec::with_capacity(take);
    let mut open: Vec<f64> = Vec::with_capacity(take);
    let mut high: Vec<f64> = Vec::with_capacity(take);
    let mut low: Vec<f64> = Vec::with_capacity(take);
    let mut close: Vec<f64> = Vec::with_capacity(take);
    let mut volume: Vec<f64> = if include_volumes {
        Vec::with_capacity(take)
    } else {
        Vec::new()
    };
    let mut buy_vol: Vec<f64> = if include_volumes {
        Vec::with_capacity(take)
    } else {
        Vec::new()
    };
    let mut sell_vol: Vec<f64> = if include_volumes {
        Vec::with_capacity(take)
    } else {
        Vec::new()
    };
    let mut num_trades: Vec<f64> = if include_volumes {
        Vec::with_capacity(take)
    } else {
        Vec::new()
    };
    let ts_ptr = SendPtr(ts.as_mut_ptr());
    let open_ptr = SendPtr(open.as_mut_ptr());
    let high_ptr = SendPtr(high.as_mut_ptr());
    let low_ptr = SendPtr(low.as_mut_ptr());
    let close_ptr = SendPtr(close.as_mut_ptr());
    let volume_ptr = SendPtr(volume.as_mut_ptr());
    let buy_ptr = SendPtr(buy_vol.as_mut_ptr());
    let sell_ptr = SendPtr(sell_vol.as_mut_ptr());
    let num_trades_ptr = SendPtr(num_trades.as_mut_ptr());
    const BLOCK: usize = 65_536;
    let nblocks = take.div_ceil(BLOCK);
    let results: Vec<Result<(), String>> = (0..nblocks)
        .into_par_iter()
        .map(|bi| {
            let rel0 = bi * BLOCK;
            let count = (take - rel0).min(BLOCK);
            let prev_flag = usize::from(rel0 > 0);
            let read_rel = rel0 - prev_flag;
            let read_count = count + prev_flag;
            let mut f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
            f.seek(SeekFrom::Start(
                (base + (start + read_rel) * SCID_RECORD_LEN) as u64,
            ))
            .map_err(|e| format!("{}: {e}", path.display()))?;
            let mut buf = vec![0u8; read_count * SCID_RECORD_LEN];
            f.read_exact(&mut buf)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let prev = if prev_flag == 1 {
                Some(ScidRecord::decode(&buf[..SCID_RECORD_LEN]))
            } else {
                None
            };
            let mut prev_close = prev.map(|r| r.close);
            let mut last_ts = prev.map(|r| r.ts_ns).unwrap_or(i64::MIN);
            for j in 0..count {
                let rel = rel0 + j;
                let idx = start + rel;
                let off = (prev_flag + j) * SCID_RECORD_LEN;
                let rec = ScidRecord::decode(&buf[off..off + SCID_RECORD_LEN]);
                let close_v = rec.close;
                if !close_v.is_finite() || close_v <= 0.0 {
                    return Err(format!(
                        "scid {}: invalid close {close_v} at record {idx}",
                        path.display()
                    ));
                }
                if idx > 0 && idx > start && rec.ts_ns <= last_ts {
                    return Err(format!(
                        "scid {}: non-increasing timestamp at record {idx}",
                        path.display()
                    ));
                }
                last_ts = rec.ts_ns;
                let mut open_v = rec.open;
                if !open_v.is_finite() || open_v <= 0.0 {
                    open_v = prev_close.unwrap_or(close_v);
                }
                let mut high_v = rec.high;
                let mut low_v = rec.low;
                if !high_v.is_finite() || high_v <= 0.0 {
                    high_v = open_v.max(close_v);
                }
                if !low_v.is_finite() || low_v <= 0.0 {
                    low_v = open_v.min(close_v);
                }
                high_v = high_v.max(open_v).max(close_v);
                low_v = low_v.min(open_v).min(close_v);
                prev_close = Some(close_v);
                unsafe {
                    ts_ptr.write(rel, rec.ts_ns);
                    open_ptr.write(rel, open_v);
                    high_ptr.write(rel, high_v);
                    low_ptr.write(rel, low_v);
                    close_ptr.write(rel, close_v);
                    if include_volumes {
                        volume_ptr.write(rel, rec.total_vol as f64);
                        buy_ptr.write(rel, rec.bid_vol as f64);
                        sell_ptr.write(rel, rec.ask_vol as f64);
                        num_trades_ptr.write(rel, rec.num_trades as f64);
                    }
                }
            }
            Ok(())
        })
        .collect();
    for r in results {
        r?;
    }
    unsafe {
        ts.set_len(take);
        open.set_len(take);
        high.set_len(take);
        low.set_len(take);
        close.set_len(take);
        if include_volumes {
            volume.set_len(take);
            buy_vol.set_len(take);
            sell_vol.set_len(take);
            num_trades.set_len(take);
        }
    }
    Ok(BarColumns {
        ts,
        open,
        high,
        low,
        close,
        volume,
        buy_vol,
        sell_vol,
        num_trades,
    })
}

/// Load `.scid` records into validated columns for `[start, start + limit)`.
///
/// Price repair follows the Stage 2 data contract: invalid/non-positive open
/// falls back to the previous close, high/low are expanded to include open and
/// close. Timestamps are converted from the Sierra epoch to Unix ns and must
/// be strictly increasing. Volume columns carry trade/volume/bid/ask volumes.
pub fn load_scid_bars(
    path: &Path,
    start: usize,
    limit: Option<usize>,
) -> Result<BarColumns, String> {
    load_scid_columns(path, start, limit, true)
}

/// Memory-light OHLC loader for the benchmark hot path (volume columns are
/// left empty; same decode/validate/repair semantics as `load_scid_bars`).
pub fn load_scid_ohlc(
    path: &Path,
    start: usize,
    limit: Option<usize>,
) -> Result<BarColumns, String> {
    load_scid_columns(path, start, limit, false)
}

/// Streaming reader that decodes `.scid` records in fixed-size chunks without
/// mapping the whole file (used by memory-bounded loaders/benches).
pub fn stream_scid<F>(
    path: &Path,
    start: usize,
    limit: Option<usize>,
    mut f: F,
) -> Result<usize, String>
where
    F: FnMut(usize, ScidRecord) -> Result<(), String>,
{
    let mut file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let len = file
        .metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?
        .len();
    if len < SCID_HEADER_LEN as u64 {
        return Err(format!("invalid SCID {}: file too small", path.display()));
    }
    let mut header = [0u8; SCID_HEADER_LEN];
    file.read_exact(&mut header)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if &header[0..4] != b"SCID" {
        return Err(format!("invalid SCID {}: bad signature", path.display()));
    }
    let hsize = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as u64;
    let rsize = u32::from_le_bytes([header[8], header[9], header[10], header[11]]) as u64;
    let header_size = if (SCID_HEADER_LEN as u64..=4096).contains(&hsize) && hsize <= len {
        hsize
    } else {
        SCID_HEADER_LEN as u64
    };
    if rsize != 0 && rsize != SCID_RECORD_LEN as u64 {
        return Err(format!(
            "invalid SCID {}: unsupported record size {rsize}",
            path.display()
        ));
    }
    if len <= header_size || (len - header_size) % SCID_RECORD_LEN as u64 != 0 {
        return Err(format!(
            "invalid SCID {}: truncated or empty file",
            path.display()
        ));
    }
    let count = ((len - header_size) / SCID_RECORD_LEN as u64) as usize;
    if start >= count {
        return Err(format!(
            "scid {}: start row {start} >= record count {count}",
            path.display()
        ));
    }
    let skip = (start as u64 * SCID_RECORD_LEN as u64) + header_size;
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::Start(skip))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let take = limit.unwrap_or(count - start).min(count - start);
    const CHUNK_RECORDS: usize = 8192;
    let mut buf = vec![0u8; CHUNK_RECORDS * SCID_RECORD_LEN];
    let mut done = 0usize;
    while done < take {
        let batch = (take - done).min(CHUNK_RECORDS);
        let need = batch * SCID_RECORD_LEN;
        file.read_exact(&mut buf[..need])
            .map_err(|e| format!("{}: {e}", path.display()))?;
        for j in 0..batch {
            let off = j * SCID_RECORD_LEN;
            let rec = ScidRecord::decode(&buf[off..off + SCID_RECORD_LEN]);
            f(start + done + j, rec)?;
        }
        done += batch;
    }
    Ok(take)
}
