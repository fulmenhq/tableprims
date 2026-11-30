// SPDX-License-Identifier: MIT OR Apache-2.0
//! libFuzzer target; the body is `tableprims_fuzz::documents`.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| tableprims_fuzz::check(tableprims_fuzz::documents, data));
