//! Sierra `.depth` L2 reader (64-byte header + 24-byte records).
//!
//! Fail-closed: missing, truncated, empty, non-monotonic or unknown-command
//! files are rejected. No synthetic depth is ever produced.

use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

use memmap2::Mmap;

use crate::scid::sc_us_to_unix_ns;

pub const DEPTH_HEADER_LEN: usize = 64;
pub const DEPTH_RECORD_LEN: usize = 24;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DepthRecord {
    pub ts_ns: i64,
    pub command: u8,
    pub flags: u8,
    pub num_orders: u16,
    pub price_raw: f32,
    pub quantity: u32,
    pub reserved: u32,
}

impl DepthRecord {
    #[inline]
    pub fn decode(bytes: &[u8]) -> Self {
        let ts_us = i64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]);
        Self {
            ts_ns: sc_us_to_unix_ns(ts_us),
            command: bytes[8],
            flags: bytes[9],
            num_orders: u16::from_le_bytes([bytes[10], bytes[11]]),
            price_raw: f32::from_le_bytes([bytes[12], bytes[13], bytes[14], bytes[15]]),
            quantity: u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]),
            reserved: u32::from_le_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]),
        }
    }
}

pub struct DepthReader {
    _file: File,
    mmap: Mmap,
    pub path: PathBuf,
    pub count: usize,
}

impl DepthReader {
    pub fn open(path: &Path) -> Result<Self, String> {
        let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?
            .len();
        if len < DEPTH_HEADER_LEN as u64 {
            return Err(format!(
                "invalid depth {}: file too small ({len} bytes)",
                path.display()
            ));
        }
        if !(len - DEPTH_HEADER_LEN as u64).is_multiple_of(DEPTH_RECORD_LEN as u64) {
            return Err(format!(
                "invalid depth {}: truncated record ({} trailing bytes)",
                path.display(),
                (len - DEPTH_HEADER_LEN as u64) % DEPTH_RECORD_LEN as u64
            ));
        }
        let count = ((len - DEPTH_HEADER_LEN as u64) / DEPTH_RECORD_LEN as u64) as usize;
        if count == 0 {
            return Err(format!("invalid depth {}: no records", path.display()));
        }
        let mmap = unsafe { Mmap::map(&file) }.map_err(|e| format!("{}: {e}", path.display()))?;
        Ok(Self {
            _file: file,
            mmap,
            path: path.to_path_buf(),
            count,
        })
    }

    #[inline]
    pub fn record(&self, idx: usize) -> DepthRecord {
        let off = DEPTH_HEADER_LEN + idx * DEPTH_RECORD_LEN;
        DepthRecord::decode(&self.mmap[off..off + DEPTH_RECORD_LEN])
    }

    pub fn records(&self) -> DepthRecords<'_> {
        DepthRecords {
            bytes: &self.mmap,
            count: self.count,
            pos: 0,
        }
    }

    /// Read and validate a bounded slice of records (monotonic timestamps and
    /// known command codes).
    pub fn read_limit(&self, max_records: usize) -> Result<Vec<DepthRecord>, String> {
        let take = self.count.min(max_records);
        let mut out = Vec::with_capacity(take);
        let mut last_ts = i64::MIN;
        for idx in 0..take {
            let rec = self.record(idx);
            validate_depth_record(&rec, idx)?;
            if idx > 0 && rec.ts_ns < last_ts {
                return Err(format!(
                    "depth {}: non-monotonic timestamp at record {idx}",
                    self.path.display()
                ));
            }
            last_ts = rec.ts_ns;
            out.push(rec);
        }
        Ok(out)
    }
}

pub fn validate_depth_record(rec: &DepthRecord, idx: usize) -> Result<(), String> {
    if rec.ts_ns <= 0 {
        return Err(format!("depth: non-positive timestamp at record {idx}"));
    }
    if rec.command > 7 {
        return Err(format!(
            "depth: unknown command {} at record {idx}",
            rec.command
        ));
    }
    if rec.command != 0 && rec.command != 1 && (!rec.price_raw.is_finite() || rec.price_raw <= 0.0)
    {
        return Err(format!(
            "depth: invalid price {} at record {idx}",
            rec.price_raw
        ));
    }
    Ok(())
}

pub struct DepthRecords<'a> {
    bytes: &'a [u8],
    count: usize,
    pos: usize,
}

impl<'a> Iterator for DepthRecords<'a> {
    type Item = DepthRecord;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        if self.pos >= self.count {
            return None;
        }
        let off = DEPTH_HEADER_LEN + self.pos * DEPTH_RECORD_LEN;
        self.pos += 1;
        Some(DepthRecord::decode(
            &self.bytes[off..off + DEPTH_RECORD_LEN],
        ))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let rem = self.count - self.pos;
        (rem, Some(rem))
    }
}

/// Legacy buffered reader kept for API compatibility / small-file tools.
pub fn open_buffered(path: &Path) -> Result<BufReader<File>, String> {
    let file = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut r = BufReader::new(file);
    let mut header = [0u8; DEPTH_HEADER_LEN];
    r.read_exact(&mut header)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(r)
}
