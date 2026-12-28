# Installing apps from compatibility proposals

Devices → a peer → **Shared apps & compatibility** lists [compatibility proposals](compatibility-plans.md) for this computer. A **Review required** entry with exactly one catalog package for this computer's OS shows **Install with WinGet / Homebrew / Flathub**. Nothing installs until the user clicks that button, reviews the confirmation dialog and clicks **Install** on this computer.

## Trust boundary

- Installs run only on the computer where the user clicks. The paired peer only supplies the inventory that produced the proposal. No account, sync or server path can create, edit or start an install. The only writers of install requests are the local UI and the local `maintenance.json` ledger.
- No background, scheduled or automatic installs exist. Install jobs are `automatic: false` by construction. Validation rejects any other value, and the agent's permission check refuses automatic install jobs.
- The package identifier comes only from `PlanEntry.install` (`Product::install_target`). That means one unambiguous catalog package for this OS's manager, and only when curated availability is *Available*. It is re-validated with `InstallTarget::valid_id` immediately before arguments are built. Identifiers are never derived from names.
- Kitlane and package-manager packages (`Microsoft.AppInstaller`, `Microsoft.DesktopAppInstaller`, anything containing `kitlane`) are refused.

## Confirmation dialog

Opening the dialog runs a bounded, read-only provider query off the UI thread. The dialog shows:

- the package manager, exact package ID and catalog source link;
- the name, publisher, version, license, license/privacy/homepage links and installer type that the provider reports;
- for WinGet, the installer scope: *Your user only* or *Machine-wide (all users)*;
- any package agreements, verbatim.

A note states that package listings may be community-maintained and that installing runs a third-party installer. Homebrew and Flatpak installs are labelled as not yet verified on real machines.

If the package lists agreements, **Install** stays disabled until the user ticks *I accept these agreements for &lt;id&gt; &lt;version&gt;*. Only then is `--accept-package-agreements` passed. The acceptance is recorded in the job as package ID, version and Unix timestamp (`agreements_accepted`). It is never a default and never carries over to another version. `--accept-source-agreements` is never passed. The official `winget` source does not require source agreements; if WinGet ever reports that one does, the job stops with *Agreements* and needs attention.

### Machine-wide installs (WinGet)

`winget show` always runs in user scope first. Kitlane re-runs the same fixed, bounded query with `--scope machine` only when user scope has no acceptable installer: none is reported, WinGet returns `NO_APPLICABLE_INSTALLER` (`0x8A150010`), or the installer type is one inventory cannot observe (`portable`, `zip`, `msix`, `msstore`, unknown). Any other user-scope refusal stops without a machine-scope query: dependencies, a different identifier, unrecognized output, an unusable version or a provider error. Machine scope is never chosen when user scope works. Portable and zip installers are refused in both scopes, and the refusal names both scopes.

For a machine-scope package, before any other detail, the dialog says that the install is machine-wide, that it affects all users of this computer, and that Windows will ask for administrator approval. **Install** stays disabled until the user ticks a separate **Allow administrator install** checkbox. This is in addition to the agreements checkbox when the package lists agreements. The job records the scope (`scope: "machine"`) and that consent (`administrator_approved`: package ID, version, Unix timestamp). The consent applies to that package version only. User-scope jobs never carry it.

The job records a fingerprint of what the user reviewed: ID, version, publisher, license, license URL, agreement text and installer type. The fingerprint is not a security hash. Immediately before launch the agent queries the provider again, with the same user-first scope rule. If the version, fingerprint or chosen scope differs, the job stops with *DetailsChanged* and no installer runs. A reviewed user install never silently becomes machine-wide, and the reverse never happens either.

## Execution (maintenance agent)

Confirming adds an `install_program` request to `maintenance.json` and starts the agent on demand from beside the Kitlane executable, on every platform. If the agent cannot be found or started, the request is removed again and the dialog says so. The agent turns the request into a `program_install` job and saves the job as Running before any external operation. Preflight, in order:

1. Validate the job, device and identifier.
2. Take a fresh inventory scan. On Windows this requires complete inventory, using the same warning allowlist as updates. If the catalog already matches this canonical product, the job ends *Already installed* and no installer runs.
3. Revalidate the provider and source, and query the package again.
4. Compare the result with what the user reviewed, and check the agreement and administrator consent.
5. Build discrete fixed arguments and launch the installer without a shell.

| OS | Provider resolution | Source check | Install command |
| --- | --- | --- | --- |
| Windows | Microsoft App Installer from its protected WindowsApps package (shared with [program updates](program-updates.md)); no PATH lookup, shell or PowerShell. The location is checked again just before launch. | `winget source export --name winget` must match the official Microsoft source identity. `winget show` must name exactly `[<id>]`. | `winget install --id <id> --exact --source winget --version <reviewed> --scope <user\|machine> --silent --disable-interactivity --authentication-mode silent`, plus `--accept-package-agreements` only with recorded consent. `machine` requires recorded administrator consent. |
| macOS (unverified) | `/opt/homebrew/bin/brew` or `/usr/local/bin/brew` only. The canonical path must stay at `/opt/homebrew/bin/brew`, `/usr/local/bin/brew` or `/usr/local/Homebrew/bin/brew`, with no world-writable components. Intel prefixes are often writable by the `admin` group, so group-writable components are allowed. Environment is cleared and `HOMEBREW_NO_AUTO_UPDATE=1`. | `brew info --cask --json=v2 <token>` must report that token from the `homebrew/cask` tap. | `brew install --cask <token>` |
| Linux (unverified) | `/usr/bin/flatpak` only, root-owned with no symlinked or writable components (same check as the [Flatpak inventory](linux-inventory.md)). Environment is cleared; C locale. | `flatpak remotes --user --columns=name,url` must show exactly one `flathub` remote at `https://dl.flathub.org/repo/`. `flatpak remote-info` must report the exact `app/<id>/<arch>/stable` ref. | `flatpak install --user --noninteractive flathub app/<id>/<arch>/stable` (`x86_64`/`aarch64` only) |

Rules:

- **Never passed:** `--force`, override, custom, location, hash or security bypass, reboot, or dependency flags.
- **Scope:** WinGet uses `--scope user` unless the user reviewed and allowed a machine-wide install (see above). Kitlane and its agent never elevate themselves and never use `runas`. For `--scope machine`, WinGet or the installer requests elevation, and Windows shows its UAC prompt in the user's interactive session. Kitlane passes no other flag for it. Homebrew and Flatpak keep their user-level installs.
- **Declined administrator approval:** if a machine-scope install exits with WinGet's `INSTALL_CANCELLED_BY_USER` (`0x8A15010C`), or with `0x800704C7`, *and* a readable fresh scan shows the product is not installed, the job ends **Cancelled** with *Administrator approval declined*. `0x800704C7` is Windows' `HRESULT_FROM_WIN32(ERROR_CANCELLED)`, which a declined UAC prompt produces; it is a Windows code, not a WinGet one. This outcome is not Indeterminate, does not block a later explicit attempt and is never retried. If the scan is unreadable or the product appeared, the usual indeterminate rules apply.
- **Elevation codes:** `INSTALLER_PROHIBITS_ELEVATION` (`0x8A150056`), `COMMAND_REQUIRES_ADMIN` (`0x8A150019`), `ERROR_ELEVATION_REQUIRED` (`740`/`0x800702E4`) and access-denied codes need attention as *Elevation*. `NO_APPLICABLE_INSTALLER` at install time needs attention. Other codes, including `SHELLEXEC_INSTALL_FAILED` (`0x8A150006`), follow the indeterminate rules. Install-only mappings live in `installs.rs`. The automatic-update path in `program_updates.rs` is unchanged and never uses machine scope; elevation there still means needs-attention.
- **Dependencies:** a WinGet package that declares dependencies, or a cask that depends on other casks or formulae, needs attention instead of silently installing unreviewed packages. Flatpak installs the app's required runtime if missing; the dialog names that runtime.
- **Installer types:** WinGet installers that registry inventory cannot observe (`portable`, `zip`, `msix`, `msstore`, and any unknown type) are refused. Casks with `pkg` artifacts need administrator approval, so they need attention. Casks with custom installers are refused.
- **Exit codes:** restart (`3010`, `1641`, `0x8A150109`–`0x8A15010B`), agreement, elevation and other non-zero codes need attention in both scopes. Apart from the install-only codes above, the mapping is the same as for updates. No install is ever retried automatically.
- **Unparsed output:** provider output that is localized or unrecognized needs attention rather than being guessed at.
- **Bounds:** read-only queries are bounded in time and output size. A live installer is polled and is never killed.

## Verification and outcomes

After the installer exits, the agent runs a fresh inventory scan. Success (*Installed and verified*) requires exit code 0 **and** an app that the bundled catalog matches to the same canonical product ID, registered in the requested scope. For WinGet that means `User` scope (HKCU) for user jobs and `Machine` scope (HKLM) for machine jobs. An exit code alone is never success.

This scope check is new for user jobs. Before machine scope existed, a user-scope job whose installer elevated itself and registered in HKLM counted as verified. It now ends *VerificationFailed* and Indeterminate, so the user reviews it.

- Exit 0 without that observation is *VerificationFailed*.
- Any outcome after the installer process existed becomes **Indeterminate**. So does an interrupted agent: an install is never replayed.
- Preflight refusals before launch are **Failed**.

Devices shows the latest install status under each proposal. Settings → Automatic updates → Update activity lists install jobs with the existing review button. An indeterminate install blocks further installs of the same product until the user reviews it there. A successful install triggers a Library rescan, so the proposal becomes *Already present*.

## Ledger compatibility

`maintenance.json` keeps schema 1:

- New data: a `program_install` job kind, an `install_program` request, and an optional `install` payload on jobs. The payload has optional `scope` and `administrator_approved` fields.
- Unchanged files: the payload is omitted when absent, so pre-install files load and rewrite byte-for-byte unchanged. `scope` is omitted for user scope and defaults to user, so user-scope jobs written before machine scope existed also load and rewrite byte-for-byte unchanged.
- Strict validation of the payload:
  - unknown fields and unsafe IDs or versions are rejected;
  - the catalog URL must be HTTPS;
  - consent must name the job's own package and version and carry a timestamp;
  - machine scope is WinGet-only and requires `administrator_approved`, and user scope must not carry it;
  - non-install jobs must not carry a payload, and install jobs must not be automatic.

## Validation status

**Verified on Windows**

- Fixture tests with an injected command runner cover exact argument lists and forbidden flags, invalid IDs, agreement consent gating, changed details, already-present products, untrusted sources, partial inventory, wrong platforms, success and failure verification, restart and elevation codes, live installers, ledger round-trip and backward compatibility, and the dialog state machine.
- Machine-scope fixtures cover user-first scope selection, the fallback triggers, refusals that never fall back, portable/zip refused in both scopes, exact `--scope machine` arguments with no elevation verb, scope changes after review, missing administrator consent, HKLM-only verification, declined-approval codes with and without scan evidence, restart and unknown codes, no retries, both dialog checkboxes and the machine-wide warning text.
- An opt-in ignored test runs read-only `winget source export` and `winget show` and prints the chosen scope for a fixed survey list: `cargo test -p kitlane-core read_only_native_winget_details -- --ignored --nocapture`.
- No `winget install` was run and no real package was installed during development.

**Not verified**

- Real WinGet installs and the elevation, restart and agreement flows need a disposable machine. No machine-scope install has run, so these are unconfirmed: that the UAC prompt appears when the agent launches WinGet from the interactive session; that `--silent --disable-interactivity` does not suppress WinGet's own elevation request; and which exit code a declined prompt actually produces. If the code is not one of the two declined codes, the job follows the indeterminate rules. For example, WinGet may report a decline as `SHELLEXEC_INSTALL_FAILED` (`0x8A150006`). Three of the surveyed packages (VLC, Chrome, Notepad++) use MSI-based `wix` installers. A silent per-machine MSI started from an unelevated process may fail with an MSI error instead of raising the UAC prompt, and that also ends Indeterminate. The agent runs unelevated: it starts from the UI or from the HKCU `Run` key, with no elevation manifest. If Kitlane itself were started as administrator, the agent would inherit that and Windows would show no prompt.
- The exact WinGet agreement-section layout comes from documentation, not a live package. If the real layout differs, WinGet itself refuses with an agreements error and the job needs review; consent is never bypassed.
- Windows verification relies on the catalog's conservative name and publisher rules matching the new registration. Some per-user registrations may not match. In that case a working install ends as *VerificationFailed* and Indeterminate, and the user reviews it manually.
- The read-only survey (`winget show` only, 2026-11-28) found that VLC, Notepad++, Firefox, Chrome, Steam and OBS Studio have no acceptable user-scope installer, and each resolves to an acceptable one in machine scope. VLC and Notepad++ (portable zip in user scope) resolve to `wix`. Firefox, Steam and OBS Studio (no user-scope installer) resolve to `nullsoft`. Chrome (no user-scope installer) resolves to `wix`. Spotify still resolves in user scope. These are provider listings, not installs: whether each machine-wide install then registers in HKLM under a name the catalog matches has not been observed.
- Many Linux distributions add `flathub` only to the system installation. The `--user` remote check then stops with *UntrustedSource* until the user adds the Flathub remote to their user installation.
- Homebrew and Flatpak executors are compiled for their targets and fixture-tested only; they have never run on a real Mac or Linux computer.
- macOS and Linux packages now ship `kitlane-agent` beside the UI executable (see [maintenance agent](maintenance-agent.md)). Packaging is checked in CI, but starting the agent from a real `.app` or extracted archive, and Gatekeeper's handling of the nested ad-hoc-signed helper, have not been tried on a real Mac or Linux computer.
- If the agent cannot be used, confirming an install shows the reason and queues nothing. When it is genuinely absent, for example in a development `cargo run` that did not build it, the message is *Background agent kitlane-agent is missing beside this Kitlane executable…*. On macOS and Linux a symlinked, non-executable or world-writable agent, or a world-writable folder above it, is refused with its own message.
