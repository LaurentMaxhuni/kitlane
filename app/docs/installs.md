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
- any package agreements, verbatim.

A note states that package listings may be community-maintained and that installing runs a third-party installer. Homebrew and Flatpak installs are labelled as not yet verified on real machines.

If the package lists agreements, **Install** stays disabled until the user ticks *I accept these agreements for &lt;id&gt; &lt;version&gt;*. Only then is `--accept-package-agreements` passed. The acceptance is recorded in the job as package ID, version and Unix timestamp (`agreements_accepted`). It is never a default and never carries over to another version. `--accept-source-agreements` is never passed. The official `winget` source does not require source agreements; if WinGet ever reports that one does, the job stops with *Agreements* and needs attention.

The job records a fingerprint of what the user reviewed: ID, version, publisher, license, license URL, agreement text and installer type. The fingerprint is not a security hash. Immediately before launch the agent queries the provider again. If the version or fingerprint differs, the job stops with *DetailsChanged* and no installer runs.

## Execution (maintenance agent)

Confirming adds an `install_program` request to `maintenance.json` and starts the agent on demand from beside the Kitlane executable, on every platform. If the agent cannot be found or started, the request is removed again and the dialog says so. The agent turns the request into a `program_install` job and saves the job as Running before any external operation. Preflight, in order:

1. Validate the job, device and identifier.
2. Take a fresh inventory scan. On Windows this requires complete inventory, using the same warning allowlist as updates. If the catalog already matches this canonical product, the job ends *Already installed* and no installer runs.
3. Revalidate the provider and source, and query the package again.
4. Compare the result with what the user reviewed and with the agreement consent.
5. Build discrete fixed arguments and launch the installer without a shell.

| OS | Provider resolution | Source check | Install command |
| --- | --- | --- | --- |
| Windows | Microsoft App Installer from its protected WindowsApps package (shared with [program updates](program-updates.md)); no PATH lookup, shell or PowerShell. The location is checked again just before launch. | `winget source export --name winget` must match the official Microsoft source identity. `winget show` must name exactly `[<id>]`. | `winget install --id <id> --exact --source winget --version <reviewed> --scope user --silent --disable-interactivity --authentication-mode silent` plus `--accept-package-agreements` only with recorded consent |
| macOS (unverified) | `/opt/homebrew/bin/brew` or `/usr/local/bin/brew` only. The canonical path must stay at `/opt/homebrew/bin/brew`, `/usr/local/bin/brew` or `/usr/local/Homebrew/bin/brew`, with no world-writable components. Intel prefixes are often writable by the `admin` group, so group-writable components are allowed. Environment is cleared and `HOMEBREW_NO_AUTO_UPDATE=1`. | `brew info --cask --json=v2 <token>` must report that token from the `homebrew/cask` tap. | `brew install --cask <token>` |
| Linux (unverified) | `/usr/bin/flatpak` only, root-owned with no symlinked or writable components (same check as the [Flatpak inventory](linux-inventory.md)). Environment is cleared; C locale. | `flatpak remotes --user --columns=name,url` must show exactly one `flathub` remote at `https://dl.flathub.org/repo/`. `flatpak remote-info` must report the exact `app/<id>/<arch>/stable` ref. | `flatpak install --user --noninteractive flathub app/<id>/<arch>/stable` (`x86_64`/`aarch64` only) |

Rules:

- **Never passed:** `--force`, override, custom, location, hash or security bypass, reboot, or dependency flags.
- **Scope:** WinGet uses `--scope user`, so Kitlane never chooses an administrator installation. A package with only a machine-scope installer (`NO_APPLICABLE_INSTALLER`) or an elevation exit code needs attention. An installer that elevates itself can still show Windows' own UAC prompt; declining it ends the job for review.
- **Dependencies:** a WinGet package that declares dependencies, or a cask that depends on other casks or formulae, needs attention instead of silently installing unreviewed packages. Flatpak installs the app's required runtime if missing; the dialog names that runtime.
- **Installer types:** WinGet installers that registry inventory cannot observe (`portable`, `zip`, `msix`, `msstore`, and any unknown type) are refused. Casks with `pkg` artifacts need administrator approval, so they need attention. Casks with custom installers are refused.
- **Exit codes:** restart, agreement, elevation and other non-zero codes need attention, using the same mapping as updates.
- **Unparsed output:** provider output that is localized or unrecognized needs attention rather than being guessed at.
- **Bounds:** read-only queries are bounded in time and output size. A live installer is polled and is never killed.

## Verification and outcomes

After the installer exits, the agent runs a fresh inventory scan. Success (*Installed and verified*) requires exit code 0 **and** an app that the bundled catalog matches to the same canonical product ID. An exit code alone is never success.

- Exit 0 without that observation is *VerificationFailed*.
- Any outcome after the installer process existed becomes **Indeterminate**. So does an interrupted agent: an install is never replayed.
- Preflight refusals before launch are **Failed**.

Devices shows the latest install status under each proposal. Settings → Automatic updates → Update activity lists install jobs with the existing review button. An indeterminate install blocks further installs of the same product until the user reviews it there. A successful install triggers a Library rescan, so the proposal becomes *Already present*.

## Ledger compatibility

`maintenance.json` keeps schema 1:

- New data: a `program_install` job kind, an `install_program` request, and an optional `install` payload on jobs.
- Unchanged files: the payload is omitted when absent, so pre-install files load and rewrite byte-for-byte unchanged.
- Strict validation of the payload:
  - unknown fields and unsafe IDs or versions are rejected;
  - the catalog URL must be HTTPS;
  - consent must name the job's own package and version and carry a timestamp;
  - non-install jobs must not carry a payload, and install jobs must not be automatic.

## Validation status

**Verified on Windows**

- Fixture tests with an injected command runner cover exact argument lists and forbidden flags, invalid IDs, agreement consent gating, changed details, already-present products, untrusted sources, partial inventory, wrong platforms, success and failure verification, restart and elevation codes, live installers, ledger round-trip and backward compatibility, and the dialog state machine.
- An opt-in ignored test runs read-only `winget source export` and `winget show`: `cargo test -p kitlane-core read_only_native_winget_details -- --ignored`.
- No `winget install` was run and no real package was installed during development.

**Not verified**

- Real WinGet installs and the elevation, restart and agreement flows need a disposable machine.
- The exact WinGet agreement-section layout comes from documentation, not a live package. If the real layout differs, WinGet itself refuses with an agreements error and the job needs review; consent is never bypassed.
- Windows verification relies on the catalog's conservative name and publisher rules matching the new registration. Some per-user registrations may not match. In that case a working install ends as *VerificationFailed* and Indeterminate, and the user reviews it manually.
- With `--scope user`, some packages resolve to an installer type that Kitlane refuses. VLC, for example, resolves to a portable zip. Packages that only have machine-scope installers need a manual install.
- Many Linux distributions add `flathub` only to the system installation. The `--user` remote check then stops with *UntrustedSource* until the user adds the Flathub remote to their user installation.
- Homebrew and Flatpak executors are compiled for their targets and fixture-tested only; they have never run on a real Mac or Linux computer.
- macOS and Linux packages now ship `kitlane-agent` beside the UI executable (see [maintenance agent](maintenance-agent.md)). Packaging is checked in CI, but starting the agent from a real `.app` or extracted archive, and Gatekeeper's handling of the nested ad-hoc-signed helper, have not been tried on a real Mac or Linux computer.
- If the agent cannot be used, confirming an install shows the reason and queues nothing. When it is genuinely absent, for example in a development `cargo run` that did not build it, the message is *Background agent kitlane-agent is missing beside this Kitlane executable…*. On macOS and Linux a symlinked, non-executable or world-writable agent, or a world-writable folder above it, is refused with its own message.
