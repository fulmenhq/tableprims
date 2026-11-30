#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Rust/Go differential over fuzz inputs.

Usage:
  fuzz-differential.py [TARGET:DIR ...]
      Runs every input through both twins' outcome drivers and compares the
      records. With no arguments the inputs are the committed seeds and
      regressions of every target. A DIR may be a libFuzzer corpus; it must
      be outside the working tree.
  fuzz-differential.py compare RUST GO KNOWN
      Compares two record files (used by the controls).
  fuzz-differential.py outside DIR
      Prints DIR resolved if it is outside the working tree, else fails.

A record is the target, the input path, the outcome and the property
failure (see fuzz/README.md). The run fails on a property failure or a panic
in either twin, a missing record, or an outcome that differs between the
twins, unless fuzz/known-differences.jsonl has an open or accepted entry for
that target and input digest. A property failure is never suppressed.

Output names the target, the first 16 hex digits of the input's SHA-256 and
the kind of finding, never an input or an outcome. The records stay in a
temporary directory outside the working tree, removed on a pass.
"""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TARGETS = ("values", "quantize", "documents", "rows")
KNOWN_FIELDS = {"id", "target", "input_sha256", "revisions", "owner", "status", "note"}
REVISION = re.compile(r"^(v\d+\.\d+\.\d+|[0-9a-f]{7,40})$")


def same(a, b):
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


def outside(path):
    """Whether path is neither the working tree, inside it, nor above it,
    decided by filesystem identity."""
    path = Path(path).resolve()
    inside = any(same(a, ROOT) for a in (path, *path.parents) if a.exists())
    above = path.exists() and any(same(a, path) for a in (ROOT, *ROOT.parents))
    return not inside and not above


def known_differences(path):
    """The (target, digest) pairs an open or accepted entry suppresses, or
    the problems with the file."""
    suppressed, problems, ids = set(), [], set()
    text = Path(path).read_text(encoding="utf-8") if Path(path).exists() else ""
    for number, line in enumerate(text.splitlines(), 1):
        if not line.strip():
            continue
        try:
            entry = json.loads(line)
        except json.JSONDecodeError:
            problems.append(f"line {number}: not JSON")
            continue
        if not isinstance(entry, dict) or set(entry) - KNOWN_FIELDS or KNOWN_FIELDS - {"note"} - set(entry):
            problems.append(f"line {number}: fields are not the defined ones")
            continue
        checks = [
            isinstance(entry["id"], str) and re.fullmatch(r"KD-\d{3,}", entry["id"]),
            entry["target"] in TARGETS,
            isinstance(entry["input_sha256"], str) and re.fullmatch(r"[0-9a-f]{64}", entry["input_sha256"]),
            isinstance(entry["revisions"], list) and entry["revisions"]
            and all(isinstance(r, str) and REVISION.match(r) for r in entry["revisions"]),
            isinstance(entry["owner"], str) and entry["owner"].strip(),
            entry["status"] in ("open", "accepted", "closed"),
            "note" not in entry or isinstance(entry["note"], str),
        ]
        if not all(checks):
            problems.append(f"line {number}: a field has an invalid value")
            continue
        if entry["id"] in ids:
            problems.append(f"line {number}: id repeated")
        ids.add(entry["id"])
        if entry["status"] != "closed":
            suppressed.add((entry["target"], entry["input_sha256"]))
    return suppressed, problems


def records(path):
    out = {}
    for line in Path(path).read_text(encoding="utf-8").splitlines():
        record = json.loads(line)
        out[(record["target"], record["path"])] = record
    return out


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def compare(rust_file, go_file, known_file):
    """Prints one line per finding and returns how many there were."""
    suppressed, problems = known_differences(known_file)
    for problem in problems:
        print(f"FAIL known-differences: {problem}")
    if problems:
        return len(problems)
    rust, go = records(rust_file), records(go_file)
    findings = 0
    for key in sorted(set(rust) | set(go)):
        target, path = key
        sha = digest(path)
        kinds = []
        for twin, side in (("rust", rust), ("go", go)):
            record = side.get(key)
            if record is None:
                kinds.append(f"{twin}-missing")
            elif record["failure"] == "panic":
                kinds.append(f"{twin}-panic")
            elif record["failure"]:
                kinds.append(f"{twin}-property")
        if not kinds and rust[key]["outcome"] != go[key]["outcome"] and (target, sha) not in suppressed:
            kinds.append("differs")
        for kind in kinds:
            print(f"FAIL {target} {sha[:16]} {kind}")
            findings += 1
    return findings


def inputs(specs):
    listed = []
    for spec in specs:
        target, _, directory = spec.partition(":")
        if target not in TARGETS or not directory:
            raise SystemExit(f"fuzz-differential: expected TARGET:DIR with TARGET one of {', '.join(TARGETS)}")
        directory = Path(directory)
        if not outside(directory):
            raise SystemExit("fuzz-differential: a corpus must be outside the working tree")
        listed.extend((target, p) for p in sorted(directory.iterdir()) if p.is_file() and not p.is_symlink())
    if not specs:
        for target in TARGETS:
            for kind in ("seeds", "regressions"):
                directory = ROOT / "fuzz" / kind / target
                if directory.is_dir():
                    listed.extend((target, p) for p in sorted(directory.iterdir()) if p.is_file() and not p.is_symlink())
    return listed


def run(specs):
    base = os.environ.get("TMPDIR", tempfile.gettempdir())
    if not outside(base):
        print("fuzz-differential: TMPDIR must be outside the working tree", file=sys.stderr)
        return 2
    listed = inputs(specs)
    if not listed:
        print("fuzz-differential: no inputs", file=sys.stderr)
        return 2
    work = Path(tempfile.mkdtemp(prefix="tableprims-fuzz-diff.", dir=base))
    (work / "list").write_text("".join(f"{t}\t{p.resolve()}\n" for t, p in listed), encoding="utf-8")
    env = dict(os.environ, CARGO_TARGET_DIR=str(ROOT / "target" / "fuzz-check"))
    with open(work / "rust.log", "wb") as log:
        built = subprocess.run(
            ["cargo", "run", "--quiet", "--locked", "--manifest-path", "fuzz/Cargo.toml",
             "--bin", "outcomes", "--", str(work / "list"), str(work / "rust.jsonl")],
            cwd=ROOT, env=env, stdout=log, stderr=subprocess.STDOUT, check=False)
    go_env = dict(os.environ, GOWORK="off", GOFLAGS="-mod=readonly", GOTOOLCHAIN="local", CGO_ENABLED="0",
                  TABLEPRIMS_FUZZ_OUTCOMES=str(work / "list"), TABLEPRIMS_FUZZ_OUTCOMES_OUT=str(work / "go.jsonl"))
    with open(work / "go.log", "wb") as log:
        tested = subprocess.run(
            ["go", "test", "-count=1", "-run", "^TestFuzzOutcomes$", "./table/"],
            cwd=ROOT, env=go_env, stdout=log, stderr=subprocess.STDOUT, check=False)
    if built.returncode != 0 or tested.returncode != 0:
        print(f"fuzz-differential: a driver failed (logs in {work})")
        return 1
    findings = compare(work / "rust.jsonl", work / "go.jsonl", ROOT / "fuzz" / "known-differences.jsonl")
    if findings:
        print(f"fuzz-differential: FAILED ({findings}; records in {work})")
        return 1
    shutil.rmtree(work)
    counts = {t: sum(1 for target, _ in listed if target == t) for t in TARGETS}
    print("fuzz-differential: PASS " + " ".join(f"{t}={n}" for t, n in counts.items()))
    return 0


def main(argv):
    if argv[:1] == ["compare"] and len(argv) == 4:
        return 1 if compare(*argv[1:]) else 0
    if argv[:1] == ["outside"] and len(argv) == 2:
        if not outside(argv[1]):
            return 1
        print(Path(argv[1]).resolve())
        return 0
    return run(argv)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
