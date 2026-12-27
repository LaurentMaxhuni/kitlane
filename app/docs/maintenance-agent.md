# Background maintenance

The background agent `kitlane-agent` ships beside the UI executable on every platform:

| Platform | Location | Started |
| --- | --- | --- |
| Windows | `kitlane-agent.exe` in the per-user install folder | at login, only while an opt-in policy is enabled, and on demand for explicit requests |
| macOS | `Kitlane.app/Contents/MacOS/kitlane-agent` | on demand for explicit requests only |
| Linux | `kitlane-agent` beside `kitlane` in the extracted archive folder | on demand for explicit requests only |

The UI resolves the agent only from the directory of the running executable (the parent of `std::env::current_exe`); there is no PATH lookup. On macOS and Linux the executable path is canonicalized first, and the agent is refused if it is a symbolic link, not a regular executable file, world-writable, owned by a user other than Kitlane's owner or root, or if any folder above it is world-writable. Group-writable folders such as `/Applications` (`root:admin 0775`) are allowed, matching the [Homebrew executable check](installs.md). A Linux archive extracted into `/tmp` is therefore refused. The launch passes only `--background`, clears AI and release-signing credentials from the environment, and detaches standard streams. On macOS and Linux the agent runs in its own process group, so closing the launching terminal does not stop a running installer. Any other argument makes the agent exit with status 2 without touching state; packaging uses that as a smoke test.

If the agent is absent, for example in a development `cargo run` that did not build it (`cargo build --bin kitlane-agent`), the request is not queued and the UI says that the agent is missing.

## Startup

On Windows, opt-in policies register only `KitlaneMaintenance` under the current user's Run key. Disabling all policies removes that value; pending explicit requests finish, and idle disabled agents exit.

Opening a release build of Kitlane also starts the agent when an opt-in policy is enabled, so updates resume even if Windows did not start it at login. Debug builds never do this. Kitlane does not change the Windows startup switch: if you turned Kitlane off there, Settings says so. The **Background updates** status in Settings comes from the agent lock, so it shows whether the agent is running now.

On macOS and Linux there is no login start: no LaunchAgent, no systemd unit and no autostart entry. Automatic update policies and scheduled checks are Windows-only. Explicit requests such as a confirmed [install from a compatibility proposal](installs.md) start the agent on demand. It exits once no requests or active jobs remain. The idle decision and the release of the agent lock happen under the state lock, so a request queued at that moment either keeps the agent running or is picked up by a freshly started agent.

## Locks and state

A process lock (`kitlane-agent.lock`) prevents duplicate agents. The UI holds a shared lifetime lock (`kitlane-ui.lock`) so Kitlane's own installer waits for its windows to close. Both use the standard library's file locks: `LockFileEx` on Windows and `flock` on macOS and Linux. They are tested on every CI platform.

Policies, bounded requests, accepted alternatives and an audit ledger live in `maintenance.json`, separately from `state.redb`:

- Windows: `%LOCALAPPDATA%/Kitlane/`
- macOS: `~/Library/Application Support/Kitlane/`
- Linux: `$XDG_STATE_HOME/Kitlane/`, or `~/.local/state/Kitlane/`

A separate file lock serializes UI/agent mutations. Writes are validated, size bounded and atomically replaced; corrupt files remain untouched. Secrets are stored in neither file. Background processes do not receive AI or release-signing environment credentials.

## Jobs

Explicit [installs from compatibility proposals](installs.md) are `program_install` jobs. They are created only from a local confirmation, are never automatic, and follow the same indeterminate rules. An interrupted program installer is reconciled against inventory and marked indeterminate, not replayed. Settings exposes an explicit review action before a fresh attempt. Indeterminate history cannot be pruned away to bypass that guard. Provider operations and inventory verification run off the coordinator loop; a running third-party installer is never terminated when policy changes. Policy changes control future jobs.

## Windows installer and self-update

The Windows installer bundles the agent but does not launch it by default. The post-install UI launch checkbox is unchecked. The verified self-update path passes `/RESTARTMAINTENANCE=1` to resume maintenance after replacement; this parameter requests a restart and is not an authentication mechanism. With defaults off, the agent exits without performing update checks. Older updaters do not pass this parameter, so maintenance resumes at the next configured login or explicit update action after their first upgrade to this installer.

macOS/Linux automatic update execution and login registration are unsupported; their AI features, local preferences and explicit installs remain available.

## Validation status

Packaging is checked in CI on native macOS and Linux runners. Those checks cover the staged executables, the strict ad-hoc signature check on the nested agent and the bundle, the archive listing, and an agent probe run. Lock behaviour and the resolution rules are unit-tested on every platform. The following have not been tried on a real Mac or Linux computer:

- an on-demand start from an installed `.app` or extracted archive;
- whether the agent keeps running after the UI quits;
- Gatekeeper and quarantine handling of the nested helper, including App Translocation and running straight from the mounted disk image.
