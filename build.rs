//! Gives the compiler a mark of what it is built from, `ROK_BUILD`: `src/query/build_id.rs`.

use std::collections::BTreeMap;
use std::hash::{DefaultHasher, Hash as _, Hasher as _};
use std::path::Path;
use std::process::Command;
use std::{env, fs};

/// Reads a file, or everything in a folder.
fn read(path: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
    if path.is_dir() {
        for entry in fs::read_dir(path).expect("a folder of the sources") {
            read(&entry.expect("a file of the sources").path(), into);
        }
    } else {
        into.insert(path.display().to_string(), fs::read(path).expect("a file of the sources"));
    }
}

fn main() {
    // Relative, so that it is the same in every worktree.
    let mut parts = BTreeMap::new();
    for path in ["Cargo.lock", "Cargo.toml", "build.rs", "src"] {
        println!("cargo::rerun-if-changed={path}");
        read(Path::new(path), &mut parts);
    }
    let rustc = env::var_os("RUSTC").expect("cargo sets it");
    let version = Command::new(rustc).arg("-vV").output().expect("rustc runs");
    parts.insert("rustc -vV".into(), version.stdout);
    let flags = ["CARGO_ENCODED_RUSTFLAGS", "DEBUG", "OPT_LEVEL", "PROFILE", "TARGET"];
    for (name, value) in env::vars_os().filter_map(|(n, v)| Some((n.into_string().ok()?, v))) {
        if flags.contains(&&*name) || name.starts_with("CARGO_CFG_") || name.starts_with("CARGO_FEATURE_") {
            parts.insert(format!("${name}"), value.into_encoded_bytes());
        }
    }
    // It only has to differ by accident, never against an attacker, so no dependency for it.
    let half = |n: u8| {
        let mut h = DefaultHasher::new();
        (n, &parts).hash(&mut h);
        h.finish()
    };
    println!("cargo::rustc-env=ROK_BUILD={:016x}{:016x}", half(0), half(1));
}
