# Satuk Desktop QA

[![Checks](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml/badge.svg)](https://github.com/tefirstudio/satuk-desktop-qa/actions/workflows/check.yml)

Functional acceptance, cross-session parity and performance measurements for Satuk Desktop.

**Stage** · First runnable increment. The `satuk-qa` command starts nested Xvfb sessions, runs scenario commands while sampling their process trees from `/proc`, classifies sessions as `wayland`, `x11` or `xwayland`, writes schema-versioned evidence with SHA-256 manifests, and verifies evidence for secrets before publication. A neutral demo client, `satuk-demo`, paints a solid bright window on X11 or Wayland, reports every key, pointer, resize and close event as JSON Lines, and closes on request; the `demo-x11` scenario drives it end to end on a nested Xvfb by replaying a non-secret injection plan through the XTEST extension and comparing injected presses and releases with the client log. Verified today: mapping, key echo with zero missing, extra, stuck or duplicate events, resize, clean close and exit on the X11 path; untested here: every Wayland check (blocked where no compositor exists) and the Turkish keyboard text (blocked, claim limited to US keysyms, because the nested Xvfb of the verification environment silently ignores `setxkbmap` layout changes). Wayland nested runs against a real compositor, the VM tier, input replay against real Satuk components and frame timing are not implemented yet.

## Start here

Read the [implementation scope and acceptance cases](ACCEPTANCE.md) and [desktop architecture](https://github.com/tefirstudio/satuk-desktop). Run `bash scripts/check.sh` at the repository root; with the Rust manifest present it enforces formatting, Clippy, locked tests and a locked release build.

Changes belong in this repository. The [integrated source tree](https://github.com/tefirstudio/satuk-desktop/tree/main/components/qa) tracks the verified main revision.

## Command line interface

Package `satuk-desktop-qa` builds the library `satukqa` and the binaries `satuk-qa` and `satuk-demo`. User-facing text comes from the Turkish and English catalogs in `locales/en.toml` and `locales/tr.toml` with English fallback, selected from `LC_ALL`, `LC_MESSAGES`, `LANG` and `LANGUAGE`; a completeness test keeps both catalogs in sync.

| Command | Purpose | Exit codes |
| --- | --- | --- |
| `satuk-qa run --scenario <id> --resolution <WxH> --out <dir> -- <command...>` | Starts `Xvfb :N` with `N >= 200` and `-nolisten tcp`, runs the command with `DISPLAY` set, samples its process tree, and writes `evidence.json`, `SHA256SUMS`, `stdout.log` and `stderr.log` into the output directory. Optional flags: `--tier`, `--interval-ms`, `--timeout-s`, `--refresh-hz`, `--scale`, `--profile`, `--lockfile` | 0 all results passed; 1 a result failed or the harness hit an error; 2 usage error |
| `satuk-qa scenario demo-x11 --out <dir> [--resolution <WxH>] [--timeout-s <n>] [--seconds <n>]` | Runs the `demo-x11` acceptance scenario described below at 1366x768 by default and writes an evidence bundle with the client event log and the injection plan | 0 all results passed; 1 a result failed or was blocked; 2 usage error |
| `satuk-qa scenario demo-wayland --out <dir> [--seconds <n>]` | Starts the demo client on `WAYLAND_DISPLAY` when a compositor socket exists and records `blocked` with the reason when it does not; it never reports `pass` without a compositor | 0 all results passed; 1 blocked or failed; 2 usage error |
| `satuk-demo <x11|wayland> [options]` | The neutral demo client. Maps a solid near-white window, logs every event as JSON Lines, exits on `Escape`, `WM_DELETE_WINDOW`, the Wayland close event, or `--seconds` | 0 clean exit; 1 runtime failure; 2 usage error; 3 Wayland connection failure; 4 X11 connection failure; 5 X11 connection lost |
| `satuk-qa measure --pid <pid>... --interval-ms <n> --duration-s <n> --out <file>` | Samples the process trees under the given pids and writes a JSON report of CPU percent, PSS and wakeups per second, grouped by process name | 0 success; 1 no live process or write failure; 2 usage error |
| `satuk-qa classify [--pid <pid> | --self]` | Prints `wayland`, `x11`, `xwayland` or `unknown` with reasons read from `/proc` | 0 success; 2 usage error |
| `satuk-qa verify <file>` | Validates the evidence schema and scans the document for secrets | 0 clean; 1 redaction findings; 2 schema violation |
| `satuk-qa version` | Prints the version | 0 |

Example:

```
satuk-qa run --scenario smoke --resolution 1280x720 --out out/smoke -- sh -c 'xdpyinfo | grep dimensions'
satuk-qa verify out/smoke/evidence.json
satuk-qa scenario demo-x11 --out out/demo-x11
```

## Demo client

`satuk-demo` is a deliberately neutral client for acceptance tests of both window managers: a bright solid window that reports every input event it receives, resizes, and closes on request. It never talks to Satuk components. Options:

| Option | Meaning |
| --- | --- |
| `x11` / `wayland` | Select the backend. On X11 the client uses the `x11rb` pure Rust connection (crate `x11rb` 0.14.0, features `libc`, `xtest`, `extra-traits`, without `allow-unsafe-code`); on Wayland it uses crate `wayland-client` 0.31.15 with its pure Rust backend, `wayland-protocols` 0.32.13 for `xdg_shell` and `xdg_foreign` unstable v2, and crate `xkbcommon` 0.9.0 for the compositor keymap |
| `--title <text>` | Window title (default `Satuk demo`); `WM_NAME`, `_NET_WM_NAME` and the `xdg_toplevel` title always carry it |
| `--size <WxH>` | Initial size, default 480x320; `WM_NORMAL_HINTS` and `xdg_toplevel.set_min_size` advertise an 80x60 minimum |
| `--dialog` | On X11 sets `WM_TRANSIENT_FOR` to the root window (or `--parent <id>`) and `_NET_WM_WINDOW_TYPE` to `_NET_WM_WINDOW_TYPE_DIALOG`; on X11 the window type is otherwise `_NET_WM_WINDOW_TYPE_NORMAL` |
| `--parent <pid>` | On Wayland names another demo process by pid; the parent exposes `XDG_RUNTIME_DIR/satuk-demo-<pid>.sock`, exports its toplevel through `zxdg_exporter_v2`, and the child imports the handle with `zxdg_importer_v2` and calls `set_parent_of` on its own surface |
| `--bright` | Maximum white background; the default is a solid near-white so a frame sampler can detect dark gaps; `--color` overrides both |
| `--color <name>` | One of `white`, `red`, `green`, `blue`, `yellow`, `black` |
| `--seconds <n>` | Exit by itself after n seconds |
| `--log <path>` | JSON Lines event log, default stdout; every line is flushed immediately |

`WM_CLASS` is always (`satuk-demo`, `Satuk Demo`) and the Wayland app id is `satuk-demo`. On X11 the client selects `KeyPress`, `KeyRelease`, `ButtonPress`, exposure, `StructureNotify` and `ClientMessage`, handles `WM_PROTOCOLS`/`WM_DELETE_WINDOW`, paints with `poly_fill_rectangle`, and maps keycodes to keysyms through `get_keyboard_mapping`. On Wayland it attaches a `wl_shm` buffer sized to the configure, acknowledges `xdg_surface.configure` with the exact serial, and maps `wl_keyboard` keycodes with the compositor keymap through `xkbcommon`.

Each event log line carries a monotonic `timestamp_ns` and the display name:

```
{"event":"map","window":2097152,"timestamp_ns":2933092,"display":":252"}
{"event":"key","phase":"press","keysym":"a","mods":["shift"],"timestamp_ns":...,"display":":252"}
{"event":"key","phase":"release","keysym":"ı","mods":[],"timestamp_ns":...,"display":":252"}
{"event":"pointer","button":"left","phase":"press","timestamp_ns":...,"display":":252"}
{"event":"resize","width":640,"height":400,"timestamp_ns":...,"display":":252"}
{"event":"close","reason":"delete-window","timestamp_ns":...,"display":":252"}
{"event":"exit","code":0,"timestamp_ns":...,"display":":252"}
```

Close reasons are `delete-window`, `close-request` (Wayland close event), `escape`, `timeout` and `destroyed`. Keysyms are reported under their canonical names (`a`, `A`, `Return`, `Shift_L`, `ı`, `ğ`), the same names the injection plan uses, so both sides compare without translation tables.

## Demo scenarios

`satuk-qa scenario demo-x11` proves the X11 client end to end on a fresh nested Xvfb at 1366x768. It attempts `setxkbmap tr` and records the layout that is actually active; when the layout switch cannot be applied the Turkish text check is reported as `blocked` with outcome `unsupported` and the claim is limited to US layout keysyms. The scenario then runs `satuk-demo x11 --seconds 20 --log <out>/demo-events.jsonl`, waits for the `map` line, focuses the window, and injects with `x11rb::protocol::xtest::fake_input`: the disposable non-secret text `ığuşöç+!`, `İIıi` and `Hello, Satuk! 123`, Shift and Control chords, held keys with synthetic holds of 4, 16 and 35 milliseconds at varied intervals, rapid press-then-release bursts, and a 300 millisecond long hold. It resizes the window to 640x400 with `configure_window`, sends `WM_DELETE_WINDOW`, and compares the injection plan with the client log. Results are reported per check as `pass`, `fail` or `blocked` with outcomes `measured`, `untested` or `unsupported`: `demo-map`, `demo-key-events` (missing, extra, stuck, duplicate and order-break counts, all expected to be zero), `demo-resize`, `demo-close`, `demo-exit`, `demo-holds`, `demo-rapid-releases`, `demo-turkish-text`, `demo-keyboard-layout` and `evidence-redaction`. The bundle carries `demo-events.jsonl`, `injection-plan.json`, `stdout.log`, `stderr.log`, `setxkbmap.log` and `SHA256SUMS`, and passes `satuk-qa verify`. On the verification environment of this repository the nested Xvfb ignores `setxkbmap` layout changes (it exits 0 but `setxkbmap -query` still reports `us`), so the Turkish checks are recorded as blocked there; every other check is measured and passing.

`satuk-qa scenario demo-wayland` starts the client on `WAYLAND_DISPLAY` when `$XDG_RUNTIME_DIR/<socket>` exists and checks map and clean exit; without a compositor socket it records `blocked` with the reason and never `pass`. Wayland sessions are untested here: no Wayland compositor is installed in the verification environment, so every Wayland client path beyond the connection failure and the blocked scenario record is unverified.

The comparison logic is covered by unit tests that inject a duplicate press, a missing event and a stuck release into the matcher; `tests/demox11.rs` runs the full X11 scenario inside the harness lock and `tests/demowayland.rs` asserts the blocked record.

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
- `nested`: nested display servers. Xvfb jobs are implemented with display numbers at `:200` and above, a free-display search that never touches an existing socket, a readiness probe on the socket, and SIGTERM then SIGKILL teardown by exact pid. The `demo-x11` scenario runs in this tier. Wayland nested runs and Xephyr are not implemented.
- `vm`: dedicated disposable QEMU sessions. Not implemented. TCG timings must never mix with accelerated hardware baselines.
- `hardware`: dedicated accelerated runners. Not implemented.

## Not implemented yet

Wayland nested runs against a real compositor (the `demo-wayland` scenario and the Wayland backend of the demo client exist but are unverified without one), VM tier QEMU jobs, Xephyr jobs, synthetic input replay against real Satuk components (the neutral demo client is the only driven surface), frame timing and dark-gap measurement, screenshot capture, renderer and driver probing, cold and warm launch separation, presentation counts, and baseline versus candidate matched-run orchestration. The acceptance cases that need those components (unreachable surfaces, stale frames, busy mount warnings, lost log segments) are covered today only by the harness self-tests for injected failures and injected redaction findings.

## Community

[Contributing](CONTRIBUTING.md) · [Conduct](CODE_OF_CONDUCT.md) · [Security](SECURITY.md) · [Issues](https://github.com/tefirstudio/satuk-desktop-qa/issues)

License pending. No open source license has been granted.
