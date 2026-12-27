#![no_main]
use libfuzzer_sys::fuzz_target;
use std::io::Write;

fuzz_target!(|data: &[u8]| {
    // Pure record decoder must never panic on arbitrary bytes.
    if data.len() >= 40 {
        let _ = leviathan_data::scid::ScidRecord::decode(&data[..40]);
    }
    // File parser must fail closed or return a valid ScidFile.
    let path = std::env::temp_dir().join(format!("leviathan-fuzz-scid-{}", std::process::id()));
    if let Ok(mut f) = std::fs::File::create(&path) {
        let _ = f.write_all(data);
        let _ = f.flush();
        drop(f);
        if let Ok(scid) = leviathan_data::ScidFile::open(&path) {
            if scid.len() > 0 {
                let _ = scid.record(0);
            }
        }
        let _ = std::fs::remove_file(&path);
    }
});
