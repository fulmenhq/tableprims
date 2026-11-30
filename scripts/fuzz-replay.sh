#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Replay every fuzz target over the committed seeds, with no mutation, on
# stable toolchains:
#   - Go: the Fuzz* functions in table/fuzz_test.go run their seeds as
#     ordinary tests;
#   - Rust: fuzz/tests/replay.rs runs the same seeds through the functions
#     the libFuzzer targets call.
# Seeds are fuzz/seeds/<target>/ and fuzz/regressions/<target>/.
#
# Output names the target and the failure kind only. A changed library can
# fail on a public seed and test output may describe the input, so the full
# logs stay in a temporary directory outside the working tree, removed on a
# pass.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
cd "$root"
python=${PYTHON:-python3}
tmp_base=$("$python" -I -B scripts/fuzz-differential.py outside "${TMPDIR:-/tmp}") || {
  echo "fuzz-replay: TMPDIR must be outside the working tree" >&2
  exit 2
}
logs=$(mktemp -d "$tmp_base/tableprims-fuzz-replay.XXXXXX")
failures=0

if TABLEPRIMS_FUZZ_REPLAY=1 GOWORK=off GOFLAGS=-mod=readonly GOTOOLCHAIN=local CGO_ENABLED=0 \
  go test -count=1 -run '^Fuzz' ./table/ >"$logs/go.log" 2>&1; then
  echo "ok   go: $(grep -c '^func Fuzz' table/fuzz_test.go) targets"
else
  # A failing target prints "--- FAIL: FuzzName" and then the failure text,
  # which starts with "property:" or "fuzz-guard: <kind>".
  lines=$(awk '
    /^--- FAIL: Fuzz/ { t = $3; sub(/\/.*/, "", t); seen[t] = 1; next }
    t == "" { next }
    /fuzz-guard: hang/ { k[t, "hang"] = 1; next }
    /fuzz-guard: memory/ { k[t, "memory"] = 1; next }
    /fuzz-guard: panic|^panic:/ { k[t, "panic"] = 1; next }
    /property:/ { k[t, "property"] = 1 }
    END {
      for (t in seen) {
        n = 0
        split("panic hang memory property", order, " ")
        for (i = 1; i <= 4; i++) if ((t, order[i]) in k) { print t, order[i]; n++ }
        if (n == 0) print t, "failure"
      }
    }' "$logs/go.log")
  [ -n "$lines" ] || lines="build error"
  while read -r name kind; do
    echo "FAIL go/$name: $kind"
    failures=$((failures + 1))
  done <<<"$lines"
fi

export CARGO_TARGET_DIR="$root/target/fuzz-check"
if cargo test --locked --manifest-path fuzz/Cargo.toml --test replay >"$logs/rust.log" 2>&1; then
  echo "ok   rust: $(grep -c '^#\[test\]' fuzz/tests/replay.rs) targets"
else
  # The replay test reports "<target>: P property failures and Q panics".
  lines=$(sed -n 's/^\([a-z_]*\): \([0-9]*\) property failures and \([0-9]*\) panics.*/\1 \2 \3/p' "$logs/rust.log")
  if [ -z "$lines" ]; then
    echo "FAIL rust: build error"
    failures=$((failures + 1))
  fi
  while read -r name p q; do
    [ -n "${name:-}" ] || continue
    if [ "$p" -gt 0 ]; then echo "FAIL rust/$name: property"; failures=$((failures + 1)); fi
    if [ "$q" -gt 0 ]; then echo "FAIL rust/$name: panic"; failures=$((failures + 1)); fi
  done <<<"$lines"
fi

if [ "$failures" -gt 0 ]; then
  echo "fuzz-replay: FAILED ($failures; logs in $logs)"
  exit 1
fi
rm -rf "$logs"
echo "fuzz-replay: PASS"
