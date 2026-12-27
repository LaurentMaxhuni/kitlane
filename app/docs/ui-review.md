# Native UI review

## Audit regression fixtures — 2026-10-26

`--page pair-consent --state generated` renders a synthetic, unexpired generated code; `pair-review --state normal` renders an entered code. Check both themes for readable glyphs. Devices `error` and `loading` now exercise sync feedback with a paired peer; `long` exercises a long peer name. Worker actions remain disabled.

Run automated captures using `Start-Process -WindowStyle Hidden`, with stdout/stderr redirected to files, to avoid interrupting desktop use. Wait for completion and check the exit code. Font-width, compact first-row/publisher visibility, search-count clipping, device retry clicks and Library wheel scrolling have headless regression coverage in the Rust tests.

`ui-preview` renders the actual Kitlane egui shell in a native eframe window using sanitized fixtures. It is available only in debug builds. It does not construct the production app, start inventory workers, read a vault, or connect to sync services.

Run from `app` with an absolute PNG output path. Create the output directory first:

```powershell
cargo run --bin ui-preview -- --page library --theme light --state normal --width 1360 --height 900 --output C:\temp\kitlane-library-light.png
cargo run --bin ui-preview -- --page devices --theme dark --state normal --width 1000 --height 680 --output C:\temp\kitlane-devices-dark.png
cargo run --bin ui-preview -- --page settings --theme light --state normal --width 480 --height 640 --output C:\temp\kitlane-settings-narrow.png
```

All six options are required. Pages: `library`, `devices`, `settings`. Themes: `light`, `dark`. Fixture states: `normal`, `empty`, `loading`, `error`, `long`. Width bounds: 480–4096; height bounds: 360–2160. Existing output files are replaced. `--help` prints usage without opening a window.

The wrapper installs the production fonts/theme and image loaders, requests a viewport screenshot after at least 12 frames and 250 ms, writes the returned RGBA pixels as PNG, and closes. UI scaling is fixed at one pixel per point. Native window sizing can still be constrained by the display, so compare actual image dimensions. A missing screenshot event times out after 15 seconds; rendering or saving errors exit unsuccessfully. The harness requires a working desktop session and graphics driver.

## Review matrix

Capture every page in both themes at 1360×900 and 480×640. Inspect Library and Devices with each fixture state, including long labels at narrow width. Check:

- Navigation, primary action, app names, versions, publishers, and statuses remain readable.
- Light/dark surfaces, text, separators, selected navigation, and focus indicators keep useful contrast.
- Native scrolling reveals all content without clipped labels or overlapping controls.
- Empty/loading/error states explain current status and next action consistently.
- Device differences, scan timestamps, and warnings remain visible.
- Settings inputs and action labels remain usable at narrow width.

Keep earlier screenshots as a baseline and compare at matching page/theme/state/size. The harness records pixels; review layout changes visually rather than treating renderer-dependent antialiasing differences as failures.

Run parser validation with `cargo test --bin ui-preview preview::tests`. Capture generation does not prove production actions work: test keyboard traversal, text input, cancellation, vault locking, and normal scan/sync behavior separately with disposable data. Never use screenshots containing real device identities, installed software, credentials, or vault material as review fixtures.

Additional states: `automation` scrolls Settings to automatic updates, `alternatives` opens the Library comparison form, `ai-settings` reveals the Settings API-key form, and `filtered` shows a search with no results in the active Library filter.

API references: cached egui 0.36.2 `viewport.rs` defines `ViewportCommand::Screenshot(UserData)`; `data/input/event.rs` returns `Event::Screenshot { viewport_id, user_data, image }`. eframe 0.36.2 `epi.rs` defines `App::logic` and `App::ui`.

## Redesign validation — 2026-10-11

Reviewed native Windows captures of Library, Devices, and Settings in both themes at widths 480, 900, and 1440 (height 900). Also reviewed Library empty/loading/error/long-label states at 480×640. Captures use sample inventory, saved under ignored `target/ui-previews/`. Layout fixes include aligned table columns, consistent card widths, bounded labels, explicit disabled action colors, wrapped error messages, and accessible scrolling on small windows.

Workspace tests cover all pages/themes at three widths, idle repaint behavior, keyboard navigation, appearance selection, and inventory search. Production Windows executable receives a separate launch/close smoke check with disposable local storage. macOS/Linux visual validation and live credential-store tests remain outside this Windows review.

Added `egui_extras` for bundled SVG loaders/native tables and `image` for PNG loading/captures. Initial production window size is 1200×780; minimum remains 480×360. No production environment variables or sync defaults changed. Installation, automatic updates, and AI alternatives remain unavailable in this milestone.

## Controls and Settings review — 2026-10-20

Reviewed native Windows fixture captures of appearance choices, setup inputs, pairing, Settings, automatic-update selection, AI forms, and Library search recovery. Captures cover light/dark themes and requested widths of 480, 900, 1000, and 1440; Windows display scaling can change the output pixel dimensions. Before/after images are under ignored `target/ui-previews/`.

Appearance radio cards now accept clicks across their whole surface, expose their selected radio state to accessibility, and support keyboard activation. A regression test reproduced ignored clicks in card padding before the fix and verifies mouse and Space activation afterward. AI forms use the shared square checkboxes and padded, labelled inputs. Library search has an explicit label, a focus outline, and a reset action for empty filtered results. Settings groups appearance and motion, library preferences, updates, AI, and account/privacy; update selection has a bounded scroll area and activity uses readable status labels.

Workspace tests, formatting, and Clippy with warnings denied passed on Windows. Fixture rendering disables worker-dependent actions; live AI requests, installing updates, and account changes were not exercised in this visual pass. Interactive macOS/Linux review remains pending.

## Layout rebuild, 2026-12-27

The Library is one full-height list with a lane per operating system: a check, a cross or a question mark, with this computer's lane tinted. Marks with evidence link to their source. Selecting a row opens details beside the list from 1080 px, and in place of it below that. Settings uses name and control columns instead of cards. Devices scrolls as one page; compatibility notes sit under each proposal.

Emphasis uses Inter at weight 600 (`theme::semibold`), because egui's `strong()` changes only colour. Page scrollbars sit in the window gutter and scroll fades are off. Tests cover name alignment, the Library footer fitting without page scroll, row selection and font weight.

The install confirmation scrolls above fixed buttons. New preview states cover it (`install`), a mostly unmatched library (`many`), the assistant chat (`chat`) and AI identification (`identify`).

Reviewed native Windows preview captures of every page in both themes at 1200×780, plus main pages at 480 px and 800 px. macOS/Linux rendering has not been reviewed.
