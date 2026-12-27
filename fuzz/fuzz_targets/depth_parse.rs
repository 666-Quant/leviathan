#![no_main]
use libfuzzer_sys::fuzz_target;
use std::io::Write;

fuzz_target!(|data: &[u8]| {
    if data.len() >= 24 {
        let _ = leviathan_data::DepthRecord::decode(&data[..24]);
    }
    let path = std::env::temp_dir().join(format!("leviathan-fuzz-depth-{}", std::process::id()));
    if let Ok(mut f) = std::fs::File::create(&path) {
        let _ = f.write_all(data);
        let _ = f.flush();
        drop(f);
        if let Ok(r) = leviathan_data::DepthReader::open(&path) {
            let _ = r.read_limit(r.count.min(32));
        }
        let _ = std::fs::remove_file(&path);
    }
});
