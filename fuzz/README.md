# Fuzzing

Fuzz targets for both implementations, and a Rust/Go differential. Nothing in
this directory is published. The Rust crate here is not a member of the
repository's workspace, so the published crates never depend on
`libfuzzer-sys`. [PDR-0003](../docs/decisions/PDR-0003-fuzzing-support.md)
records the rules this layout follows.

## Targets

Each target exists twice, with the same name, input layout, properties and
outcome: in Rust (`fuzz/src/lib.rs`, run by `fuzz/fuzz_targets/<name>.rs`)
and in Go (`table/fuzz_test.go`, `Fuzz<Name>`). Every target calls only the
public API.

| Target | Input | Properties |
| --- | --- | --- |
| `values` | byte 0: kind (`% 5`: integer, decimal, date, local-timestamp, offset-timestamp); byte 1: precision less one (`% 38`); byte 2: scale (`% (precision + 1)`) or fraction digits (`% 10`); then the text | An accepted value's canonical text is the text it was read from. A decimal has its declared scale and no more digits than its precision. An offset is within ±23:59. The binary64 value of an exact number is finite, has the number's sign, and is positive zero for zero. |
| `quantize` | byte 0: precision less one (`% 38`); byte 1: declared scale and byte 2: target scale (each `% (precision + 1)`); byte 3: rounding mode (`% 5`, in the standard's order); then the text | The result has the target scale and is the value the rounding mode selects, computed by the target from the truncated quotient and remainder. `value_changed` and `scale_changed` are right. Overflow is refused, under `quantize-overflow`, exactly when the selected value has more digits than the precision. Quantizing the result again changes nothing. |
| `documents` | byte 0: table schema (even) or conversion policy (odd); then the document | Go: every refusal is a rule the standard registers, in its registered category. An accepted schema has at least one column, unique identifiers, and plans with a policy that quantizes nothing. An accepted policy quantizes no column twice. A policy is planned against the all-types schema fixture. |
| `rows` | byte 0: schema and policy (`% 4`, below); then the rows | Rows are numbered from zero and have one value per column. Null appears only in a nullable column. Each value has its column's type and is canonical text of that type, at the planned scale. Only a quantized cell is flagged as changed, and a quantized cell is the value the rounding oracle selects from the same cell unquantized, with the right flags; `quantize-overflow` is refused only where the oracle's value has too many digits. A refusal is located at the row after the last one returned and names a column the schema has. Go: every refusal is registered, the next call repeats it, and the unquantized cells come from a second read of the same bytes under a policy that quantizes nothing. Rust: the reader returns nothing after a refusal. Rust: the XLSX write plan's scan of the same bytes stops where the core read stopped, at the same row and column and under a registered rule; it may stop earlier only under its own row limits (`cell-too-long`, `too-many-rows`, `too-many-empty-ranges`). |

The rows target's schema and policy pairs are: 0, the main schema of the
standard's row vectors; 1, the row vectors' second schema; 2, the all-types
schema fixture; 3, five decimal columns quantized with each rounding mode.
Every policy writes exact numbers as text and sets a line limit of 4096
bytes, the limit the targets use. Both files embed the same text, and both
check the plan the library builds against a table of what the quantize
policy asks for (column, scale and mode), so the rounding oracle does not
take its inputs from the library.

A target also gives an outcome, a one-line summary of what the library did
with the input: for example `accept|<text>|<binary64 bits>|<exact>|<round
trips>` for a number, `refuse-quantize`, or the cells of each row and
`end <rows>`. Text a document or row carries is spelled in hex. The outcome
is what the differential compares; it is not an expectation.

## Seeds

`fuzz/seeds/<target>/` holds one raw input per file: a selector prefix and
bytes taken from the vectors and fixtures of the Tabular Exchange Standard
under `third_party/crucible/`, plus a few hand-written rows for row cases 2
and 3. `scripts/fuzz-seeds.py` derives them; nothing runs the code under test
to make them. A file is named by the first 16 hex digits of its SHA-256.
`make fuzz-seeds-check` fails if the directory is not exactly what the
script derives; `make fuzz-seeds` rewrites it.

`fuzz/regressions/<target>/` holds inputs that once failed, in the same
layout. An input is added there only after the release that fixes it is
published and the maintainers have released it (see below).

## Running

```sh
make fuzz-replay        # every target over the seeds and regressions, Go and Rust, no mutation
make fuzz-differential  # the Rust/Go differential over the same inputs
make fuzz-lint          # clippy (libFuzzer feature included), cargo-deny, deny.toml in step
make fuzz-lock-check    # fuzz/Cargo.lock resolves the workspace's versions
```

All four are part of `make check`, on stable toolchains. They are the only
fuzzing steps meant for public CI. `make test-go` compiles the Go targets
and skips them; `fuzz-replay` runs them with `TABLEPRIMS_FUZZ_REPLAY=1`.

Mutation is run on private hosts only, never in public CI, against a pinned
commit, with the corpus and failing inputs outside the working tree. The
Rust targets build for libFuzzer with the nightly toolchain pinned in
`toolchain.txt`, which the command below reads:

```sh
RUSTFLAGS="-Cpasses=sancov-module -Cllvm-args=-sanitizer-coverage-level=4 \
-Cllvm-args=-sanitizer-coverage-inline-8bit-counters -Cllvm-args=-sanitizer-coverage-pc-table \
-Cllvm-args=-sanitizer-coverage-trace-compares --cfg fuzzing -Zsanitizer=address \
-Cdebug-assertions -Coverflow-checks" \
  cargo +"$(sed -n 's/^channel //p' fuzz/toolchain.txt)" build --locked --release --manifest-path fuzz/Cargo.toml \
  --features libfuzzer --target "$(rustc -vV | sed -n 's/^host: //p')" --bins
```

A run passes the engine its limits, at least `-timeout`, `-rss_limit_mb`,
`-malloc_limit_mb` and `-max_len`, and a corpus directory outside the
working tree, with the seed directory as a second, read-only corpus. The
target runs with an environment cleared of everything but `PATH`, `HOME`
and `TMPDIR`, so that no credential reaches it:

```sh
out=/path/outside/the/working/tree
mkdir -p "$out/corpus/rows" "$out/failures/rows"
env -i PATH=/usr/bin:/bin HOME="$HOME" TMPDIR="$out" \
  target/"$(rustc -vV | sed -n 's/^host: //p')"/release/rows \
  -timeout=10 -rss_limit_mb=2048 -malloc_limit_mb=2048 -max_len=65536 \
  -artifact_prefix="$out/failures/rows/" "$out/corpus/rows" fuzz/seeds/rows
```
libFuzzer's `-timeout` and `-rss_limit_mb` stop the process; the targets
make no file or network access.

Go mutation (`go test -fuzz`) is not run until a memory ceiling that stops
the worker is in place: Go has no equivalent of libFuzzer's limits. The Go
targets skip themselves when `go test` is asked to mutate. The Go
targets run their seeds under `fuzz-replay` with per-input assertions:
`TABLEPRIMS_FUZZ_TIMEOUT` seconds (default 10) and `TABLEPRIMS_FUZZ_HEAP_MB`
MiB of live heap (default 2048). Those are assertions after the fact, not
limits.

## Output

`fuzz-replay` prints the target and the kind of failure (property, panic,
hang, memory) and keeps the full logs in a temporary directory, which must be
outside the working tree and is removed on a pass. After a failure the
directory is kept for reading and its path printed. The logs can describe
the input, so treat them as the input and remove the directory when done;
the same holds for the differential's records.
`TABLEPRIMS_FUZZ_SELF_TEST=1` makes the targets' rounding oracle wrong;
`scripts/fuzz-replay.test.sh` uses it to see the replay fail. A property failure's text
is fixed in the target and never contains the input.

`fuzz-differential` gives each input to both twins' outcome drivers
(`fuzz/src/bin/outcomes.rs` and `TestFuzzOutcomes` in `table/fuzz_test.go`)
and compares the records. It fails on a property failure or a panic in
either twin, a missing record, or an outcome that differs, and prints the
target, the first 16 hex digits of the input's SHA-256 and the kind:
`rust-property`, `go-panic`, `differs` and so on. It never prints an input
or an outcome. The records stay in a temporary directory outside the working
tree, removed on a pass. Further `TARGET:DIR` arguments compare a corpus
from a mutation run; the directory must be outside the working tree.
`scripts/fuzz-differential.test.sh` (`make fuzz-tooling-test`) holds the
controls for these rules.

Twin agreement is not a correctness oracle: the properties apply whether or
not the twins agree, and an outcome both twins give can still be wrong.

## Known differences

`known-differences.jsonl` lists Rust/Go differences under review. The
differential fails on any differing outcome not listed. Each line is one
JSON object; every field except `note` is required:

```json
{"id": "KD-001", "target": "rows", "input_sha256": "<64 hex digits>", "revisions": ["v0.1.1"], "owner": "tableprims maintainers", "status": "open"}
```

- `target` is one of `values`, `quantize`, `documents` or `rows`.
- `revisions` is a non-empty list of commit ids or `vX.Y.Z` tags the
  difference was observed on.
- `status` is `open`, `accepted` or `closed`. Only `open` and `accepted`
  entries suppress a difference; `closed` entries are history.

An entry matches one exact target and input, never a category. A property
failure or a panic is never suppressed.

## Reporting a failure

A panic, hang or memory-limit breach in a released reader is a security
issue. Report it as [SECURITY.md](../SECURITY.md) describes. Do not put the
input, or a description that reproduces it, in a public issue, pull request,
commit or CI log before a fixed release is published.
