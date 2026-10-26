# Desktop Audit Fixes Implementation Plan

**Goal:** Resolve the five approved findings in the desktop audit.
**Architecture:** Keep the existing egui shell and worker protocol. Repair font setup, expose existing sync feedback with a retry action, and adapt Library spacing to available window height/width.
**Tech stack:** Rust, egui/eframe 0.36.2, existing fixture harness.
**Spec:** `docs/audits/2026-10-26-desktop.md`, findings 1–5; user approved implementation.

## Constraints and review focus

- No new dependencies or changes to credentials, consent, networking or inventory.
- Preview processes must use `Start-Process -WindowStyle Hidden`.
- Use the clean existing checkout on a feature branch; preserve unrelated files.
- Check generated/review codes at 24 and 32 points, both themes.
- Device errors must survive opening pairing; retry must queue only RefreshDevices, disable while busy, and clear stale feedback on success.
- At 480×360 and 480×640, show an app row immediately; at narrow/desktop sizes keep search feedback inside its clip rectangle.
- Preserve long-name truncation, scrolling and keyboard accessibility.

## Tasks

- [ ] Font: add a regression in `app/src/theme.rs` proving nonzero code widths; observe failure; assign the existing embedded Inter font to the empty Monospace family; rerun and commit.
- [ ] Devices: add a worker-event/render regression in `app/src/shell.rs`; observe hidden failure; render sync status and refresh/retry in `app/src/devices.rs`, preserve errors in `app/src/pairing.rs`, clear old failures on a successful device refresh; rerun and commit.
- [ ] Library: add rendered geometry checks in `app/src/shell.rs` for visible first row and unclipped count; observe failure; compact the header/summary in `app/src/view.rs`, reserve search result width, and size the table from remaining height; rerun, inspect hidden screenshots and commit.
- [ ] Setup: correct the retired-protocol sentence in `app/src/view.rs`, inspect a hidden final-step capture and commit. No test that merely mirrors copy.
- [ ] Verify: workspace tests, formatting and Clippy; hidden visual samples in both themes at compact and desktop sizes; whole-change review. Record evidence in this file.

## Execution record

Started from `c56ff0d`; clean worktree. Existing native preview and test worker are available. Audit already reproduced the zero-width monospace bug and hidden sync-error path.
