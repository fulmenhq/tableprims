---
id: "PDR-0003"
title: "Fuzz targets live in the repository; public CI replays, mutation runs privately"
status: "accepted"
date: "2026-11-30"
relates-to:
  - "PDR-0001-independent-expected-results.md"
  - "SecDR-0001-untrusted-input-and-dependencies.md"
  - "ADR-0001-library-first-rust-and-go.md"
  - "../../fuzz/README.md"
---

# PDR-0003: Fuzz Targets Live in the Repository; Public CI Replays, Mutation Runs Privately

## Context

The readers in this repository take untrusted bytes
([SecDR-0001](SecDR-0001-untrusted-input-and-dependencies.md)), and the same
reading is implemented twice, in Rust and in Go
([ADR-0001](ADR-0001-library-first-rust-and-go.md)). The conformance vectors
cover the cases someone thought of. Coverage-guided fuzzing finds inputs no
one wrote down, and running both twins on the same inputs finds places where
they disagree.

Fuzzing also produces inputs that crash or hang a released reader. Such an
input is a vulnerability report until a fix is released. Mutation in public
CI would put it in a public log; a nightly toolchain or a fuzzing runtime
must not reach the published crates.

## Decision

1. **Targets live beside the code.** Each target calls only the public API
   and exists once per twin, with the same name, input layout, properties
   and outcome: Rust in `fuzz/`, Go as `Fuzz*` functions in the package's
   tests. `fuzz/README.md` specifies each input layout precisely enough for
   both twins to decode it the same way.
2. **A target checks stated properties.** A property is one the standard or
   this repository's documentation states, or an arithmetic fact computed by
   the target independently of the library (the rounding a mode selects).
   Snapshots of output are not properties ([PDR-0001](PDR-0001-independent-expected-results.md)).
   A failure message is fixed text in the target and never contains input.
3. **Seeds are committed files derived from pinned vectors.** One raw input
   per file, in `fuzz/seeds/<target>/`, readable by any engine and by both
   twins. A script derives them from the vendored vectors without running the
   code under test, and `make check` fails when the directory differs from
   what the script derives.
4. **Public CI replays and never mutates.** It runs every target over the
   committed seeds and regressions on stable toolchains, and the Rust/Go
   differential over the same inputs. Its output names the target and the
   kind of failure only.
5. **Mutation runs on private hosts against a pinned commit.** The engine
   enforces a per-input time limit and a memory limit that stop the process;
   the corpus and failing inputs are kept outside the working tree; the
   process gets a minimal environment with no credentials. A target makes no
   file or network access. Go mutation is not run until a memory ceiling
   that stops the worker is in place, because the Go engine has none; the Go
   targets skip themselves when asked to mutate.
6. **The twins are compared on outcomes.** Each target gives a one-line
   outcome; the differential fails on any difference unless an exact entry
   for that target and input digest is open or accepted in
   `fuzz/known-differences.jsonl`. A property failure or panic is never
   suppressed. Agreement is not correctness: the properties apply either
   way.
7. **The fuzz crate is outside the workspace and inside the checks.** It is
   its own workspace with its own lockfile, held to the versions the
   workspace resolves: a check fails on a shared package at another version
   or checksum, or on a package that neither the workspace nor
   `libfuzzer-sys` brings in. `fuzz/deny.toml` is `deny.toml` plus named
   allowances, the NCSA licence for the pinned `libfuzzer-sys` release and
   unversioned path dependencies, and a check fails if it differs in
   anything else. The licence check covers the crate's whole graph, optional
   dependencies included, and applies an exception only to the crate and
   release it names, so a new release is not allowed until its licence is
   read again.
8. **A failing input from a mutation run is a security report.** It is
   handled under [SECURITY.md](../../SECURITY.md) and stays private until a
   fixed release is published. A seed, a generator setting or a description
   that reproduces it counts as the input. After the release it may be
   added to `fuzz/regressions/<target>/` and, where it shows a rule of the
   standard, proposed as a conformance vector.
9. **A run is a bounded observation.** A report of a mutation run names the
   engine, the commit, the toolchain, the limits and the time spent per
   target. It does not support a claim that a reader has no defects.

## Alternatives

- **Mutate in public CI for a short time on each pull request.** Finds
  little in the time a pull request allows and can print a crashing input to
  a public log.
- **A campaign script in each repository.** Locking, output directories and
  crash classification are the same for every repository; kept in each one
  they drift. The repository supplies targets, seeds, replay and the
  differential; running a campaign is not this repository's job.
- **Generate seeds at run time.** Avoids committed files, but an engine or
  runner cannot pin what it was given, and the twins must each reimplement
  the derivation.
- **Outcome drivers as published programs.** A Go `main` package in the
  module would be part of its public surface. The Go driver is a test that
  runs only when its environment names an input list.

## Consequences

- The seeds and the selector layouts are an interface that both twins and
  any runner depend on. Changing a layout changes the seeds, both twins and
  `fuzz/README.md` together.
- An outcome is a summary chosen for comparison. Two twins can agree on a
  wrong outcome; that is for the properties and the conformance vectors to
  catch.
- The Go and Rust APIs are not shaped alike: the Go row reader types and
  quantizes in one step, and the Rust core leaves quantizing to its caller.
  The Rust rows target composes the core the way the XLSX write plan does
  and also checks that plan's own scan against it.
- Rule names are compared only in Go, against the standard's registered
  rules, and in the Rust XLSX scan. The Rust core's errors carry no rule
  names, so the differential compares verdicts, locations and values, not
  rules; the conformance vectors compare rules for both twins.
