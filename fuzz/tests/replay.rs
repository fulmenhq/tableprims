// SPDX-License-Identifier: MIT OR Apache-2.0

//! Replay without mutation, on stable Rust: every target runs once over the
//! committed seeds in `fuzz/seeds/<target>/` and any files under
//! `fuzz/regressions/<target>/`. A failure names the target and counts
//! property failures and panics; it never prints an input or a panic
//! message, which may describe the input.

use std::fs;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use tableprims_fuzz::{Target, TARGETS};

fn inputs(target: &str) -> Vec<Vec<u8>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut out = Vec::new();
    for dir in ["seeds", "regressions"] {
        let Ok(entries) = fs::read_dir(root.join(dir).join(target)) else {
            assert!(dir == "regressions", "{target}: no seed directory");
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let kind = fs::symlink_metadata(&path).expect("seed metadata");
            if kind.is_file() {
                out.push(fs::read(&path).expect("read seed"));
            }
        }
    }
    assert!(!out.is_empty(), "{target}: no seeds");
    out
}

fn replay(name: &str) {
    let target: Target = TARGETS.iter().find(|(n, _)| *n == name).expect("target").1;
    let seeds = inputs(name);
    // The panic hook is process-wide: one replay at a time.
    static HOOK: Mutex<()> = Mutex::new(());
    let _guard = HOOK.lock().unwrap_or_else(|e| e.into_inner());
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(|_| {}));
    let (mut property, mut panicked) = (0_usize, 0_usize);
    for data in &seeds {
        match catch_unwind(AssertUnwindSafe(|| target(data))) {
            Ok(Ok(_)) => {}
            Ok(Err(_)) => property += 1,
            Err(_) => panicked += 1,
        }
    }
    std::panic::set_hook(previous);
    assert!(
        property == 0 && panicked == 0,
        "{name}: {property} property failures and {panicked} panics in {} seeds",
        seeds.len()
    );
}

#[test]
fn values() {
    replay("values");
}

#[test]
fn quantize() {
    replay("quantize");
}

#[test]
fn documents() {
    replay("documents");
}

#[test]
fn rows() {
    replay("rows");
}
