#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Controls for the Rust/Go differential's comparison, on synthetic records:
# equal outcomes pass; a differing outcome, a missing record, a property
# failure and a panic fail; a known-differences entry suppresses only a
# differing outcome, only while open or accepted, and only for its exact
# target and input digest; a malformed entry fails the run; and no finding
# prints an input or an outcome.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
python="${PYTHON:-python3}"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
marker='OUTCOME-MARKER-7f3a'

printf 'input-one' >"$scratch/one"
printf 'input-two' >"$scratch/two"
sha_one="$("$python" -I -c 'import hashlib,sys; print(hashlib.sha256(open(sys.argv[1],"rb").read()).hexdigest())' "$scratch/one")"

# record FILE TARGET PATH OUTCOME FAILURE
record() {
	"$python" -I -c 'import json,sys; print(json.dumps(dict(zip(("target","path","outcome","failure"), sys.argv[2:]))))' "$@" >>"$1"
}
compare() { "$python" -I -B "$root/scripts/fuzz-differential.py" compare "$scratch/rust" "$scratch/go" "$scratch/known" >"$scratch/out" 2>&1; }
reset() { : >"$scratch/rust"; : >"$scratch/go"; : >"$scratch/known"; }
expect_pass() { compare || { cat "$scratch/out" >&2; echo "error: refused: $1" >&2; exit 1; }; }
expect_fail() {
	if compare; then echo "error: accepted: $1" >&2; exit 1; fi
	if grep -q "$marker\|input-one\|input-two" "$scratch/out"; then echo "error: output shows an outcome or input: $1" >&2; exit 1; fi
}

reset
record "$scratch/rust" values "$scratch/one" "accept|1" ""
record "$scratch/go" values "$scratch/one" "accept|1" ""
expect_pass 'equal outcomes'

reset
record "$scratch/rust" values "$scratch/one" "accept|$marker" ""
record "$scratch/go" values "$scratch/one" "accept|other" ""
expect_fail 'a differing outcome'
grep -q "^FAIL values ${sha_one:0:16} differs$" "$scratch/out" || { echo 'error: the finding is not target, digest and kind' >&2; exit 1; }

printf '{"id":"KD-001","target":"values","input_sha256":"%s","revisions":["v0.1.1"],"owner":"tableprims maintainers","status":"open"}\n' "$sha_one" >"$scratch/known"
expect_pass 'a differing outcome with an open entry'
sed 's/"open"/"accepted"/' "$scratch/known" >"$scratch/k" && mv "$scratch/k" "$scratch/known"
expect_pass 'a differing outcome with an accepted entry'
sed 's/"accepted"/"closed"/' "$scratch/known" >"$scratch/k" && mv "$scratch/k" "$scratch/known"
expect_fail 'a differing outcome with a closed entry'
sed 's/"closed"/"open"/; s/"values"/"rows"/' "$scratch/known" >"$scratch/k" && mv "$scratch/k" "$scratch/known"
expect_fail 'an entry for another target'

for bad in '{"id":"KD-001"}' 'not json' \
	"{\"id\":\"KD-1\",\"target\":\"values\",\"input_sha256\":\"$sha_one\",\"revisions\":[\"v0.1.1\"],\"owner\":\"x\",\"status\":\"open\"}" \
	"{\"id\":\"KD-001\",\"target\":\"values\",\"input_sha256\":\"$sha_one\",\"revisions\":[],\"owner\":\"x\",\"status\":\"open\"}" \
	"{\"id\":\"KD-001\",\"target\":\"values\",\"input_sha256\":\"$sha_one\",\"revisions\":[\"v0.1.1\"],\"owner\":\"x\",\"status\":\"wontfix\"}" \
	"{\"id\":\"KD-001\",\"target\":\"values\",\"input_sha256\":\"$sha_one\",\"revisions\":[\"v0.1.1\"],\"owner\":\"x\",\"status\":\"open\",\"extra\":1}"; do
	reset
	record "$scratch/rust" values "$scratch/one" "accept|1" ""
	record "$scratch/go" values "$scratch/one" "accept|1" ""
	printf '%s\n' "$bad" >"$scratch/known"
	expect_fail "a malformed entry: $bad"
done

for twin in rust go; do
	other=go; [ "$twin" = go ] && other=rust
	reset
	record "$scratch/$twin" values "$scratch/one" "" "accepted text is not its canonical text"
	record "$scratch/$other" values "$scratch/one" "" "accepted text is not its canonical text"
	printf '{"id":"KD-001","target":"values","input_sha256":"%s","revisions":["v0.1.1"],"owner":"x","status":"accepted"}\n' "$sha_one" >"$scratch/known"
	expect_fail "a property failure in $twin, even when listed"
	grep -q "${twin}-property" "$scratch/out" || { echo "error: no ${twin}-property finding" >&2; exit 1; }

	reset
	record "$scratch/$twin" rows "$scratch/two" "" "panic"
	record "$scratch/$other" rows "$scratch/two" "end 0" ""
	expect_fail "a panic in $twin"
	grep -q "${twin}-panic" "$scratch/out" || { echo "error: no ${twin}-panic finding" >&2; exit 1; }

	reset
	record "$scratch/$other" rows "$scratch/two" "end 0" ""
	expect_fail "a record missing in $twin"
	grep -q "${twin}-missing" "$scratch/out" || { echo "error: no ${twin}-missing finding" >&2; exit 1; }
done

# A corpus inside the working tree is refused.
if "$python" -I -B "$root/scripts/fuzz-differential.py" "values:$root/fuzz/seeds/values" >"$scratch/out" 2>&1; then
	echo 'error: accepted a corpus inside the working tree' >&2
	exit 1
fi
echo 'fuzz-differential controls: ok'
