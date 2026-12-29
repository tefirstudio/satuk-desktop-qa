# Satuk Desktop QA

[![Checks](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml/badge.svg)](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml)

Functional acceptance, cross-session parity and performance measurements for Satuk Desktop.

**Stage** · First runnable increment. The `satuk-qa` command starts nested Xvfb sessions, runs scenario commands while sampling their process trees from `/proc`, classifies sessions as `wayland`, `x11` or `xwayland`, writes schema-versioned evidence with SHA-256 manifests, and verifies evidence for secrets before publication. Wayland nested runs, the VM tier, input trace replay against real components and frame timing are not implemented yet.

## Start here

Read the [implementation scope and acceptance cases](ACCEPTANCE.md) and [desktop architecture](https://github.com/tefirstudio/satuk-desktop). Run `bash scripts/check.sh` at the repository root; with the Rust manifest present it enforces formatting, Clippy, locked tests and a locked release build.

Changes belong in this repository. The [integrated source tree](https://github.com/tefirstudio/satuk-desktop/tree/main/components/qa) tracks the verified main revision.

## Command line interface

Package `satuk-desktop-qa` builds the library `satukqa` and the binary `satuk-qa`. User-facing text comes from Turkish and English catalogs with English fallback, selected from `LC_ALL`, `LC_MESSAGES`, `LANG` and `LANGUAGE`.

| Command | Purpose | Exit codes |
| --- | --- | --- |
| `satuk-qa run --scenario <id> --resolution <WxH> --out <dir> -- <command...>` | Starts `Xvfb :N` with `N >= 200` and `-nolisten tcp`, runs the command with `DISPLAY` set, samples its process tree, and writes `evidence.json`, `SHA256SUMS`, `stdout.log` and `stderr.log` into the output directory. Optional flags: `--tier`, `--interval-ms`, `--timeout-s`, `--refresh-hz`, `--scale`, `--profile`, `--lockfile` | 0 all results passed; 1 a result failed or the harness hit an error; 2 usage error |
| `satuk-qa measure --pid <pid>... --interval-ms <n> --duration-s <n> --out <file>` | Samples the process trees under the given pids and writes a JSON report of CPU percent, PSS and wakeups per second, grouped by process name | 0 success; 1 no live process or write failure; 2 usage error |
| `satuk-qa classify [--pid <pid> | --self]` | Prints `wayland`, `x11`, `xwayland` or `unknown` with reasons read from `/proc` | 0 success; 2 usage error |
| `satuk-qa verify <file>` | Validates the evidence schema and scans the document for secrets | 0 clean; 1 redaction findings; 2 schema violation |
| `satuk-qa version` | Prints the version | 0 |

Example:

```
satuk-qa run --scenario smoke --resolution 1280x720 --out out/smoke -- sh -c 'xdpyinfo | grep dimensions'
satuk-qa verify out/smoke/evidence.json
```

## Evidence schema (version 1)

`evidence.json` carries `version`, `run`, `environment`, `results`, `metrics`, `artifacts`, `reproduction` and `notes`.

- `run`: run id, UTC timestamp, scenario id, tier (`fast`, `nested`, `vm`, `hardware`), source revision, lockfile SHA-256, profile and locale.
- `environment`: kernel release, distribution pretty name from `/etc/os-release`, CPU model, logical CPU count, total memory, virtualization kind (`none`, `vmware`, `kvm`, `qemu`, `unknown`) detected from the DMI vendor and product names plus the hypervisor CPU flag, session type (`wayland`, `x11`, `xwayland`, `none`), graphics mode (`software`, `accelerated`, `unknown`), resolution, refresh rate and scale. The `renderer` and `driver` fields exist and are `null` until a renderer probe is implemented.
- `results`: one entry per checked fact with `status` (`pass`, `fail`, `blocked`, `not-run`), `outcome` (`measured`, `untested`, `unsupported`), a detail sentence and the duration in milliseconds. Known regressions are listed individually and are never collapsed into a single summary.
- `metrics`: name, value, unit, method and uncertainty.
- `artifacts`: relative path, SHA-256, kind (`screenshot`, `log`, `fixture`, `other`) and a sentence on what the artifact proves.

`SHA256SUMS` lists the hash of every file in the output directory except itself.

## Measurement

All measurements come from `/proc`. Proportional set size is read from `smaps_rollup`, CPU seconds from the `stat` `utime` and `stime` fields scaled by the clock tick value, wakeups from the `status` context switch counters as a proxy, and process trees from `stat` parent pids; the `comm` parser tolerates spaces and parentheses. Reports separate the `compositor`, `shell`, `xserver`, `xwayland` and `helper` groups by process name and add an inclusive total. CPU percent is the CPU seconds delta divided by wall seconds times 100; wakeups per second use the context switch delta. The `rustix` crate provides the safe `sysconf` and signal calls; the `libc` equivalents are `unsafe fn` and would violate the `unsafe_code = "forbid"` policy.

## Redaction

`verify` fails on private key block markers, token prefixes (`ghp_`, `github_pat_`, `AKIA`, `xox`), IPv4 addresses, absolute paths under `/home/`, email addresses, `password=`, `token=` and `secret=` assignments, and the local hostname compared without logging it. Findings report line, column and category only; matched values are never echoed. `AKIA` is matched case-sensitively and the other patterns case-insensitively; `xox` is intentionally broad and may flag benign text, which keeps the check fail-closed. `run` scans the scenario details, notes and captured logs with the same scanner and records a separate `fail` result when something is found.

## Test tiers

- `fast`: display-independent checks for redaction, classification, `/proc` measurement and evidence handling. Implemented.
- `nested`: nested display servers. Xvfb jobs are implemented with display numbers at `:200` and above, a free-display search that never touches an existing socket, a readiness probe on the socket, and SIGTERM then SIGKILL teardown by exact pid. Wayland nested runs and Xephyr are not implemented.
- `vm`: dedicated disposable QEMU sessions. Not implemented. TCG timings must never mix with accelerated hardware baselines.
- `hardware`: dedicated accelerated runners. Not implemented.

## Not implemented yet

Wayland nested runs, VM tier QEMU jobs, Xephyr jobs, input trace replay and synthetic keyboard generation against real components, frame timing and dark-gap measurement, screenshot capture, renderer and driver probing, cold and warm launch separation, presentation counts, and baseline versus candidate matched-run orchestration. The acceptance cases that need those components (unreachable surfaces, stale frames, busy mount warnings, lost log segments) are covered today only by the harness self-tests for injected failures and injected redaction findings.

## Community

[Contributing](CONTRIBUTING.md) · [Conduct](CODE_OF_CONDUCT.md) · [Security](SECURITY.md) · [Issues](https://github.com/tefirstudio/satuk-desktop-qa/issues)

License pending. No open source license has been granted.
