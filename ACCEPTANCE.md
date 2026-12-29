## Purpose

Build a repeatable test harness and a redacted evidence format for the two sessions. Separate correctness, compatibility, accessibility, resource cost and subjective appearance.

## Implementation

1. Provide a fast display-independent tier for policy, configuration, IPC and recorded input traces. Add nested Wayland, Xvfb and Xephyr jobs plus dedicated disposable QEMU sessions. Reserve virtualized full-session tests for isolated runners. Never attach tests to an active user's desktop.
2. Track the exact revision, dependency locks, renderer, driver, resolution, refresh rate, scale, locale, profile, CPU, memory and virtualization. Never mix TCG timings with accelerated hardware baselines.
3. Measure idle proportional set size from process memory maps, total CPU time, wakeups and presentation counts. Separate compositor, shell, X server, XWayland and optional services, then publish the inclusive total. Separate cold and warm launches.
4. Generate synthetic non-secret text at short and normal press lengths and different inter-key intervals. Compare event counts, characters, repeats and releases. Include Turkish Q, F, intl and US, modifier chords, focus transitions and intentionally held keys.
5. Timestamp a known bright reference surface during startup, session transitions and shutdown. Measure consecutive dark samples, total and longest gap, sampling period, capture overhead and uncertainty. Detect missing frames separately. Redact evidence before publication.

## Acceptance

- Prove the harness detects injected duplicate and missing events, an unreachable surface, a stale frame, a busy mount warning and a lost log segment. Reject an XWayland client mislabeled as native X11.
- Run matched baseline and candidate sessions and produce machine-readable results plus a short human report. Distinguish measured, untested and unsupported outcomes.
- Verify evidence contains no passwords, private infrastructure, tokens or user-identifying output. Label concept art separately from real captures.
