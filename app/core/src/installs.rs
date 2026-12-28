//! Explicit, user-confirmed install of ONE reviewed catalog package on THIS computer.
//!
//! There are exactly two local callers: the desktop UI (read-only [`inspect`] before
//! its confirmation dialog) and the local maintenance agent (executing a ledger job
//! that the UI wrote after the user clicked Install and confirmed). Nothing in sync,
//! account or server code reaches this module, and no job is ever created
//! automatically. Success requires a fresh inventory observation of the same
//! canonical catalog product; an installer exit code alone is never success.
//!
//! WinGet (Windows) reuses the protected App Installer resolution, source identity
//! validation and bounded probes from `program_updates`. Homebrew (macOS) and Flatpak
//! (Linux) executors are compiled and fixture-tested only; they have not been run on
//! real machines.

use crate::{
    catalog::{Catalog, InstallTarget, MatchOutcome, PackageManager},
    maintenance::{InstallJob, PackageScope, valid_package_version},
    model::{DeviceInfo, InstallScope, InstalledApp, InventorySnapshot, Platform},
    program_updates::{
        ProgramUpdateOutcome, ProgramUpdateReason as Reason, exit_reason,
        inventory_warnings_allow_update, validate_source_export,
    },
};

/// Bound on agreement text kept for display and fingerprinting.
const MAX_TERMS: usize = 8 * 1024;
const MAX_NOTE: usize = 1024;
pub const FLATHUB_URL: &str = "https://dl.flathub.org/repo/";
/// WinGet installer types whose result the uninstall-registry inventory can observe.
const WINGET_INSTALLER_TYPES: [&str; 6] = ["exe", "msi", "wix", "nullsoft", "inno", "burn"];
/// APPINSTALLER_CLI_ERROR_NO_APPLICABLE_INSTALLER (WinGet return codes).
const WINGET_NO_APPLICABLE_INSTALLER: u32 = 0x8A15_0010;
/// Cancellation codes after a machine-scope install was launched:
/// APPINSTALLER_CLI_ERROR_INSTALL_CANCELLED_BY_USER (WinGet-documented), and
/// HRESULT_FROM_WIN32(ERROR_CANCELLED), which Windows reports when the UAC consent
/// prompt is declined (Windows-documented, not listed by WinGet).
const WINGET_DECLINED: [u32; 2] = [0x8A15_010C, 0x8007_04C7];
/// APPINSTALLER_CLI_ERROR_INSTALLER_PROHIBITS_ELEVATION (WinGet return codes).
const WINGET_PROHIBITS_ELEVATION: u32 = 0x8A15_0056;

/// What the provider reports about the exact package, shown before confirmation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageDetails {
    pub manager: PackageManager,
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: Option<String>,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub license_url: Option<String>,
    pub privacy_url: Option<String>,
    /// Verbatim agreement text and URLs. Installing requires the explicit checkbox.
    pub agreements: Option<String>,
    pub installer_type: Option<String>,
    /// Extra provider facts such as Flatpak runtimes or Homebrew caveats.
    pub notes: Vec<String>,
    /// Installer scope the details describe. Machine only for WinGet packages with no
    /// acceptable user-scope installer; installing then needs administrator approval.
    pub scope: PackageScope,
}

impl PackageDetails {
    pub fn requires_acceptance(&self) -> bool {
        self.agreements.is_some()
    }

    /// Machine-wide install: Windows asks for administrator approval and it affects
    /// every user of this computer. Requires the separate explicit consent.
    pub fn requires_administrator(&self) -> bool {
        self.scope == PackageScope::Machine
    }

    /// Fingerprint of what the user reviewed. It is not a security hash; it detects
    /// provider-side changes between confirmation and execution.
    pub fn terms(&self) -> String {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        let fields = [
            Some(self.id.as_str()),
            Some(self.version.as_str()),
            self.publisher.as_deref(),
            self.license.as_deref(),
            self.license_url.as_deref(),
            self.agreements.as_deref(),
            self.installer_type.as_deref(),
        ];
        for field in fields {
            for byte in field.unwrap_or("\u{1}").bytes().chain([0x1f]) {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
        }
        format!("{hash:016x}")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallOutcome {
    /// A fresh inventory scan shows an app matched to the same canonical product.
    Installed {
        app_id: String,
        display_name: String,
        version: Option<String>,
    },
    /// The product was already present before launch; no installer ran.
    AlreadyInstalled {
        display_name: String,
    },
    NeedsUserAction {
        reason: Reason,
        detail: String,
    },
    /// The user declined Windows' administrator prompt for a machine-scope install,
    /// and a fresh scan shows nothing was installed. Never retried automatically.
    AdministratorDeclined {
        detail: String,
    },
    Unsupported,
}

fn attention(reason: Reason, detail: impl Into<String>) -> InstallOutcome {
    InstallOutcome::NeedsUserAction {
        reason,
        detail: detail.into(),
    }
}

impl From<ProgramUpdateOutcome> for InstallOutcome {
    fn from(outcome: ProgramUpdateOutcome) -> Self {
        match outcome {
            ProgramUpdateOutcome::NeedsUserAction { reason, detail } => {
                Self::NeedsUserAction { reason, detail }
            }
            ProgramUpdateOutcome::Unsupported => Self::Unsupported,
            _ => attention(Reason::ProviderFailed, "Unexpected provider result"),
        }
    }
}

// ---------------------------------------------------------------------------
// Pure argument builders. Every value is a discrete argument; no shell is used.

pub(crate) fn winget_source_args() -> Vec<String> {
    owned(&[
        "source",
        "export",
        "--name",
        "winget",
        "--disable-interactivity",
    ])
}

/// The `--scope` filter matches the install command, so the installer shown is the one run.
pub(crate) fn winget_show_args(id: &str, scope: PackageScope) -> Vec<String> {
    owned(&[
        "show",
        "--id",
        id,
        "--exact",
        "--source",
        "winget",
        "--scope",
        scope.arg(),
        "--disable-interactivity",
        "--authentication-mode",
        "silent",
    ])
}

/// Agreement acceptance is passed only for an explicit, recorded user consent. Machine
/// scope never elevates Kitlane: WinGet or the installer asks Windows for approval.
pub(crate) fn winget_install_args(
    id: &str,
    version: &str,
    scope: PackageScope,
    accept_agreements: bool,
) -> Vec<String> {
    let mut args = owned(&[
        "install",
        "--id",
        id,
        "--exact",
        "--source",
        "winget",
        "--version",
        version,
        "--scope",
        scope.arg(),
        "--silent",
        "--disable-interactivity",
        "--authentication-mode",
        "silent",
    ]);
    if accept_agreements {
        args.push("--accept-package-agreements".into());
    }
    args
}

pub(crate) fn brew_info_args(token: &str) -> Vec<String> {
    owned(&["info", "--cask", "--json=v2", token])
}

pub(crate) fn brew_install_args(token: &str) -> Vec<String> {
    owned(&["install", "--cask", token])
}

pub(crate) fn flatpak_arch(architecture: &str) -> Option<&'static str> {
    match architecture {
        "x86_64" => Some("x86_64"),
        "aarch64" => Some("aarch64"),
        _ => None,
    }
}

pub(crate) fn flatpak_ref(id: &str, arch: &str) -> String {
    format!("app/{id}/{arch}/stable")
}

pub(crate) fn flatpak_remotes_args() -> Vec<String> {
    owned(&["remotes", "--user", "--columns=name,url"])
}

pub(crate) fn flatpak_info_args(id: &str, arch: &str) -> Vec<String> {
    let reference = flatpak_ref(id, arch);
    owned(&["remote-info", "--user", "flathub", &reference])
}

pub(crate) fn flatpak_install_args(id: &str, arch: &str) -> Vec<String> {
    let reference = flatpak_ref(id, arch);
    owned(&[
        "install",
        "--user",
        "--noninteractive",
        "flathub",
        &reference,
    ])
}

fn owned(args: &[&str]) -> Vec<String> {
    args.iter().map(|arg| (*arg).to_owned()).collect()
}

fn install_args(job: &InstallJob, arch: Option<&str>) -> Result<Vec<String>, InstallOutcome> {
    // Contract: identifiers come only from the catalog and are re-validated here.
    if !InstallTarget::valid_id(&job.package_id) || !valid_package_version(&job.version) {
        return Err(attention(
            Reason::InvalidRequest,
            "Package identifier or version is not a safe argument",
        ));
    }
    // Defense in depth: machine scope only with validated administrator consent.
    if job.scope == PackageScope::Machine && !job.approves_administrator() {
        return Err(attention(
            Reason::Elevation,
            "Machine-wide install was not approved; review it again in Devices",
        ));
    }
    Ok(match job.manager {
        PackageManager::Winget => winget_install_args(
            &job.package_id,
            &job.version,
            job.scope,
            job.accepts_agreements(),
        ),
        PackageManager::Homebrew => brew_install_args(&job.package_id),
        PackageManager::Flathub => flatpak_install_args(
            &job.package_id,
            arch.ok_or_else(|| {
                attention(Reason::InvalidRequest, "Unsupported Flatpak architecture")
            })?,
        ),
    })
}

// ---------------------------------------------------------------------------
// Pure provider output parsers. Unrecognized or localized output needs attention.

fn bounded(text: &str, max: usize) -> Option<String> {
    let text = text.trim();
    (!text.is_empty() && text.len() <= max && !text.chars().any(|c| c.is_control() && c != '\n'))
        .then(|| text.to_owned())
}

/// Parses English `winget show` text for exactly `id`. Duplicate fields, missing
/// header, dependencies and installer types inventory cannot observe are refused.
pub(crate) fn parse_winget_show(
    output: &str,
    id: &str,
    scope: PackageScope,
) -> Result<PackageDetails, InstallOutcome> {
    const TOP_LEVEL: [&str; 22] = [
        "Version",
        "Publisher",
        "Publisher Url",
        "Publisher Support Url",
        "Author",
        "Moniker",
        "Description",
        "Homepage",
        "License",
        "License Url",
        "Privacy Url",
        "Copyright",
        "Copyright Url",
        "Release Notes",
        "Release Notes Url",
        "Purchase Url",
        "Documentation",
        "Documentation Url",
        "Tags",
        "Agreements",
        "Installer",
        "Dependencies",
    ];
    let unrecognized = || {
        attention(
            Reason::ProviderFailed,
            "WinGet package details were not in the expected English format; install manually or review the package",
        )
    };
    // Progress spinners may precede the header when output is redirected.
    let lines: Vec<&str> = output
        .lines()
        .map(|line| line.rsplit('\r').next().unwrap_or_default())
        .collect();
    let header = lines
        .iter()
        .position(|line| line.starts_with("Found "))
        .ok_or_else(unrecognized)?;
    if lines[..header]
        .iter()
        .any(|line| !line.chars().all(|c| " -\\|/\u{8}".contains(c)))
        || lines[header + 1..]
            .iter()
            .any(|line| line.starts_with("Found "))
    {
        return Err(unrecognized());
    }
    let name = lines[header]
        .strip_prefix("Found ")
        .and_then(|rest| rest.strip_suffix(&format!(" [{id}]")))
        .filter(|name| !name.trim().is_empty())
        .ok_or_else(|| {
            attention(
                Reason::UntrustedSource,
                "WinGet reported a different package than the catalog identifier",
            )
        })?;
    let mut fields = std::collections::BTreeMap::<&str, String>::new();
    let mut section = "";
    let mut agreements = String::new();
    let mut agreements_seen = false;
    let mut installer_type: Option<String> = None;
    for line in &lines[header + 1..] {
        let indented = line.starts_with([' ', '\t']);
        let trimmed = line.trim();
        if trimmed.starts_with("Dependencies") && (!indented || section == "Installer") {
            return Err(attention(
                Reason::Dependencies,
                "This package declares dependencies that would also be installed; install it manually after reviewing them",
            ));
        }
        let top = (!indented)
            .then(|| trimmed.split_once(':'))
            .flatten()
            .filter(|(key, _)| TOP_LEVEL.contains(key));
        if let Some((key, value)) = top {
            section = key;
            let value = value.trim();
            match key {
                "Agreements" => {
                    if agreements_seen {
                        return Err(unrecognized());
                    }
                    agreements_seen = true;
                    if !value.is_empty() {
                        agreements.push_str(value);
                        agreements.push('\n');
                    }
                }
                "Version" | "Publisher" | "Homepage" | "License" | "License Url"
                | "Privacy Url" => {
                    let duplicate = fields.insert(key, value.to_owned()).is_some();
                    if duplicate {
                        return Err(unrecognized());
                    }
                }
                _ => {}
            }
            continue;
        }
        match section {
            // Agreement text may itself be unindented; keep everything until the next field.
            "Agreements" if !trimmed.is_empty() => {
                agreements.push_str(trimmed);
                agreements.push('\n');
                if agreements.len() > MAX_TERMS {
                    return Err(attention(
                        Reason::Agreements,
                        "Package agreements are too long to display; review them on the package page",
                    ));
                }
            }
            "Installer" if indented => {
                let kind = trimmed.strip_prefix("Installer Type:").map(str::trim);
                if let Some(kind) = kind
                    && installer_type.replace(kind.to_owned()).is_some()
                {
                    return Err(unrecognized());
                }
            }
            _ => {}
        }
    }
    let version = fields
        .get("Version")
        .filter(|version| valid_package_version(version))
        .cloned()
        .ok_or_else(|| {
            attention(
                Reason::UnknownVersion,
                "WinGet did not report a usable package version",
            )
        })?;
    let installer_type = installer_type
        .filter(|kind| !kind.is_empty())
        .ok_or_else(|| {
            attention(
                Reason::UnsupportedInstaller,
                format!(
                    "WinGet did not report a {}-scope installer for this computer",
                    scope.arg()
                ),
            )
        })?;
    if !WINGET_INSTALLER_TYPES.contains(&installer_type.as_str()) {
        return Err(attention(
            Reason::UnsupportedInstaller,
            format!(
                "The {}-scope installer type '{}' cannot be verified by Kitlane's inventory",
                scope.arg(),
                bounded(&installer_type, 64).unwrap_or_default()
            ),
        ));
    }
    let field = |key: &str| fields.get(key).and_then(|value| bounded(value, 2048));
    Ok(PackageDetails {
        manager: PackageManager::Winget,
        id: id.to_owned(),
        name: bounded(name, 512).ok_or_else(unrecognized)?,
        version,
        publisher: field("Publisher"),
        homepage: field("Homepage"),
        license: field("License"),
        license_url: field("License Url"),
        privacy_url: field("Privacy Url"),
        agreements: if agreements_seen {
            Some(bounded(&agreements, MAX_TERMS).unwrap_or_else(|| {
                "This package declares agreements; review them on the package page.".into()
            }))
        } else {
            None
        },
        installer_type: Some(installer_type),
        notes: Vec::new(),
        scope,
    })
}

/// Parses `brew info --cask --json=v2 <token>`. Only the official cask tap is accepted.
pub(crate) fn parse_brew_info(json: &[u8], token: &str) -> Result<PackageDetails, InstallOutcome> {
    let unrecognized = || {
        attention(
            Reason::ProviderFailed,
            "Homebrew cask details were not recognized",
        )
    };
    let value: serde_json::Value = serde_json::from_slice(json).map_err(|_| unrecognized())?;
    let casks = value
        .get("casks")
        .and_then(|casks| casks.as_array())
        .filter(|casks| casks.len() == 1)
        .ok_or_else(unrecognized)?;
    let cask = &casks[0];
    let text = |key: &str| cask.get(key).and_then(|v| v.as_str());
    if text("token") != Some(token) {
        return Err(attention(
            Reason::UntrustedSource,
            "Homebrew reported a different cask than the catalog token",
        ));
    }
    if text("tap") != Some("homebrew/cask") {
        return Err(attention(
            Reason::UntrustedSource,
            "Cask does not come from the official homebrew/cask tap",
        ));
    }
    if [cask.get("deprecated"), cask.get("disabled")]
        .iter()
        .any(|flag| flag.and_then(|v| v.as_bool()) == Some(true))
    {
        return Err(attention(
            Reason::ProviderFailed,
            "Homebrew marks this cask deprecated or disabled",
        ));
    }
    if cask
        .get("depends_on")
        .and_then(|d| d.as_object())
        .is_some_and(|d| d.contains_key("cask") || d.contains_key("formula"))
    {
        return Err(attention(
            Reason::Dependencies,
            "This cask depends on other packages that would also be installed",
        ));
    }
    let artifacts: Vec<String> = cask
        .get("artifacts")
        .and_then(|a| a.as_array())
        .ok_or_else(unrecognized)?
        .iter()
        .filter_map(|artifact| artifact.as_object())
        .flat_map(|artifact| artifact.keys().cloned())
        .collect();
    if artifacts.iter().any(|kind| kind == "pkg") {
        return Err(attention(
            Reason::Elevation,
            "This cask runs a system package installer that needs administrator approval",
        ));
    }
    if artifacts.iter().any(|kind| kind == "installer") {
        return Err(attention(
            Reason::UnsupportedInstaller,
            "This cask uses a custom installer; install it manually",
        ));
    }
    let version = text("version")
        .filter(|version| valid_package_version(version))
        .ok_or_else(|| {
            attention(
                Reason::UnknownVersion,
                "Homebrew did not report a usable version",
            )
        })?;
    let name = cask
        .get("name")
        .and_then(|names| names.as_array())
        .and_then(|names| names.first())
        .and_then(|name| name.as_str())
        .unwrap_or(token);
    let mut notes = Vec::new();
    if let Some(caveats) = text("caveats").and_then(|c| bounded(c, MAX_NOTE)) {
        notes.push(format!("Homebrew caveats: {caveats}"));
    }
    let mut kinds: Vec<_> = artifacts
        .iter()
        .filter(|kind| !matches!(kind.as_str(), "zap" | "uninstall"))
        .cloned()
        .collect();
    kinds.dedup();
    Ok(PackageDetails {
        manager: PackageManager::Homebrew,
        id: token.to_owned(),
        name: bounded(name, 512).ok_or_else(unrecognized)?,
        version: version.to_owned(),
        publisher: None,
        homepage: text("homepage").and_then(|h| bounded(h, 2048)),
        license: None,
        license_url: None,
        privacy_url: None,
        agreements: None,
        installer_type: bounded(&format!("cask: {}", kinds.join(", ")), 256),
        notes,
        scope: PackageScope::User,
    })
}

/// Requires exactly one user-installation `flathub` remote with the official URL.
pub(crate) fn flathub_remote_ok(output: &str) -> bool {
    let rows: Vec<Vec<&str>> = output
        .lines()
        .map(|line| line.split_whitespace().collect::<Vec<_>>())
        .filter(|fields| fields.first() == Some(&"flathub"))
        .collect();
    rows.len() == 1 && rows[0] == ["flathub", FLATHUB_URL]
}

/// Parses `flatpak remote-info` (C locale) for exactly the stable app ref.
pub(crate) fn parse_flatpak_info(
    output: &str,
    id: &str,
    arch: &str,
) -> Result<PackageDetails, InstallOutcome> {
    let unrecognized = || {
        attention(
            Reason::ProviderFailed,
            "Flatpak remote details were not recognized",
        )
    };
    let mut fields = std::collections::BTreeMap::<&str, &str>::new();
    let mut title = None;
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match trimmed.split_once(':') {
            Some((key, value))
                if [
                    "ID", "Ref", "Arch", "Branch", "Version", "License", "Runtime", "Commit",
                ]
                .contains(&key.trim()) =>
            {
                if fields.insert(key.trim(), value.trim()).is_some() {
                    return Err(unrecognized());
                }
            }
            _ if title.is_none() && fields.is_empty() => title = Some(trimmed),
            _ => {}
        }
    }
    let expected = flatpak_ref(id, arch);
    if fields.get("ID") != Some(&id)
        || fields.get("Ref") != Some(&expected.as_str())
        || fields.get("Arch") != Some(&arch)
        || fields.get("Branch") != Some(&"stable")
    {
        return Err(attention(
            Reason::UntrustedSource,
            "Flathub reported a different application reference",
        ));
    }
    let version = fields
        .get("Version")
        .copied()
        .filter(|v| valid_package_version(v))
        .or_else(|| {
            fields
                .get("Commit")
                .copied()
                .filter(|v| valid_package_version(v))
        })
        .ok_or_else(|| attention(Reason::UnknownVersion, "Flathub did not report a version"))?;
    let name = title
        .map(|title| title.split(" - ").next().unwrap_or(title))
        .and_then(|name| bounded(name, 512))
        .unwrap_or_else(|| id.to_owned());
    let mut notes = Vec::new();
    if let Some(runtime) = fields.get("Runtime").and_then(|r| bounded(r, 256)) {
        notes.push(format!(
            "Flatpak also installs the required runtime if missing: {runtime}"
        ));
    }
    Ok(PackageDetails {
        manager: PackageManager::Flathub,
        id: id.to_owned(),
        name,
        version: version.to_owned(),
        publisher: None,
        homepage: None,
        license: fields.get("License").and_then(|l| bounded(l, 256)),
        license_url: None,
        privacy_url: None,
        agreements: None,
        installer_type: Some("flatpak app".into()),
        notes,
        scope: PackageScope::User,
    })
}

// ---------------------------------------------------------------------------
// Orchestration over an injected runner, so tests never start real installers.

pub(crate) struct ProbeOutput {
    pub code: u32,
    pub stdout: Vec<u8>,
}

/// A launched installer. Dropping it must never kill the installer.
pub(crate) trait Process: Send {
    fn id(&self) -> u32;
    /// `Ok(None)` while running; exit code (or `u32::MAX` for signals) afterwards.
    fn try_wait(&mut self) -> Result<Option<u32>, ()>;
}

pub(crate) trait Runner: Send {
    /// Bounded, read-only provider query.
    fn probe(&mut self, args: &[String]) -> Result<ProbeOutput, InstallOutcome>;
    /// Starts the installer with discrete arguments.
    fn launch(&mut self, args: &[String]) -> Result<Box<dyn Process>, InstallOutcome>;
    fn scan(&mut self) -> Result<InventorySnapshot, InstallOutcome>;
}

fn stdout(manager: PackageManager, output: ProbeOutput) -> Result<Vec<u8>, InstallOutcome> {
    if output.code == 0 {
        Ok(output.stdout)
    } else {
        Err(attention(
            install_reason(manager, PackageScope::User, output.code),
            format!(
                "{} package check returned 0x{:08X}",
                manager.label(),
                output.code
            ),
        ))
    }
}

/// Install-only mapping; the shared `exit_reason` used by updates is unchanged.
fn install_reason(manager: PackageManager, scope: PackageScope, code: u32) -> Reason {
    match manager {
        // NO_APPLICABLE_INSTALLER under `--scope user`: only an administrator install exists.
        PackageManager::Winget if code == WINGET_NO_APPLICABLE_INSTALLER => match scope {
            PackageScope::User => Reason::Elevation,
            PackageScope::Machine => Reason::UnsupportedInstaller,
        },
        PackageManager::Winget if code == WINGET_PROHIBITS_ELEVATION => Reason::Elevation,
        PackageManager::Winget => exit_reason(code),
        PackageManager::Homebrew | PackageManager::Flathub => Reason::ProviderFailed,
    }
}

fn check_target(
    device: &DeviceInfo,
    manager: PackageManager,
    id: &str,
) -> Result<(), InstallOutcome> {
    if device.validate().is_err()
        || PackageManager::for_platform(device.platform) != manager
        || !InstallTarget::valid_id(id)
    {
        return Err(attention(
            Reason::InvalidRequest,
            "Installs run only on this computer with an exact catalog package for its OS",
        ));
    }
    let lower = id.to_ascii_lowercase();
    if lower.contains("kitlane")
        || lower == "microsoft.appinstaller"
        || lower == "microsoft.desktopappinstaller"
    {
        return Err(attention(
            Reason::Excluded,
            "Kitlane and package-manager packages use their own update channels",
        ));
    }
    Ok(())
}

/// The ledger device must be this computer; installs never target another machine.
fn local_only(device: &DeviceInfo) -> Result<(), InstallOutcome> {
    if Platform::current() == Some(device.platform) {
        Ok(())
    } else {
        Err(attention(
            Reason::InvalidRequest,
            "Installs run only on this computer",
        ))
    }
}

fn product_apps<'a>(
    catalog: &Catalog,
    snapshot: &'a InventorySnapshot,
    product_id: &str,
) -> Vec<&'a InstalledApp> {
    snapshot
        .apps
        .iter()
        .filter(|app| matches!(catalog.match_app(app), MatchOutcome::Matched(product) if product.id == product_id))
        .collect()
}

fn catalog() -> Result<Catalog, InstallOutcome> {
    Catalog::bundled()
        .map_err(|_| attention(Reason::AmbiguousIdentity, "Product catalog unavailable"))
}

fn winget_details(
    runner: &mut dyn Runner,
    id: &str,
    scope: PackageScope,
) -> Result<PackageDetails, InstallOutcome> {
    let output = runner.probe(&winget_show_args(id, scope))?;
    if output.code == WINGET_NO_APPLICABLE_INSTALLER {
        return Err(attention(
            Reason::UnsupportedInstaller,
            format!(
                "WinGet reported no applicable {}-scope installer for this computer",
                scope.arg()
            ),
        ));
    }
    let show = stdout(PackageManager::Winget, output)?;
    parse_winget_show(&String::from_utf8_lossy(&show), id, scope)
}

fn detail(outcome: &InstallOutcome) -> &str {
    match outcome {
        InstallOutcome::NeedsUserAction { detail, .. }
        | InstallOutcome::AdministratorDeclined { detail } => detail,
        _ => "",
    }
}

/// None reported, or a type inventory cannot observe: the only refusals that permit
/// re-inspecting in machine scope.
fn no_acceptable_installer(outcome: &InstallOutcome) -> bool {
    matches!(
        outcome,
        InstallOutcome::NeedsUserAction {
            reason: Reason::UnsupportedInstaller,
            ..
        }
    )
}

pub(crate) fn inspect_with(
    runner: &mut dyn Runner,
    device: &DeviceInfo,
    target: &InstallTarget,
) -> Result<PackageDetails, InstallOutcome> {
    check_target(device, target.manager, &target.id)?;
    let id = target.id.as_str();
    match target.manager {
        PackageManager::Winget => {
            let source = stdout(target.manager, runner.probe(&winget_source_args())?)?;
            if !validate_source_export(&source) {
                return Err(attention(
                    Reason::UntrustedSource,
                    "WinGet source does not match the official Microsoft source configuration",
                ));
            }
            // User scope first. Machine scope only when user scope offers no acceptable
            // installer; every other refusal (dependencies, agreements format, identity,
            // provider errors) stops here without a machine-scope query.
            match winget_details(runner, id, PackageScope::User) {
                Err(user) if no_acceptable_installer(&user) => {
                    match winget_details(runner, id, PackageScope::Machine) {
                        Err(machine) if no_acceptable_installer(&machine) => Err(attention(
                            Reason::UnsupportedInstaller,
                            format!(
                                "{}. {}; install it manually",
                                detail(&user),
                                detail(&machine)
                            ),
                        )),
                        result => result,
                    }
                }
                result => result,
            }
        }
        PackageManager::Homebrew => {
            let info = stdout(target.manager, runner.probe(&brew_info_args(id))?)?;
            parse_brew_info(&info, id)
        }
        PackageManager::Flathub => {
            let arch = flatpak_arch(&device.architecture).ok_or_else(|| {
                attention(Reason::InvalidRequest, "Unsupported Flatpak architecture")
            })?;
            let remotes = stdout(target.manager, runner.probe(&flatpak_remotes_args())?)?;
            if !flathub_remote_ok(&String::from_utf8_lossy(&remotes)) {
                return Err(attention(
                    Reason::UntrustedSource,
                    "The user Flatpak installation has no flathub remote with the official URL",
                ));
            }
            let info = stdout(target.manager, runner.probe(&flatpak_info_args(id, arch))?)?;
            parse_flatpak_info(&String::from_utf8_lossy(&info), id, arch)
        }
    }
}

pub(crate) fn start_with(
    mut runner: Box<dyn Runner>,
    device: &DeviceInfo,
    job: &InstallJob,
) -> Result<RunningInstall, InstallOutcome> {
    job.validate()
        .map_err(|error| attention(Reason::InvalidRequest, error))?;
    check_target(device, job.manager, &job.package_id)?;
    let catalog = catalog()?;
    let before = runner.scan()?;
    if before.validate().is_err()
        || (device.platform == Platform::Windows
            && !inventory_warnings_allow_update(&before.warnings))
    {
        return Err(attention(
            Reason::InventoryUnavailable,
            "Inventory is invalid or partial; review scanner warnings before installing",
        ));
    }
    if let Some(app) = product_apps(&catalog, &before, &job.product_id).first() {
        return Err(InstallOutcome::AlreadyInstalled {
            display_name: app.name.clone(),
        });
    }
    let target = InstallTarget {
        manager: job.manager,
        id: job.package_id.clone(),
        url: job.source_url.clone(),
    };
    let details = inspect_with(runner.as_mut(), device, &target)?;
    if details.scope != job.scope {
        // A reviewed user install never silently becomes machine-wide, nor the reverse.
        return Err(attention(
            Reason::DetailsChanged,
            format!(
                "WinGet now offers a {}-scope installer instead of the {}-scope installer you reviewed; review the proposal again",
                details.scope.arg(),
                job.scope.arg()
            ),
        ));
    }
    if details.version != job.version || details.terms() != job.terms {
        return Err(attention(
            Reason::DetailsChanged,
            format!(
                "Package details changed since you reviewed them (now version {}); review the proposal again",
                details.version
            ),
        ));
    }
    if details.requires_acceptance() && !job.accepts_agreements() {
        return Err(attention(
            Reason::Agreements,
            "This package lists agreements that were not accepted; review and accept them in Devices to install",
        ));
    }
    let args = install_args(job, flatpak_arch(&device.architecture))?;
    let process = runner.launch(&args)?;
    Ok(RunningInstall {
        process,
        runner,
        catalog,
        product_id: job.product_id.clone(),
        manager: job.manager,
        scope: job.scope,
        result: None,
    })
}

/// WinGet results must land in the requested scope: HKCU (user) or HKLM (machine).
/// Homebrew and Flatpak keep their own inventory scope labels and are not filtered.
fn in_scope(app: &InstalledApp, manager: PackageManager, scope: PackageScope) -> bool {
    match (manager, scope) {
        (PackageManager::Winget, PackageScope::User) => app.scope == InstallScope::User,
        (PackageManager::Winget, PackageScope::Machine) => app.scope == InstallScope::Machine,
        _ => true,
    }
}

/// Success requires a newly observed app matched to the same canonical product, in
/// the requested scope.
fn verify(
    catalog: &Catalog,
    product_id: &str,
    manager: PackageManager,
    scope: PackageScope,
    after: Result<InventorySnapshot, InstallOutcome>,
    code: u32,
) -> InstallOutcome {
    // (product seen in any scope, product seen in the requested scope)
    let observed = after
        .ok()
        .filter(|snapshot| snapshot.validate().is_ok())
        .map(|snapshot| {
            let apps = product_apps(catalog, &snapshot, product_id);
            let any = !apps.is_empty();
            let matched = apps
                .into_iter()
                .find(|app| in_scope(app, manager, scope))
                .cloned();
            (any, matched)
        });
    if code != 0 {
        // A declined UAC prompt for a machine install, confirmed by a readable scan
        // showing nothing installed, is a distinct terminal outcome without retries.
        if manager == PackageManager::Winget
            && scope == PackageScope::Machine
            && WINGET_DECLINED.contains(&code)
            && matches!(observed, Some((false, _)))
        {
            return InstallOutcome::AdministratorDeclined {
                detail: format!(
                    "Administrator approval declined (WinGet returned 0x{code:08X}); a fresh scan shows nothing was installed"
                ),
            };
        }
        let seen = if matches!(observed, Some((true, _))) {
            "the product now appears in inventory"
        } else {
            "the product was not observed in inventory"
        };
        return attention(
            install_reason(manager, scope, code),
            format!("{} returned 0x{code:08X}; {seen}", manager.label()),
        );
    }
    match observed {
        Some((_, Some(app))) => InstallOutcome::Installed {
            app_id: app.id,
            display_name: app.name,
            version: app.version,
        },
        Some((true, None)) => attention(
            Reason::VerificationFailed,
            format!(
                "Installer exited successfully, but the product appears outside the requested {} scope",
                scope.arg()
            ),
        ),
        Some((false, None)) => attention(
            Reason::VerificationFailed,
            "Installer exited successfully, but a fresh inventory scan shows no installation of this product",
        ),
        None => attention(
            Reason::VerificationFailed,
            "Fresh inventory could not be read after the installer exited",
        ),
    }
}

/// Owns the live installer. Dropping this handle NEVER kills the installer.
pub struct RunningInstall {
    process: Box<dyn Process>,
    runner: Box<dyn Runner>,
    catalog: Catalog,
    product_id: String,
    manager: PackageManager,
    scope: PackageScope,
    result: Option<InstallOutcome>,
}

impl RunningInstall {
    pub fn pid(&self) -> u32 {
        self.process.id()
    }

    /// None while the installer runs. After exit, performs a fresh inventory scan;
    /// call on a worker thread. Terminal results are cached.
    pub fn poll(&mut self) -> Option<InstallOutcome> {
        if let Some(result) = &self.result {
            return Some(result.clone());
        }
        let result = match self.process.try_wait() {
            Ok(None) => return None,
            Ok(Some(code)) => {
                let after = self.runner.scan();
                verify(
                    &self.catalog,
                    &self.product_id,
                    self.manager,
                    self.scope,
                    after,
                    code,
                )
            }
            Err(()) => attention(
                Reason::VerificationFailed,
                "Lost installer process state; review inventory and do not retry automatically",
            ),
        };
        self.result = Some(result.clone());
        Some(result)
    }
}

/// Read-only: resolves the trusted provider, validates its source and returns the
/// exact package details for the confirmation dialog. Run off the UI thread.
pub fn inspect(
    device: &DeviceInfo,
    target: &InstallTarget,
) -> Result<PackageDetails, InstallOutcome> {
    local_only(device)?;
    check_target(device, target.manager, &target.id)?;
    let mut runner = native::runner(device)?;
    inspect_with(runner.as_mut(), device, target)
}

/// Persist the Running job BEFORE calling this, and never call it on the UI thread.
/// Re-inspects the package and refuses any change from what the user reviewed.
pub fn start_install(
    device: DeviceInfo,
    job: &InstallJob,
) -> Result<RunningInstall, InstallOutcome> {
    local_only(&device)?;
    check_target(&device, job.manager, &job.package_id)?;
    let runner = native::runner(&device)?;
    start_with(runner, &device, job)
}

struct ChildProcess {
    child: std::process::Child,
    _output: [std::sync::mpsc::Receiver<Result<Vec<u8>, ()>>; 2],
}

impl ChildProcess {
    fn spawn(mut command: std::process::Command) -> Result<Box<dyn Process>, InstallOutcome> {
        let mut child = command.spawn().map_err(|_| {
            attention(
                Reason::ProviderUnavailable,
                "Could not launch the trusted package manager",
            )
        })?;
        // Output is bounded and discarded: inventory, not text, determines success.
        let output = [
            crate::program_updates::drain(child.stdout.take().ok_or_else(|| {
                attention(Reason::ProviderFailed, "Installer output unavailable")
            })?),
            crate::program_updates::drain(child.stderr.take().ok_or_else(|| {
                attention(Reason::ProviderFailed, "Installer output unavailable")
            })?),
        ];
        Ok(Box::new(Self {
            child,
            _output: output,
        }))
    }
}

impl Process for ChildProcess {
    fn id(&self) -> u32 {
        self.child.id()
    }
    fn try_wait(&mut self) -> Result<Option<u32>, ()> {
        self.child
            .try_wait()
            .map(|status| status.map(|status| status.code().map_or(u32::MAX, |code| code as u32)))
            .map_err(|_| ())
    }
}

/// Fixed Homebrew locations; the canonical target must stay inside that prefix.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn brew_canonical_allowed(link: &str, canonical: &str) -> bool {
    match link {
        "/opt/homebrew/bin/brew" => canonical == "/opt/homebrew/bin/brew",
        "/usr/local/bin/brew" => {
            canonical == "/usr/local/bin/brew" || canonical == "/usr/local/Homebrew/bin/brew"
        }
        _ => false,
    }
}

#[cfg(unix)]
fn bounded_probe(
    mut command: std::process::Command,
    timeout: std::time::Duration,
) -> Result<ProbeOutput, InstallOutcome> {
    use std::time::{Duration, Instant};
    let mut child = command.spawn().map_err(|_| {
        attention(
            Reason::ProviderUnavailable,
            "Could not launch the trusted package manager",
        )
    })?;
    let out =
        crate::program_updates::drain(child.stdout.take().ok_or_else(|| {
            attention(Reason::ProviderFailed, "Package manager output unavailable")
        })?);
    let err =
        crate::program_updates::drain(child.stderr.take().ok_or_else(|| {
            attention(Reason::ProviderFailed, "Package manager output unavailable")
        })?);
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < timeout => {
                std::thread::sleep(Duration::from_millis(25))
            }
            Ok(None) => {
                // Read-only queries only; installers are never killed.
                let _ = child.kill();
                let _ = child.wait();
                return Err(attention(
                    Reason::TimedOut,
                    "Read-only package check timed out",
                ));
            }
            Err(_) => {
                return Err(attention(
                    Reason::ProviderFailed,
                    "Could not observe package check",
                ));
            }
        }
    };
    match (
        out.recv_timeout(Duration::from_secs(1))
            .ok()
            .and_then(Result::ok),
        err.recv_timeout(Duration::from_secs(1))
            .ok()
            .and_then(Result::ok),
    ) {
        (Some(stdout), Some(_)) => Ok(ProbeOutput {
            code: status.code().map_or(u32::MAX, |code| code as u32),
            stdout,
        }),
        _ => Err(attention(
            Reason::ProviderFailed,
            "Package manager output exceeded limits or could not be read completely",
        )),
    }
}

#[cfg(windows)]
mod native {
    use super::*;
    use crate::program_updates::windows::{
        command, executable, probe, protected_components, regular_path,
    };
    use std::path::PathBuf;

    struct Winget {
        executable: PathBuf,
        device: DeviceInfo,
    }

    pub(super) fn runner(device: &DeviceInfo) -> Result<Box<dyn Runner>, InstallOutcome> {
        Ok(Box::new(Winget {
            executable: executable()?,
            device: device.clone(),
        }))
    }

    impl Runner for Winget {
        fn probe(&mut self, args: &[String]) -> Result<ProbeOutput, InstallOutcome> {
            let args: Vec<&str> = args.iter().map(String::as_str).collect();
            let output = probe(&self.executable, &args)?;
            Ok(ProbeOutput {
                code: output.code,
                stdout: output.stdout,
            })
        }
        fn launch(&mut self, args: &[String]) -> Result<Box<dyn Process>, InstallOutcome> {
            if !self.executable.parent().is_some_and(protected_components)
                || !regular_path(&self.executable, false)
            {
                return Err(attention(
                    Reason::UntrustedProvider,
                    "WinGet executable changed during checks",
                ));
            }
            ChildProcess::spawn(command(&self.executable, args))
        }
        fn scan(&mut self) -> Result<InventorySnapshot, InstallOutcome> {
            crate::inventory::scan(self.device.clone()).map_err(|_| {
                attention(
                    Reason::InventoryUnavailable,
                    "Installed application inventory could not be read",
                )
            })
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::{
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
        process::{Command, Stdio},
        time::Duration,
    };

    struct Brew {
        executable: PathBuf,
        device: DeviceInfo,
    }

    // UNVERIFIED on real macOS machines; fixture-tested argument and path rules only.
    fn resolve() -> Result<PathBuf, InstallOutcome> {
        for link in ["/opt/homebrew/bin/brew", "/usr/local/bin/brew"] {
            let Ok(canonical) = std::fs::canonicalize(link) else {
                continue;
            };
            let Some(text) = canonical.to_str() else {
                continue;
            };
            if !brew_canonical_allowed(link, text) {
                return Err(attention(
                    Reason::UntrustedProvider,
                    "Homebrew executable resolves outside its fixed installation prefix",
                ));
            }
            // Homebrew prefixes are user- or admin-group-owned (Intel prefixes are often
            // group-writable), so only world-writable components are refused.
            let trusted = canonical.ancestors().all(|path| {
                std::fs::metadata(path).is_ok_and(|m| m.permissions().mode() & 0o002 == 0)
            }) && std::fs::metadata(&canonical)
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0);
            if !trusted {
                return Err(attention(
                    Reason::UntrustedProvider,
                    "Homebrew executable or its directories are world-writable",
                ));
            }
            return Ok(canonical);
        }
        Err(attention(
            Reason::ProviderUnavailable,
            "Homebrew was not found at /opt/homebrew/bin/brew or /usr/local/bin/brew",
        ))
    }

    fn command(executable: &Path, args: &[String]) -> Command {
        let mut command = Command::new(executable);
        command
            .args(args)
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .env("HOMEBREW_NO_AUTO_UPDATE", "1")
            .env("HOMEBREW_NO_ANALYTICS", "1")
            .env("HOMEBREW_NO_ENV_HINTS", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in ["HOME", "USER", "LOGNAME", "TMPDIR"] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
    }

    pub(super) fn runner(device: &DeviceInfo) -> Result<Box<dyn Runner>, InstallOutcome> {
        Ok(Box::new(Brew {
            executable: resolve()?,
            device: device.clone(),
        }))
    }

    impl Runner for Brew {
        fn probe(&mut self, args: &[String]) -> Result<ProbeOutput, InstallOutcome> {
            bounded_probe(command(&self.executable, args), Duration::from_secs(60))
        }
        fn launch(&mut self, args: &[String]) -> Result<Box<dyn Process>, InstallOutcome> {
            if resolve()? != self.executable {
                return Err(attention(
                    Reason::UntrustedProvider,
                    "Homebrew executable changed during checks",
                ));
            }
            ChildProcess::spawn(command(&self.executable, args))
        }
        fn scan(&mut self) -> Result<InventorySnapshot, InstallOutcome> {
            crate::inventory::scan(self.device.clone()).map_err(|_| {
                attention(
                    Reason::InventoryUnavailable,
                    "Installed application inventory could not be read",
                )
            })
        }
    }
}

#[cfg(target_os = "linux")]
mod native {
    use super::*;
    use std::{
        process::{Command, Stdio},
        time::Duration,
    };

    const EXECUTABLE: &str = "/usr/bin/flatpak";

    struct Flatpak {
        device: DeviceInfo,
    }

    // UNVERIFIED on real Linux machines; fixture-tested argument and output rules only.
    fn trusted() -> Result<(), InstallOutcome> {
        crate::inventory_linux::native::trusted_executable().map_err(|_| {
            attention(
                Reason::UntrustedProvider,
                "Trusted /usr/bin/flatpak is unavailable",
            )
        })
    }

    fn command(args: &[String]) -> Command {
        let mut command = Command::new(EXECUTABLE);
        command
            .args(args)
            .current_dir("/")
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .env("GIO_USE_VFS", "local")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        for name in [
            "HOME",
            "XDG_DATA_HOME",
            "XDG_CONFIG_HOME",
            "XDG_CONFIG_DIRS",
            "XDG_RUNTIME_DIR",
        ] {
            if let Some(value) = std::env::var_os(name) {
                command.env(name, value);
            }
        }
        command
    }

    pub(super) fn runner(device: &DeviceInfo) -> Result<Box<dyn Runner>, InstallOutcome> {
        trusted()?;
        Ok(Box::new(Flatpak {
            device: device.clone(),
        }))
    }

    impl Runner for Flatpak {
        fn probe(&mut self, args: &[String]) -> Result<ProbeOutput, InstallOutcome> {
            bounded_probe(command(args), Duration::from_secs(60))
        }
        fn launch(&mut self, args: &[String]) -> Result<Box<dyn Process>, InstallOutcome> {
            trusted()?;
            ChildProcess::spawn(command(args))
        }
        fn scan(&mut self) -> Result<InventorySnapshot, InstallOutcome> {
            crate::inventory::scan(self.device.clone()).map_err(|_| {
                attention(
                    Reason::InventoryUnavailable,
                    "Installed application inventory could not be read",
                )
            })
        }
    }
}

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod native {
    use super::*;
    pub(super) fn runner(_: &DeviceInfo) -> Result<Box<dyn Runner>, InstallOutcome> {
        Err(InstallOutcome::Unsupported)
    }
}

#[cfg(test)]
mod tests;
