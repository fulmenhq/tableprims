#!/usr/bin/env bash
# SPDX-License-Identifier: MIT OR Apache-2.0
# Controls for fuzz-lock-check: the real lockfiles pass; a shared package at
# another version or checksum fails; a package neither the workspace nor
# libfuzzer-sys brings in fails.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd -P)"
python="${PYTHON:-python3}"
scratch="$(mktemp -d)"
trap 'rm -rf "$scratch"' EXIT
check() { "$python" -I -B "$root/scripts/fuzz-lock-check.py" "$@" >"$scratch/out" 2>&1; }

check || { cat "$scratch/out" >&2; echo 'error: the real lockfiles were refused' >&2; exit 1; }

# One package from the shared part of both locks, as written in the fuzz lock.
shared="$("$python" -I -c '
import sys, tomllib
w = {p["name"] for p in tomllib.load(open(sys.argv[1], "rb"))["package"]}
f = [p for p in tomllib.load(open(sys.argv[2], "rb"))["package"] if p["name"] in w and "checksum" in p]
print(f[0]["name"], f[0]["version"], f[0]["checksum"])' "$root/Cargo.lock" "$root/fuzz/Cargo.lock")"
read -r name version checksum <<<"$shared"

refused() { # description, then the fuzz lock to check
	if check "$root/Cargo.lock" "$scratch/fuzz.lock"; then
		echo "error: accepted: $1" >&2
		exit 1
	fi
}
"$python" -I -c '
import sys
text, name, version = open(sys.argv[1]).read(), sys.argv[2], sys.argv[3]
old = f"name = \"{name}\"\nversion = \"{version}\""
assert old in text
open(sys.argv[4], "w").write(text.replace(old, f"name = \"{name}\"\nversion = \"{version}9\"", 1))
' "$root/fuzz/Cargo.lock" "$name" "$version" "$scratch/fuzz.lock"
refused 'a shared package at another version'
sed "s/$checksum/$(printf '0%.0s' $(seq 64))/" "$root/fuzz/Cargo.lock" >"$scratch/fuzz.lock"
refused 'a shared package with another checksum'
{
	cat "$root/fuzz/Cargo.lock"
	printf '\n[[package]]\nname = "stray-crate"\nversion = "1.0.0"\nsource = "registry+https://github.com/rust-lang/crates.io-index"\n'
} >"$scratch/fuzz.lock"
refused 'a package neither the workspace nor libfuzzer-sys brings in'
# A package the fuzz crate itself depends on, but libfuzzer-sys does not.
"$python" -I -c '
import sys
text = open(sys.argv[1]).read()
own = "name = \"tableprims-fuzz\"\nversion = \"0.0.0\"\ndependencies = [\n"
assert own in text
text = text.replace(own, own + " \"direct-crate\",\n", 1)
text += "\n[[package]]\nname = \"direct-crate\"\nversion = \"1.0.0\"\nsource = \"registry+https://github.com/rust-lang/crates.io-index\"\n"
open(sys.argv[2], "w").write(text)
' "$root/fuzz/Cargo.lock" "$scratch/fuzz.lock"
refused 'a package only the fuzz crate brings in'
echo 'fuzz-lock-check controls: ok'
