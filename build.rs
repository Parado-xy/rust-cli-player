use std::{
    fs::File,
    io::{BufReader, Read},
    path::Path,
};

const AUTO_EQ_DB: &str = "docs/EQ-presets/official/auto_eq.db";
const COMMUNITY_PRESETS: [&str; 1] = ["docs/EQ-presets/community/PA-CEQ-3.01.json"];

fn fnv1a_file(path: &Path) -> std::io::Result<u64> {
    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = [0u8; 64 * 1024];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for &b in &buf[..n] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
    Ok(hash)
}

fn main() {
    println!("cargo::rustc-check-cfg=cfg(has_embedded_auto_eq_db)");
    println!("cargo::rustc-check-cfg=cfg(has_embedded_community_presets)");

    println!("cargo::rerun-if-changed={AUTO_EQ_DB}");
    let db_path = Path::new(AUTO_EQ_DB);
    if db_path.is_file() {
        if let Ok(hash) = fnv1a_file(db_path) {
            println!("cargo::rustc-cfg=has_embedded_auto_eq_db");
            println!("cargo::rustc-env=EMBEDDED_AUTO_EQ_HASH={hash:016x}");
        }
    }

    let mut all_community_present = true;
    for rel in COMMUNITY_PRESETS {
        println!("cargo::rerun-if-changed={rel}");
        if !Path::new(rel).is_file() {
            all_community_present = false;
        }
    }
    if all_community_present {
        println!("cargo::rustc-cfg=has_embedded_community_presets");
    }
}
