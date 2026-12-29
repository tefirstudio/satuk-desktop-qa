# Satuk Desktop QA

[![Checks](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml/badge.svg)](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml)

Functional acceptance, cross-session parity and performance measurements for Satuk Desktop.

**Stage** · Design and acceptance criteria. This repository has no runnable desktop component or published release yet.

Build a repeatable test harness and a redacted evidence format for the two sessions. Separate correctness, compatibility, accessibility, resource cost and subjective appearance.

## Start here

Read the [implementation scope and acceptance cases](ACCEPTANCE.md) and [desktop architecture](https://github.com/tefirstudio/satuk-desktop). Run `bash scripts/check.sh` at the repository root. It checks project structure today. It enforces formatting, lint, tests and release builds once a Rust manifest exists.

Changes belong in this repository. The [integrated source tree](https://github.com/tefirstudio/satuk-desktop/tree/main/components/qa) tracks the verified main revision.

## Community

[Contributing](CONTRIBUTING.md) · [Conduct](CODE_OF_CONDUCT.md) · [Security](SECURITY.md) · [Issues](https://github.com/tefirstudio/satuk-desktop-qa/issues)

License pending. No open source license has been granted.
