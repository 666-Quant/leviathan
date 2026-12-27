//! Parser fail-closed and property-style tests for `.scid` / `.depth`.

use std::fs;
use std::path::PathBuf;

use leviathan_data::scid::load_scid_bars;
use leviathan_data::{DepthReader, ScidFile};

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "leviathan-data-test-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn scid_header(hsize: u32, rsize: u32, version: u32) -> Vec<u8> {
    let mut h = vec![0u8; hsize as usize];
    h[0..4].copy_from_slice(b"SCID");
    h[4..8].copy_from_slice(&hsize.to_le_bytes());
    h[8..12].copy_from_slice(&rsize.to_le_bytes());
    h[12..16].copy_from_slice(&version.to_le_bytes());
    h
}

fn scid_record(ts_us: i64, o: f32, h: f32, l: f32, c: f32) -> Vec<u8> {
    let mut r = vec![0u8; 40];
    r[0..8].copy_from_slice(&ts_us.to_le_bytes());
    for (i, v) in [o, h, l, c].iter().enumerate() {
        r[8 + i * 4..12 + i * 4].copy_from_slice(&v.to_le_bytes());
    }
    r
}

#[test]
fn scid_roundtrip_and_fail_closed() {
    let dir = tmp("scid");
    let path = dir.join("ok.scid");
    let base_us = 2_209_161_600_000_000i64 + 1_000_000;
    let mut bytes = scid_header(56, 40, 1);
    for i in 0..3i64 {
        bytes.extend(scid_record(
            base_us + i * 1_000_000,
            100.0,
            101.0,
            99.0,
            100.5,
        ));
    }
    fs::write(&path, &bytes).unwrap();
    let f = ScidFile::open(&path).unwrap();
    assert_eq!(f.len(), 3);
    assert_eq!(f.record(0).close, 100.5);
    let bars = load_scid_bars(&path, 0, Some(3)).unwrap();
    assert_eq!(bars.len(), 3);
    bars.validate("ok").unwrap();
    assert_eq!(bars.ts[1] - bars.ts[0], 1_000_000_000);

    // Bad signature
    let bad = dir.join("bad.scid");
    let mut b = bytes.clone();
    b[0] = b'X';
    fs::write(&bad, &b).unwrap();
    assert!(ScidFile::open(&bad).is_err());

    // Truncated trailing record
    let trunc = dir.join("trunc.scid");
    b = bytes.clone();
    b.pop();
    fs::write(&trunc, &b).unwrap();
    assert!(ScidFile::open(&trunc).is_err());

    // Header-only
    let empty = dir.join("empty.scid");
    fs::write(&empty, scid_header(56, 40, 1)).unwrap();
    assert!(ScidFile::open(&empty).is_err());

    // Unsupported record size
    let rsize = dir.join("rsize.scid");
    let mut b = scid_header(56, 48, 1);
    b.extend(vec![0u8; 96]);
    fs::write(&rsize, &b).unwrap();
    assert!(ScidFile::open(&rsize).is_err());

    // Non-increasing timestamps rejected by loader
    let nonmono = dir.join("nonmono.scid");
    let mut b = scid_header(56, 40, 1);
    b.extend(scid_record(base_us + 2_000_000, 100.0, 101.0, 99.0, 100.0));
    b.extend(scid_record(base_us + 1_000_000, 100.0, 101.0, 99.0, 100.0));
    fs::write(&nonmono, &b).unwrap();
    assert!(load_scid_bars(&nonmono, 0, None).is_err());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn scid_repairs_open_and_expands_high_low_like_stage2() {
    let dir = tmp("scid-repair");
    let path = dir.join("repair.scid");
    let base_us = 2_209_161_600_000_000i64 + 1_000_000;
    let mut b = scid_header(56, 40, 1);
    b.extend(scid_record(base_us, 0.0, 100.0, 99.0, 100.0));
    b.extend(scid_record(base_us + 1_000_000, 0.0, 100.0, 101.0, 102.0));
    fs::write(&path, &b).unwrap();
    let bars = load_scid_bars(&path, 0, None).unwrap();
    assert_eq!(bars.open[1], 100.0);
    assert_eq!(bars.high[1], 102.0);
    assert_eq!(bars.low[1], 100.0);
    let _ = fs::remove_dir_all(&dir);
}

fn depth_bytes(records: &[(i64, u8, f32, u32)]) -> Vec<u8> {
    let mut b = vec![0u8; 64];
    for &(ts_us, cmd, price, qty) in records {
        let mut r = vec![0u8; 24];
        r[0..8].copy_from_slice(&ts_us.to_le_bytes());
        r[8] = cmd;
        r[12..16].copy_from_slice(&price.to_le_bytes());
        r[16..20].copy_from_slice(&qty.to_le_bytes());
        b.extend(r);
    }
    b
}

#[test]
fn depth_reader_accepts_valid_and_rejects_invalid() {
    let dir = tmp("depth");
    let base_us = 2_209_161_600_000_000i64 + 1_000_000;
    let ok = dir.join("ok.depth");
    fs::write(
        &ok,
        depth_bytes(&[
            (base_us, 2, 100.0, 10),
            (base_us + 1_000, 3, 100.25, 5),
            (base_us + 2_000, 6, 100.0, 0),
        ]),
    )
    .unwrap();
    let r = DepthReader::open(&ok).unwrap();
    assert_eq!(r.count, 3);
    let recs = r.read_limit(10).unwrap();
    assert_eq!(recs.len(), 3);
    assert_eq!(recs[1].command, 3);

    let trunc = dir.join("trunc.depth");
    let mut b = depth_bytes(&[(base_us, 2, 100.0, 10)]);
    b.pop();
    fs::write(&trunc, &b).unwrap();
    assert!(DepthReader::open(&trunc).is_err());

    let empty = dir.join("empty.depth");
    fs::write(&empty, vec![0u8; 64]).unwrap();
    assert!(DepthReader::open(&empty).is_err());

    let bad_cmd = dir.join("badcmd.depth");
    fs::write(&bad_cmd, depth_bytes(&[(base_us, 99, 100.0, 10)])).unwrap();
    let r = DepthReader::open(&bad_cmd).unwrap();
    assert!(r.read_limit(1).is_err());

    let bad_price = dir.join("badprice.depth");
    fs::write(&bad_price, depth_bytes(&[(base_us, 2, f32::NAN, 10)])).unwrap();
    let r = DepthReader::open(&bad_price).unwrap();
    assert!(r.read_limit(1).is_err());

    let nonmono = dir.join("nonmono.depth");
    fs::write(
        &nonmono,
        depth_bytes(&[(base_us + 10_000, 2, 100.0, 10), (base_us, 3, 100.25, 5)]),
    )
    .unwrap();
    let r = DepthReader::open(&nonmono).unwrap();
    assert!(r.read_limit(2).is_err());
    let _ = fs::remove_dir_all(&dir);
}
