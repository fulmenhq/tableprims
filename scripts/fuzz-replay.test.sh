#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Control for fuzz-replay: with TABLEPRIMS_FUZZ_SELF_TEST=1 the targets'
# rounding oracle reports the wrong value_changed, and the replay must fail
# on the quantize and rows targets of both twins, naming only the target and
# the kind of failure. Logs go to a scratch TMPDIR that is removed.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT

if TMPDIR="$scratch" TABLEPRIMS_FUZZ_SELF_TEST=1 "$root/scripts/fuzz-replay.sh" >"$scratch/out" 2>&1; then
	echo 'error: fuzz-replay passed with a wrong oracle' >&2
	exit 1
fi
for line in 'FAIL go/FuzzQuantize: property' 'FAIL go/FuzzRows: property' \
	'FAIL rust/quantize: property' 'FAIL rust/rows: property'; do
	grep -qx "$line" "$scratch/out" || { cat "$scratch/out" >&2; echo "error: missing: $line" >&2; exit 1; }
done
# Nothing but target lines and the summary.
if grep -vE '^(ok   (go|rust): [0-9]+ targets|FAIL (go|rust)/[A-Za-z_]+: [a-z]+|fuzz-replay: FAILED \([0-9]+; logs in .*\))$' "$scratch/out"; then
	echo 'error: fuzz-replay printed more than targets and failure kinds' >&2
	exit 1
fi
echo 'fuzz-replay controls: ok'
