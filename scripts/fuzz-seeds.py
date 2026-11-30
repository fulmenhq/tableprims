#!/usr/bin/env python3
# SPDX-License-Identifier: MIT OR Apache-2.0
"""Derive the fuzz seed corpora from the vendored standard vectors.

Usage: fuzz-seeds.py [--check]

Writes fuzz/seeds/<target>/<name>, one raw input per file, for the targets
described in fuzz/README.md. Each input is a selector prefix followed by
bytes taken from the vectors and fixtures of the Tabular Exchange Standard
under third_party/crucible/; nothing here runs the code under test. A file
is named by the first 16 hex digits of the SHA-256 of its bytes, so a seed
that two vectors share is written once.

With --check, nothing is written: the directory must hold exactly the files
this script derives, byte for byte.
"""

import hashlib
import json
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
DATA = ROOT / "third_party/crucible/v0.5.1/config/data/tabular-exchange/v0.1.0"
SEEDS = ROOT / "fuzz/seeds"
TARGETS = ("values", "quantize", "documents", "rows")

# The selector layouts. They are the ones the Go and Rust targets decode.
VALUE_KINDS = ("integer", "decimal", "date", "local-timestamp", "offset-timestamp")
ROUNDING = ("half-even", "half-away-from-zero", "toward-zero", "toward-positive", "toward-negative")
SCHEMA, POLICY = 0, 1
# Row cases: 0 and 1 are the two schemas of the row vectors, 2 the
# all-types fixture schema, 3 the quantize schema of the targets.
ROW_CASES = 4

# Rows for cases 2 and 3, which no row vector uses. They follow the schemas
# the targets embed (see fuzz/README.md) and are written here by hand.
HAND_ROWS = {
    2: [
        b'["A-1","7","12.5000",true,"2026-11-19","2026-11-19T08:30:00.125","2026-11-19T08:30:00Z"]\n',
        b'["",  "-3",null,null,null,null,null]\n["B","0","0.0000",false,"0001-01-01","9999-12-31T23:59:59.999","2026-02-28T00:00:00+14:00"]\n',
        b'["x","1","1.0000",true,"2026-02-29",null,null]\n',
    ],
    3: [
        b'["1.2345","10","0.125","1","0.000001"]\n["-1.2355","-99","-0.155",null,"0.999999"]\n',
        # Column d overflows when quantized to scale 2.
        b'["99999.9999","0","9.995","999","0.500000"]\n',
        # Column e has the wrong scale and is refused before quantizing.
        b'["1.0000","1","1.000",null,"0.5"]\n',
        b'[null,"0","0.000",null,"0.000000"]\n',
    ],
}


def load(name):
    return json.loads((DATA / name).read_text(encoding="utf-8"))


def case_bytes(case):
    if "input_hex" in case:
        return bytes.fromhex(case["input_hex"])
    return case["input"].encode("utf-8")


def derive():
    seeds = {target: [] for target in TARGETS}
    values = load("value-vectors.json")
    for kind_index, kind in enumerate(VALUE_KINDS):
        for vector in values[kind]:
            precision = vector.get("precision", 1)
            scale = vector.get("scale", vector.get("fraction", 0))
            # Types outside the bounds cannot be selected; the documents
            # target reads declared types.
            if not 1 <= precision <= 38 or not 0 <= scale <= (precision if kind == "decimal" else 9):
                continue
            head = bytes([kind_index, precision - 1, scale])
            seeds["values"].append(head + vector["text"].encode("utf-8"))
    for vector in values["quantize"]:
        precision, scale, target = vector["precision"], vector["scale"], vector["target_scale"]
        if not 1 <= precision <= 38 or not 0 <= scale <= precision or not 0 <= target <= precision:
            continue
        if vector["rounding"] not in ROUNDING:
            continue
        head = bytes([precision - 1, scale, target, ROUNDING.index(vector["rounding"])])
        seeds["quantize"].append(head + vector["text"].encode("utf-8"))

    for case in load("document-vectors.json")["cases"]:
        seeds["documents"].append(bytes([SCHEMA]) + case_bytes(case))
    for fixture in load("fixtures/manifest.json")["fixtures"]:
        selector = {"table-schema": SCHEMA, "conversion-policy": POLICY}.get(fixture["document"])
        if selector is not None:
            seeds["documents"].append(bytes([selector]) + (DATA / fixture["path"]).read_bytes())

    rows = load("row-vectors.json")
    for case in rows["cases"]:
        selector = 1 if "schema" in case else 0
        seeds["rows"].append(bytes([selector]) + case_bytes(case))
    for selector, inputs in HAND_ROWS.items():
        seeds["rows"].extend(bytes([selector]) + data for data in inputs)

    return {
        target: {hashlib.sha256(data).hexdigest()[:16]: data for data in items}
        for target, items in seeds.items()
    }


def main(argv):
    check = argv == ["--check"]
    if argv and not check:
        print("usage: fuzz-seeds.py [--check]", file=sys.stderr)
        return 2
    derived = derive()
    problems = []
    for target, files in derived.items():
        directory = SEEDS / target
        present = {p.name: p for p in directory.iterdir()} if directory.is_dir() else {}
        if check:
            for name, data in files.items():
                path = present.get(name)
                if path is None:
                    problems.append(f"{target}/{name}: missing")
                elif path.is_symlink() or not path.is_file() or path.read_bytes() != data:
                    problems.append(f"{target}/{name}: differs")
            problems.extend(f"{target}/{name}: not derived" for name in sorted(set(present) - set(files)))
            continue
        directory.mkdir(parents=True, exist_ok=True)
        for name in sorted(set(present) - set(files)):
            present[name].unlink()
        for name, data in files.items():
            (directory / name).write_bytes(data)
    if problems:
        print("fuzz-seeds: fuzz/seeds differs from what the vectors give "
              "(run scripts/fuzz-seeds.py):", file=sys.stderr)
        for problem in problems:
            print(f"  {problem}", file=sys.stderr)
        return 1
    counts = " ".join(f"{target}={len(files)}" for target, files in derived.items())
    print(f"fuzz-seeds: {'ok' if check else 'wrote'} {counts}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
