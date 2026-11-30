// SPDX-License-Identifier: MIT OR Apache-2.0

//! The Rust driver of the differential (scripts/fuzz-differential.sh).
//!
//! Usage: outcomes LIST OUT
//!
//! Each line of LIST is a target name and a corpus file, separated by a tab.
//! For each, one JSON line is written to OUT, which must not exist: the
//! target, the path, the outcome and the property failure ("" when there is
//! none, "panic" for a panic). table/fuzz_test.go (TestFuzzOutcomes) writes
//! the same records for the Go twin.

use std::fs::{self, OpenOptions};
use std::io::{BufWriter, Write};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::process::ExitCode;

use tableprims_fuzz::TARGETS;

fn json_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let [_, list, out] = args.as_slice() else {
        eprintln!("usage: outcomes LIST OUT");
        return ExitCode::from(2);
    };
    let Ok(list) = fs::read_to_string(list) else {
        eprintln!("outcomes: cannot read the list");
        return ExitCode::from(2);
    };
    let Ok(file) = OpenOptions::new().write(true).create_new(true).open(out) else {
        eprintln!("outcomes: cannot create the output");
        return ExitCode::from(2);
    };
    let mut writer = BufWriter::new(file);
    std::panic::set_hook(Box::new(|_| {}));
    for line in list.lines() {
        let Some((name, path)) = line.split_once('\t') else {
            eprintln!("outcomes: malformed list");
            return ExitCode::from(2);
        };
        let Some(&(_, target)) = TARGETS.iter().find(|(n, _)| *n == name) else {
            eprintln!("outcomes: unknown target");
            return ExitCode::from(2);
        };
        let Ok(data) = fs::read(path) else {
            eprintln!("outcomes: cannot read a corpus file");
            return ExitCode::from(2);
        };
        let (outcome, failure) = match catch_unwind(AssertUnwindSafe(|| target(&data))) {
            Ok(Ok(outcome)) => (outcome, ""),
            Ok(Err(failure)) => (String::new(), failure),
            Err(_) => (String::new(), "panic"),
        };
        let record = format!(
            "{{\"target\":{},\"path\":{},\"outcome\":{},\"failure\":{}}}",
            json_string(name),
            json_string(path),
            json_string(&outcome),
            json_string(failure)
        );
        if writeln!(writer, "{record}").is_err() {
            eprintln!("outcomes: write failed");
            return ExitCode::from(1);
        }
    }
    if writer.flush().is_err() {
        eprintln!("outcomes: write failed");
        return ExitCode::from(1);
    }
    ExitCode::SUCCESS
}
