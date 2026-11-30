# Security

tableprims is experimental. Only the latest release is supported; at present
that is 0.1.1. How the conversion treats untrusted input and dependencies is
recorded in
[SecDR-0001](docs/decisions/SecDR-0001-untrusted-input-and-dependencies.md),
and the release trust model in [docs/security/README.md](docs/security/README.md).

Report potentially sensitive security issues privately to
[security@3leaps.net](mailto:security@3leaps.net). Include the affected version
and a minimal synthetic reproduction when available. Do not post credentials or
private data in public issues.

An input found by fuzzing that crashes or hangs a reader, or exhausts its
memory, is reported the same way and is not published before a fixed release;
see [PDR-0003](docs/decisions/PDR-0003-fuzzing-support.md).
