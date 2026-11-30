#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Check that the fuzz crate resolves the workspace's versions.

Usage: fuzz-lock-check.py [WORKSPACE_LOCK FUZZ_LOCK]

Every package in fuzz/Cargo.lock that Cargo.lock also resolves must be one
of the workspace's entries: the same name, version, source and checksum. A
package the workspace does not resolve is allowed only if libfuzzer-sys
reaches it, or if it is the fuzz crate itself.
"""

import sys
import tomllib
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OWN = "tableprims-fuzz"
RUNTIME = "libfuzzer-sys"


def packages(path):
    return tomllib.loads(Path(path).read_text(encoding="utf-8")).get("package", [])


def identity(package):
    return (package["name"], package["version"], package.get("source"), package.get("checksum"))


def reached_from(start, lock):
    """Names of the packages lock reaches from the package named start."""
    by_name = {}
    for package in lock:
        by_name.setdefault(package["name"], []).append(package)
    seen, todo = set(), [start]
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        for package in by_name.get(name, []):
            # A dependency is "name" or "name version" when several versions exist.
            todo.extend(dependency.split(" ")[0] for dependency in package.get("dependencies", []))
    return seen


def main(argv):
    if argv and len(argv) != 2:
        print("usage: fuzz-lock-check.py [WORKSPACE_LOCK FUZZ_LOCK]", file=sys.stderr)
        return 2
    workspace_lock, fuzz_lock = argv or (ROOT / "Cargo.lock", ROOT / "fuzz" / "Cargo.lock")
    workspace, fuzz = packages(workspace_lock), packages(fuzz_lock)
    names = {p["name"] for p in workspace}
    identities = {identity(p) for p in workspace}
    runtime = reached_from(RUNTIME, fuzz)
    problems = []
    for package in fuzz:
        name = package["name"]
        if name in names:
            if identity(package) not in identities:
                problems.append(f"{name} {package['version']} differs from the workspace's resolution")
        elif name != OWN and name not in runtime:
            problems.append(f"{name} {package['version']} is neither in the workspace nor reached by {RUNTIME}")
    for problem in problems:
        print(f"fuzz-lock-check: {problem}", file=sys.stderr)
    if problems:
        return 1
    print(f"fuzz-lock-check: fuzz/Cargo.lock resolves the workspace's versions ({len(fuzz)} packages)")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
