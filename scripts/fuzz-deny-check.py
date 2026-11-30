#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Check that fuzz/deny.toml is deny.toml with only the fuzz crate's
allowances added: the NCSA licence for the pinned libfuzzer-sys release and
path dependencies without a version.

Usage: fuzz-deny-check.py
"""

import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def fuzz_exceptions():
    """The NCSA exception, bound to the libfuzzer-sys version fuzz/Cargo.toml pins."""
    manifest = tomllib.loads((ROOT / "fuzz" / "Cargo.toml").read_text(encoding="utf-8"))
    pin = manifest["dependencies"]["libfuzzer-sys"]["version"]
    if not pin.startswith("="):
        return None
    return [{"crate": f"libfuzzer-sys@{pin[1:]}", "allow": ["NCSA"]}]


def main():
    workspace = tomllib.loads((ROOT / "deny.toml").read_text(encoding="utf-8"))
    fuzz = tomllib.loads((ROOT / "fuzz" / "deny.toml").read_text(encoding="utf-8"))
    problems = []
    licences = fuzz.get("licenses", {})
    extra = [e for e in licences.get("exceptions", []) if e not in workspace["licenses"].get("exceptions", [])]
    expected = fuzz_exceptions()
    if expected is None:
        problems.append("fuzz/Cargo.toml does not pin libfuzzer-sys exactly")
    elif extra != expected:
        problems.append("licenses.exceptions adds more than NCSA for the pinned libfuzzer-sys release")
    if fuzz.get("bans", {}).get("allow-wildcard-paths") is not True:
        problems.append("bans.allow-wildcard-paths is not set")
    licences["exceptions"] = workspace["licenses"].get("exceptions", [])
    fuzz.get("bans", {}).pop("allow-wildcard-paths", None)
    if fuzz != workspace:
        problems.append("differs from deny.toml beyond the fuzz crate's allowances")
    for problem in problems:
        print(f"fuzz-deny-check: fuzz/deny.toml {problem}", file=sys.stderr)
    if problems:
        return 1
    print("fuzz-deny-check: fuzz/deny.toml is deny.toml plus the fuzz allowances")
    return 0


if __name__ == "__main__":
    sys.exit(main())
