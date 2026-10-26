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

- [x] Font: add a regression in `app/src/theme.rs` proving nonzero code widths; observe failure; assign the existing embedded Inter font to the empty Monospace family; rerun and commit.
- [x] Devices: add a worker-event/render regression in `app/src/shell.rs`; observe hidden failure; render sync status and refresh/retry in `app/src/devices.rs`, preserve errors in `app/src/pairing.rs`, clear old failures on a successful device refresh; rerun and commit.
- [x] Library: add rendered geometry checks in `app/src/shell.rs` for visible first row and unclipped count; observe failure; compact the header/summary in `app/src/view.rs`, reserve search result width, and size the table from remaining height; rerun, inspect hidden screenshots and commit.
- [x] Setup: correct the retired-protocol sentence in `app/src/view.rs`, inspect a hidden final-step capture and commit. No test that merely mirrors copy.
- [x] Verify: workspace tests, formatting and Clippy; hidden visual samples in both themes at compact and desktop sizes; whole-change review. Record evidence in this file.

## Execution record

Started from `c56ff0d`; clean worktree. Existing native preview and test worker are available. Audit already reproduced the zero-width monospace bug and hidden sync-error path.

- `a302168`: font regression failed with widths `[0.0, 0.0]`, then passed at 24/32 points in both themes after assigning an embedded fallback.
- `97e7b7e`: device-failure render regression failed, then passed. Final test clicks Refresh twice, proves only one RefreshDevices command is queued while busy, confirms no upload, and checks success clears feedback.
- `939d1bc`: compact first-app and result-count tests failed, then passed. Tightened the count test to reserve 12 points for the floating page scrollbar after visual inspection. Also verifies first publisher is visible at 480×360.
- `d1efaba`: corrected setup copy; verified final-step native screenshot.
- Added generated-code and representative device-error/loading fixtures. Captured 12 final cases with hidden processes: Library normal at 480×360/light, 480×640/dark, 1360×900/light; Library long/dark and loading/light at 480×640, details/dark at 1000×700; Devices error/light at 480×640 and loading/dark at 1000×700; generated code light/480×640 and dark/1000×700; review code dark/480×640; setup review light/1000×700.
- Whole-change source review raised a possible table-height feedback loop. The wheel test passed before changing that expression, so this was not a reproduced regression. Replaced it with an explicitly content-relative calculation and retained the passing footer-reachability test.
- Final workspace tests: 232 executions passed, 5 ignored (GUI tests execute in both application/preview targets). Formatting check and Clippy with `-D warnings` passed. Only incremental-cache hard-link/copy warnings remain in the build environment. Full logs: ignored `app/target/audit-fixes-2026-10-26/`.
- Refreshed the ignored code-only Graphify index at `app/src/graphify-out/graph.json`.
- Live Google login, physical two-device sync and macOS/Linux interaction remain outside this change's verification. All native capture processes ran hidden and finished.
