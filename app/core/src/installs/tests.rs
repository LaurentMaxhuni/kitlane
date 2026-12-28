//! Fixture-only tests. The injected runner never starts a process.
use super::*;
use crate::maintenance::{AgreementAcceptance, InstallJob, PackageScope};
use crate::model::{InstallScope, InventorySource};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const SOURCE: &str = r#"{"Name":"winget","Arg":"https://cdn.winget.microsoft.com/cache","Type":"Microsoft.PreIndexed.Package","Identifier":"Microsoft.Winget.Source_8wekyb3d8bbwe","Data":"Microsoft.Winget.Source_8wekyb3d8bbwe","TrustLevel":["Trusted","StoreOrigin"]}"#;
const ID: &str = "VideoLAN.VLC";

fn show(version: &str, agreements: Option<&str>) -> String {
    let mut text = format!(
        "Found VLC media player [VideoLAN.VLC]\nVersion: {version}\nPublisher: VideoLAN\nPublisher Url: https://www.videolan.org/\nDescription:\n  VLC is a free media player.\n  Plays everything.\nHomepage: https://www.videolan.org/vlc/\nLicense: GPL-2.0\nLicense Url: https://code.videolan.org/videolan/vlc/-/blob/HEAD/COPYING\nTags:\n  audio-player\n"
    );
    if let Some(agreements) = agreements {
        text.push_str("Agreements:\n");
        text.push_str(agreements);
    }
    text.push_str("Installer:\n  Installer Type: wix\n  Installer Url: https://download.videolan.org/vlc.msi\n  Release Date: 2026-09-21\n");
    text
}

fn device() -> DeviceInfo {
    DeviceInfo {
        id: "50a4c2ed-0f60-4691-ae3a-8195bc3fa85a".into(),
        name: "Fixture".into(),
        platform: Platform::Windows,
        architecture: "x86_64".into(),
    }
}

/// A user-scope (HKCU) registration, as a `--scope user` install produces.
fn vlc_app(id: &str) -> InstalledApp {
    vlc_in(id, InstallScope::User)
}

fn vlc_in(id: &str, scope: InstallScope) -> InstalledApp {
    InstalledApp {
        id: id.into(),
        name: "VLC media player".into(),
        publisher: Some("VideoLAN".into()),
        version: Some("3.0.24".into()),
        scope,
        source: InventorySource::WindowsRegistry,
        native_id: None,
        origin: None,
    }
}

fn snapshot(apps: Vec<InstalledApp>) -> InventorySnapshot {
    InventorySnapshot {
        device: device(),
        scanned_at_unix_secs: 1,
        apps,
        warnings: vec![],
    }
}

fn product_id() -> String {
    match Catalog::bundled().unwrap().match_app(&vlc_app("vlc")) {
        MatchOutcome::Matched(product) => product.id,
        MatchOutcome::Unknown(_) => panic!("VLC fixture should match the bundled catalog"),
    }
}

#[derive(Default)]
struct Log {
    probes: Vec<Vec<String>>,
    launches: Vec<Vec<String>>,
    scans: usize,
}

struct Fake {
    log: Arc<Mutex<Log>>,
    source: String,
    /// `winget show` exit code and text for `--scope user`.
    show: (u32, String),
    /// `winget show` for `--scope machine`; by default no machine installer applies.
    machine: (u32, String),
    scans: VecDeque<InventorySnapshot>,
    exit: Option<u32>,
}

impl Fake {
    fn new(
        show: String,
        scans: Vec<InventorySnapshot>,
        exit: Option<u32>,
    ) -> (Box<Self>, Arc<Mutex<Log>>) {
        let log = Arc::new(Mutex::new(Log::default()));
        (
            Box::new(Self {
                log: log.clone(),
                source: SOURCE.into(),
                show: (0, show),
                machine: (WINGET_NO_APPLICABLE_INSTALLER, String::new()),
                scans: scans.into(),
                exit,
            }),
            log,
        )
    }
}

struct FakeProcess(Option<u32>);
impl Process for FakeProcess {
    fn id(&self) -> u32 {
        42
    }
    fn try_wait(&mut self) -> Result<Option<u32>, ()> {
        Ok(self.0)
    }
}

impl Runner for Fake {
    fn probe(&mut self, args: &[String]) -> Result<ProbeOutput, InstallOutcome> {
        self.log.lock().unwrap().probes.push(args.to_vec());
        let (code, stdout) = match args[0].as_str() {
            "source" => (0, self.source.clone()),
            "show" => {
                let scope = args
                    .iter()
                    .position(|arg| arg == "--scope")
                    .map(|i| &args[i + 1]);
                match scope.map(String::as_str) {
                    Some("user") => self.show.clone(),
                    Some("machine") => self.machine.clone(),
                    other => panic!("show without a fixed scope: {other:?}"),
                }
            }
            other => panic!("unexpected probe {other}"),
        };
        Ok(ProbeOutput {
            code,
            stdout: stdout.into_bytes(),
        })
    }
    fn launch(&mut self, args: &[String]) -> Result<Box<dyn Process>, InstallOutcome> {
        self.log.lock().unwrap().launches.push(args.to_vec());
        Ok(Box::new(FakeProcess(self.exit)))
    }
    fn scan(&mut self) -> Result<InventorySnapshot, InstallOutcome> {
        self.log.lock().unwrap().scans += 1;
        self.scans
            .pop_front()
            .ok_or_else(|| attention(Reason::InventoryUnavailable, "fixture exhausted"))
    }
}

/// Job as the dialog writes it. Machine-scope details also record the separate
/// administrator consent, as the dialog requires before confirming.
fn job(details: &PackageDetails, accept: bool) -> InstallJob {
    let consent = || AgreementAcceptance {
        package_id: details.id.clone(),
        version: details.version.clone(),
        accepted_at: 1_700_000_000,
    };
    InstallJob {
        product_id: product_id(),
        manager: details.manager,
        package_id: details.id.clone(),
        version: details.version.clone(),
        terms: details.terms(),
        source_url: "https://winget.run/pkg/VideoLAN/VLC".into(),
        agreements_accepted: accept.then(consent),
        scope: details.scope,
        administrator_approved: details.requires_administrator().then(consent),
    }
}

fn parse(text: &str) -> Result<PackageDetails, InstallOutcome> {
    parse_winget_show(text, ID, PackageScope::User)
}

fn with_type(kind: &str) -> String {
    show("3.0.24", None).replace("Installer Type: wix", &format!("Installer Type: {kind}"))
}

fn machine_details() -> PackageDetails {
    parse_winget_show(&show("3.0.24", None), ID, PackageScope::Machine).unwrap()
}

/// Fake whose user scope offers only a portable zip and whose machine scope offers `machine`.
fn machine_fake(
    machine: String,
    scans: Vec<InventorySnapshot>,
    exit: Option<u32>,
) -> (Box<Fake>, Arc<Mutex<Log>>) {
    let (mut fake, log) = Fake::new(with_type("portable"), scans, exit);
    fake.machine = (0, machine);
    (fake, log)
}

fn shows(log: &Arc<Mutex<Log>>) -> Vec<Vec<String>> {
    let log = log.lock().unwrap();
    log.probes
        .iter()
        .filter(|args| args[0] == "show")
        .cloned()
        .collect()
}

fn reason(outcome: &InstallOutcome) -> Option<Reason> {
    match outcome {
        InstallOutcome::NeedsUserAction { reason, .. } => Some(*reason),
        _ => None,
    }
}

#[test]
fn install_arguments_are_exact_and_never_add_bypass_flags() {
    let args = winget_install_args(ID, "3.0.24", PackageScope::User, false);
    assert_eq!(
        args,
        [
            "install",
            "--id",
            ID,
            "--exact",
            "--source",
            "winget",
            "--version",
            "3.0.24",
            "--scope",
            "user",
            "--silent",
            "--disable-interactivity",
            "--authentication-mode",
            "silent"
        ]
    );
    let accepted = winget_install_args(ID, "3.0.24", PackageScope::User, true);
    assert_eq!(accepted.last().unwrap(), "--accept-package-agreements");
    assert_eq!(accepted.len(), args.len() + 1);
    for forbidden in [
        "--force",
        "--accept-source-agreements",
        "--skip-dependencies",
        "--dependency-source",
        "--override",
        "--custom",
        "--location",
        "--ignore-security-hash",
        "--ignore-local-archive-malware-scan",
        "--allow-reboot",
        "--include-unknown",
        "--no-upgrade",
        "upgrade",
    ] {
        assert!(!accepted.iter().any(|arg| arg == forbidden), "{forbidden}");
    }
    assert_eq!(brew_install_args("vlc"), ["install", "--cask", "vlc"]);
    assert_eq!(
        brew_info_args("vlc"),
        ["info", "--cask", "--json=v2", "vlc"]
    );
    assert_eq!(
        flatpak_install_args("org.videolan.VLC", "x86_64"),
        [
            "install",
            "--user",
            "--noninteractive",
            "flathub",
            "app/org.videolan.VLC/x86_64/stable"
        ]
    );
    assert_eq!(
        flatpak_info_args("org.videolan.VLC", "aarch64"),
        [
            "remote-info",
            "--user",
            "flathub",
            "app/org.videolan.VLC/aarch64/stable"
        ]
    );
    assert_eq!(
        flatpak_remotes_args(),
        ["remotes", "--user", "--columns=name,url"]
    );
    assert_eq!(flatpak_arch("x86_64"), Some("x86_64"));
    for arch in ["x86", "arm", "i686", "x86_64 --system"] {
        assert_eq!(flatpak_arch(arch), None);
    }
    assert!(
        winget_show_args(ID, PackageScope::User)
            .iter()
            .chain(&winget_show_args(ID, PackageScope::Machine))
            .all(|arg| !arg.contains("accept"))
    );
}

#[test]
fn invalid_ids_and_versions_are_refused_before_any_argument_is_built() {
    let details = parse(&show("3.0.24", None)).unwrap();
    for bad in ["--force", "-x", "../x", "a b", "a;b", ""] {
        let mut request = job(&details, false);
        request.package_id = bad.into();
        assert_eq!(
            reason(&install_args(&request, None).unwrap_err()),
            Some(Reason::InvalidRequest),
            "{bad}"
        );
        let (fake, log) = Fake::new(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
        let outcome = start_with(fake, &device(), &request).err().unwrap();
        assert_eq!(reason(&outcome), Some(Reason::InvalidRequest));
        let log = log.lock().unwrap();
        assert!(log.probes.is_empty() && log.launches.is_empty() && log.scans == 0);
    }
    let mut request = job(&details, false);
    request.version = "--force".into();
    assert!(install_args(&request, None).is_err());
}

#[test]
fn winget_show_parser_requires_exact_english_details() {
    let details = parse(&format!("   - \r\\ \r{}", show("3.0.24", None))).unwrap();
    assert_eq!(details.name, "VLC media player");
    assert_eq!(details.version, "3.0.24");
    assert_eq!(details.publisher.as_deref(), Some("VideoLAN"));
    assert_eq!(details.license.as_deref(), Some("GPL-2.0"));
    assert_eq!(details.installer_type.as_deref(), Some("wix"));
    assert!(!details.requires_acceptance());

    let with_terms = parse(&show(
        "3.0.24",
        Some("  Category: EULA\n  Terms apply to this player.\nhttps://example.test/eula\n"),
    ))
    .unwrap();
    assert!(with_terms.requires_acceptance());
    assert!(
        with_terms
            .agreements
            .as_deref()
            .unwrap()
            .contains("https://example.test/eula")
    );
    assert_ne!(with_terms.terms(), details.terms());

    let other = show("3.0.24", None).replace("[VideoLAN.VLC]", "[Evil.VLC]");
    assert_eq!(
        reason(&parse(&other).unwrap_err()),
        Some(Reason::UntrustedSource)
    );
    let localized = show("3.0.24", None).replace("Found ", "Gefunden ");
    assert_eq!(
        reason(&parse(&localized).unwrap_err()),
        Some(Reason::ProviderFailed)
    );
    let duplicate = show("3.0.24", None).replace("Publisher: VideoLAN\n", "Version: 9.9\n");
    assert!(parse(&duplicate).is_err());
    let twice = format!("{}{}", show("3.0.24", None), show("3.0.24", None));
    assert!(parse(&twice).is_err());
    let dependencies = show("3.0.24", None).replace(
        "  Release Date",
        "  Dependencies:\n    - Package Dependencies:\n        Microsoft.VCRedist.2015+.x64\n  Release Date",
    );
    assert_eq!(
        reason(&parse(&dependencies).unwrap_err()),
        Some(Reason::Dependencies)
    );
    for kind in ["portable (zip)", "msix", "msstore", "zip", ""] {
        let fixture =
            show("3.0.24", None).replace("Installer Type: wix", &format!("Installer Type: {kind}"));
        assert_eq!(
            reason(&parse(&fixture).unwrap_err()),
            Some(Reason::UnsupportedInstaller),
            "{kind}"
        );
    }
    let no_version = show("--bad", None);
    assert_eq!(
        reason(&parse(&no_version).unwrap_err()),
        Some(Reason::UnknownVersion)
    );
    // A description line cannot pose as the installer section.
    let spoof = show("3.0.24", None).replace("  Plays everything.", "  Installer Type: exe");
    assert_eq!(
        parse(&spoof).unwrap().installer_type.as_deref(),
        Some("wix")
    );
}

#[test]
fn homebrew_and_flathub_parsers_check_source_identity() {
    let cask = r#"{"formulae":[],"casks":[{"token":"vlc","tap":"homebrew/cask","name":["VLC media player"],"desc":"Multimedia player","homepage":"https://www.videolan.org/vlc/","version":"3.0.21","depends_on":{"macos":{">=":["10.13"]}},"artifacts":[{"app":["VLC.app"]},{"zap":[{"trash":["~/Library/Preferences/org.videolan.vlc"]}]}],"caveats":null,"deprecated":false,"disabled":false}]}"#;
    let details = parse_brew_info(cask.as_bytes(), "vlc").unwrap();
    assert_eq!(
        (details.name.as_str(), details.version.as_str()),
        ("VLC media player", "3.0.21")
    );
    assert_eq!(details.installer_type.as_deref(), Some("cask: app"));
    assert_eq!(
        reason(
            &parse_brew_info(cask.replace("homebrew/cask", "evil/tap").as_bytes(), "vlc")
                .unwrap_err()
        ),
        Some(Reason::UntrustedSource)
    );
    assert_eq!(
        reason(&parse_brew_info(cask.as_bytes(), "vlc-nightly").unwrap_err()),
        Some(Reason::UntrustedSource)
    );
    assert_eq!(
        reason(
            &parse_brew_info(
                cask.replace(r#"{"app":["VLC.app"]}"#, r#"{"pkg":["VLC.pkg"]}"#)
                    .as_bytes(),
                "vlc"
            )
            .unwrap_err()
        ),
        Some(Reason::Elevation)
    );
    assert_eq!(
        reason(
            &parse_brew_info(
                cask.replace(r#""macos":{">=":["10.13"]}"#, r#""cask":["other"]"#)
                    .as_bytes(),
                "vlc"
            )
            .unwrap_err()
        ),
        Some(Reason::Dependencies)
    );
    assert!(
        parse_brew_info(
            cask.replace(r#""deprecated":false"#, r#""deprecated":true"#)
                .as_bytes(),
            "vlc"
        )
        .is_err()
    );

    assert!(flathub_remote_ok("flathub\thttps://dl.flathub.org/repo/\n"));
    for remotes in [
        "",
        "flathub\thttps://evil.test/repo/\n",
        "flathub\thttps://dl.flathub.org/repo/\nflathub\thttps://dl.flathub.org/repo/\n",
        "flathub-beta\thttps://dl.flathub.org/beta-repo/\n",
    ] {
        assert!(!flathub_remote_ok(remotes), "{remotes:?}");
    }
    let info = "VLC - VLC media player, the open-source multimedia framework\n\n        ID: org.videolan.VLC\n       Ref: app/org.videolan.VLC/x86_64/stable\n      Arch: x86_64\n    Branch: stable\n   Version: 3.0.21\n   License: GPL-2.0+\n   Runtime: org.kde.Platform/x86_64/5.15-23.08\n    Commit: abc123\n      Date: 2024-06-10 10:00:00 +0000\n";
    let details = parse_flatpak_info(info, "org.videolan.VLC", "x86_64").unwrap();
    assert_eq!(
        (details.name.as_str(), details.version.as_str()),
        ("VLC", "3.0.21")
    );
    assert_eq!(details.license.as_deref(), Some("GPL-2.0+"));
    assert_eq!(details.notes.len(), 1);
    assert_eq!(
        reason(
            &parse_flatpak_info(
                &info.replace("stable\n   Version", "beta\n   Version"),
                "org.videolan.VLC",
                "x86_64"
            )
            .unwrap_err()
        ),
        Some(Reason::UntrustedSource)
    );
    assert!(parse_flatpak_info(info, "org.videolan.VLC", "aarch64").is_err());
}

#[test]
fn homebrew_location_is_fixed_and_cannot_escape_its_prefix() {
    assert!(brew_canonical_allowed(
        "/opt/homebrew/bin/brew",
        "/opt/homebrew/bin/brew"
    ));
    assert!(brew_canonical_allowed(
        "/usr/local/bin/brew",
        "/usr/local/Homebrew/bin/brew"
    ));
    assert!(!brew_canonical_allowed("/usr/local/bin/brew", "/tmp/brew"));
    assert!(!brew_canonical_allowed(
        "/opt/homebrew/bin/brew",
        "/Users/me/brew"
    ));
    assert!(!brew_canonical_allowed("/usr/bin/brew", "/usr/bin/brew"));
}

#[test]
fn verified_install_requires_the_same_product_in_fresh_inventory() {
    let details = parse(&show("3.0.24", None)).unwrap();
    let (fake, log) = Fake::new(
        show("3.0.24", None),
        vec![
            snapshot(vec![]),
            snapshot(vec![vlc_app("new-registration")]),
        ],
        Some(0),
    );
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert_eq!(running.pid(), 42);
    assert!(matches!(
        running.poll(),
        Some(InstallOutcome::Installed { ref app_id, .. }) if app_id == "new-registration"
    ));
    let log = log.lock().unwrap();
    assert_eq!(
        log.launches,
        [winget_install_args(ID, "3.0.24", PackageScope::User, false)]
    );
    assert_eq!(log.scans, 2);

    // Exit 0 alone is not success.
    let (fake, _) = Fake::new(
        show("3.0.24", None),
        vec![snapshot(vec![]), snapshot(vec![])],
        Some(0),
    );
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert_eq!(
        reason(&running.poll().unwrap()),
        Some(Reason::VerificationFailed)
    );
    // Restart codes stay visible even when the product appeared.
    let (fake, _) = Fake::new(
        show("3.0.24", None),
        vec![snapshot(vec![]), snapshot(vec![vlc_app("new")])],
        Some(3010),
    );
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert_eq!(reason(&running.poll().unwrap()), Some(Reason::Restart));
    // A machine-only package under --scope user needs elevation: attention, not a guess.
    let (fake, _) = Fake::new(
        show("3.0.24", None),
        vec![snapshot(vec![]), snapshot(vec![])],
        Some(0x8A15_0010),
    );
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert_eq!(reason(&running.poll().unwrap()), Some(Reason::Elevation));
    // A live installer is polled, never treated as finished.
    let (fake, _) = Fake::new(show("3.0.24", None), vec![snapshot(vec![])], None);
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert!(running.poll().is_none());
    // A user job whose product lands only in HKLM is not verified as a user install.
    let (fake, _) = Fake::new(
        show("3.0.24", None),
        vec![
            snapshot(vec![]),
            snapshot(vec![vlc_in("hklm", InstallScope::Machine)]),
        ],
        Some(0),
    );
    let mut running = start_with(fake, &device(), &job(&details, false))
        .ok()
        .unwrap();
    assert_eq!(
        reason(&running.poll().unwrap()),
        Some(Reason::VerificationFailed)
    );
}

#[test]
fn inspect_prefers_user_scope_and_falls_back_to_machine_only_without_an_acceptable_installer() {
    let target = InstallTarget {
        manager: PackageManager::Winget,
        id: ID.into(),
        url: "https://winget.run/pkg/VideoLAN/VLC".into(),
    };
    let user_args = winget_show_args(ID, PackageScope::User);
    let machine_args = winget_show_args(ID, PackageScope::Machine);
    assert_eq!(&machine_args[6..8], ["--scope", "machine"]);
    assert_eq!(user_args[..6], machine_args[..6]);
    assert_eq!(user_args[8..], machine_args[8..]);

    // A working user-scope installer is always chosen; machine scope is never queried.
    let (mut fake, log) = Fake::new(show("3.0.24", None), vec![], None);
    fake.machine = (0, show("3.0.24", None));
    let details = inspect_with(fake.as_mut(), &device(), &target).unwrap();
    assert_eq!(details.scope, PackageScope::User);
    assert!(!details.requires_administrator());
    assert_eq!(shows(&log), std::slice::from_ref(&user_args));

    // No acceptable user installer (unsupported type, none reported, or WinGet's
    // NO_APPLICABLE_INSTALLER) → the same fixed query in machine scope.
    for user in [
        (0, with_type("portable")),
        (0, with_type("zip")),
        (0, with_type("msix")),
        (0, with_type("msstore")),
        (0, with_type("something-new")),
        (
            0,
            show("3.0.24", None).replace("  Installer Type: wix\n", ""),
        ),
        (WINGET_NO_APPLICABLE_INSTALLER, String::new()),
    ] {
        let (mut fake, log) = Fake::new(String::new(), vec![], None);
        fake.show = user.clone();
        fake.machine = (0, show("3.0.24", None));
        let details = inspect_with(fake.as_mut(), &device(), &target).unwrap();
        assert_eq!(details.scope, PackageScope::Machine, "{user:?}");
        assert!(details.requires_administrator());
        assert_eq!(details.installer_type.as_deref(), Some("wix"));
        assert_eq!(shows(&log), [user_args.clone(), machine_args.clone()]);
    }

    // Portable/zip stays refused in both scopes, and the refusal names both.
    for machine in [
        (0, with_type("portable")),
        (0, with_type("zip")),
        (WINGET_NO_APPLICABLE_INSTALLER, String::new()),
    ] {
        let (mut fake, _) = Fake::new(with_type("portable"), vec![], None);
        fake.machine = machine;
        let outcome = inspect_with(fake.as_mut(), &device(), &target).unwrap_err();
        assert_eq!(reason(&outcome), Some(Reason::UnsupportedInstaller));
        let InstallOutcome::NeedsUserAction { detail, .. } = outcome else {
            unreachable!()
        };
        assert!(
            detail.contains("user-scope") && detail.contains("machine-scope"),
            "{detail}"
        );
    }

    // Every other user-scope refusal stops without a machine-scope query.
    let dependencies = show("3.0.24", None).replace(
        "  Release Date",
        "  Dependencies:\n    - Package Dependencies:\n        Microsoft.VCRedist.2015+.x64\n  Release Date",
    );
    for (user, expected) in [
        ((0, dependencies), Reason::Dependencies),
        (
            (
                0,
                show("3.0.24", None).replace("[VideoLAN.VLC]", "[Evil.VLC]"),
            ),
            Reason::UntrustedSource,
        ),
        (
            (0, show("3.0.24", None).replace("Found ", "Gefunden ")),
            Reason::ProviderFailed,
        ),
        ((0, show("--bad", None)), Reason::UnknownVersion),
        ((0x8A15_0019, String::new()), Reason::Elevation),
        ((0x8000_4005, String::new()), Reason::ProviderFailed),
    ] {
        let (mut fake, log) = Fake::new(String::new(), vec![], None);
        fake.show = user;
        fake.machine = (0, show("3.0.24", None));
        let outcome = inspect_with(fake.as_mut(), &device(), &target).unwrap_err();
        assert_eq!(reason(&outcome), Some(expected));
        assert_eq!(
            shows(&log),
            std::slice::from_ref(&user_args),
            "{expected:?}"
        );
    }
    // Machine-scope details face the same parser rules.
    let (mut fake, _) = machine_fake(
        show("3.0.24", None).replace("  Release Date", "  Dependencies:\n  Release Date"),
        vec![],
        None,
    );
    assert_eq!(
        reason(&inspect_with(fake.as_mut(), &device(), &target).unwrap_err()),
        Some(Reason::Dependencies)
    );
}

#[test]
fn machine_scope_install_runs_exact_arguments_and_verifies_an_hklm_registration() {
    let details = machine_details();
    let request = job(&details, false);
    request.validate().unwrap();
    assert!(request.approves_administrator());
    let (fake, log) = machine_fake(
        show("3.0.24", None),
        vec![
            snapshot(vec![]),
            snapshot(vec![vlc_in("hklm-registration", InstallScope::Machine)]),
        ],
        Some(0),
    );
    let mut running = start_with(fake, &device(), &request).ok().unwrap();
    assert!(matches!(
        running.poll(),
        Some(InstallOutcome::Installed { ref app_id, .. }) if app_id == "hklm-registration"
    ));
    let launches = log.lock().unwrap().launches.clone();
    assert_eq!(
        launches,
        [[
            "install",
            "--id",
            ID,
            "--exact",
            "--source",
            "winget",
            "--version",
            "3.0.24",
            "--scope",
            "machine",
            "--silent",
            "--disable-interactivity",
            "--authentication-mode",
            "silent"
        ]]
    );
    // WinGet and the installer request elevation; Kitlane never adds an elevation verb.
    for forbidden in [
        "runas",
        "--elevate",
        "--force",
        "--accept-source-agreements",
        "--allow-reboot",
    ] {
        assert!(
            !launches[0].iter().any(|arg| arg == forbidden),
            "{forbidden}"
        );
    }
    assert_eq!(
        winget_install_args(ID, "3.0.24", PackageScope::Machine, true)
            .last()
            .unwrap(),
        "--accept-package-agreements"
    );

    // Machine jobs require the product in Machine scope.
    for after in [snapshot(vec![vlc_app("hkcu")]), snapshot(vec![])] {
        let (fake, _) = machine_fake(show("3.0.24", None), vec![snapshot(vec![]), after], Some(0));
        let mut running = start_with(fake, &device(), &request).ok().unwrap();
        assert_eq!(
            reason(&running.poll().unwrap()),
            Some(Reason::VerificationFailed)
        );
    }

    // A reviewed machine install never runs as user scope, nor a user install as machine.
    let (mut fake, log) = Fake::new(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
    fake.machine = (0, show("3.0.24", None));
    let outcome = start_with(fake, &device(), &request).err().unwrap();
    assert_eq!(reason(&outcome), Some(Reason::DetailsChanged));
    assert!(log.lock().unwrap().launches.is_empty());
    let user_request = job(&parse(&show("3.0.24", None)).unwrap(), false);
    let (fake, log) = machine_fake(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &device(), &user_request).err().unwrap();
    assert_eq!(reason(&outcome), Some(Reason::DetailsChanged));
    assert!(log.lock().unwrap().launches.is_empty());

    // Machine scope without recorded administrator consent never reaches a probe.
    let mut unapproved = request.clone();
    unapproved.administrator_approved = None;
    assert!(!unapproved.approves_administrator());
    let (fake, log) = machine_fake(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &device(), &unapproved).err().unwrap();
    assert_eq!(reason(&outcome), Some(Reason::InvalidRequest));
    let log = log.lock().unwrap();
    assert!(log.probes.is_empty() && log.launches.is_empty() && log.scans == 0);
    drop(log);
    assert_eq!(
        reason(&install_args(&unapproved, None).unwrap_err()),
        Some(Reason::Elevation)
    );

    // Agreements still need their own consent in machine scope.
    let terms = Some("  Category: EULA\n  https://example.test/eula\n");
    let with_terms = parse_winget_show(&show("3.0.24", terms), ID, PackageScope::Machine).unwrap();
    let (fake, log) = machine_fake(show("3.0.24", terms), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &device(), &job(&with_terms, false))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::Agreements));
    assert!(log.lock().unwrap().launches.is_empty());
}

#[test]
fn machine_scope_exit_codes_map_declined_approval_restart_and_unknown_codes() {
    let request = job(&machine_details(), false);
    let finish = |code: u32, after: Option<InventorySnapshot>| {
        let mut scans = vec![snapshot(vec![])];
        scans.extend(after);
        let (fake, log) = machine_fake(show("3.0.24", None), scans, Some(code));
        let mut running = start_with(fake, &device(), &request).ok().unwrap();
        let outcome = running.poll().unwrap();
        // Exactly one launch: nothing is retried after any outcome.
        assert_eq!(log.lock().unwrap().launches.len(), 1);
        assert_eq!(
            running.poll().unwrap(),
            outcome,
            "terminal result is cached"
        );
        assert_eq!(log.lock().unwrap().launches.len(), 1);
        outcome
    };
    // WinGet's INSTALL_CANCELLED_BY_USER and Windows' ERROR_CANCELLED (declined UAC),
    // confirmed by a readable scan without the product: a distinct outcome.
    for code in [0x8A15_010C, 0x8007_04C7] {
        assert!(matches!(
            finish(code, Some(snapshot(vec![]))),
            InstallOutcome::AdministratorDeclined { ref detail } if detail.contains("declined")
        ));
        // Without a readable scan, or when the product appeared, it is not assumed.
        assert!(matches!(
            finish(code, None),
            InstallOutcome::NeedsUserAction { .. }
        ));
        assert!(matches!(
            finish(
                code,
                Some(snapshot(vec![vlc_in("hklm", InstallScope::Machine)]))
            ),
            InstallOutcome::NeedsUserAction { .. }
        ));
    }
    let hklm = || Some(snapshot(vec![vlc_in("hklm", InstallScope::Machine)]));
    for (code, expected) in [
        (3010, Reason::Restart),
        (1641, Reason::Restart),
        (0x8A15_0109, Reason::Restart),
        (0x8A15_010B, Reason::Restart),
        (0x8A15_0056, Reason::Elevation),
        (0x8A15_0019, Reason::Elevation),
        (740, Reason::Elevation),
        (0x8A15_0010, Reason::UnsupportedInstaller),
        // ShellExecute failure and unknown codes go through the indeterminate rules.
        (0x8A15_0006, Reason::ProviderFailed),
        (0x1234_5678, Reason::ProviderFailed),
    ] {
        assert_eq!(
            reason(&finish(code, hklm())),
            Some(expected),
            "0x{code:08X}"
        );
    }
    // Declined codes on a user job keep the existing review rules.
    let user_request = job(&parse(&show("3.0.24", None)).unwrap(), false);
    let (fake, _) = Fake::new(
        show("3.0.24", None),
        vec![snapshot(vec![]), snapshot(vec![])],
        Some(0x8A15_010C),
    );
    let mut running = start_with(fake, &device(), &user_request).ok().unwrap();
    assert!(matches!(
        running.poll(),
        Some(InstallOutcome::NeedsUserAction { .. })
    ));
}

#[test]
fn agreements_need_explicit_recorded_consent_for_the_reviewed_version() {
    let terms = Some("  Category: EULA\n  https://example.test/eula\n");
    let details = parse(&show("3.0.24", terms)).unwrap();
    let (fake, log) = Fake::new(show("3.0.24", terms), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &device(), &job(&details, false))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::Agreements));
    assert!(log.lock().unwrap().launches.is_empty());

    let (fake, log) = Fake::new(show("3.0.24", terms), vec![snapshot(vec![])], None);
    assert!(start_with(fake, &device(), &job(&details, true)).is_ok());
    assert_eq!(
        log.lock().unwrap().launches,
        [winget_install_args(ID, "3.0.24", PackageScope::User, true)]
    );

    // Consent for another version never carries over.
    let mut stale = job(&details, true);
    stale.agreements_accepted.as_mut().unwrap().version = "3.0.23".into();
    assert!(!stale.accepts_agreements());
    assert!(stale.validate().is_err());

    // Changed terms or version after review: no launch.
    let (fake, log) = Fake::new(
        show("3.0.24", Some("  Category: EULA\n  New terms\n")),
        vec![snapshot(vec![])],
        Some(0),
    );
    let outcome = start_with(fake, &device(), &job(&details, true))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::DetailsChanged));
    assert!(log.lock().unwrap().launches.is_empty());
    let (fake, log) = Fake::new(show("3.0.25", terms), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &device(), &job(&details, true))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::DetailsChanged));
    assert!(log.lock().unwrap().launches.is_empty());
}

#[test]
fn preflight_refuses_present_products_wrong_sources_and_wrong_platforms() {
    let details = parse(&show("3.0.24", None)).unwrap();
    let (fake, log) = Fake::new(
        show("3.0.24", None),
        vec![snapshot(vec![vlc_app("existing")])],
        Some(0),
    );
    assert!(matches!(
        start_with(fake, &device(), &job(&details, false))
            .err()
            .unwrap(),
        InstallOutcome::AlreadyInstalled { .. }
    ));
    assert!(log.lock().unwrap().probes.is_empty());

    let (mut fake, log) = Fake::new(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
    fake.source = SOURCE.replace("cdn.winget.microsoft.com", "evil.test");
    let outcome = start_with(fake, &device(), &job(&details, false))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::UntrustedSource));
    assert!(log.lock().unwrap().launches.is_empty());

    let mut partial = snapshot(vec![]);
    partial.warnings.push("HKLM registry access denied".into());
    let (fake, _) = Fake::new(show("3.0.24", None), vec![partial], Some(0));
    let outcome = start_with(fake, &device(), &job(&details, false))
        .err()
        .unwrap();
    assert_eq!(reason(&outcome), Some(Reason::InventoryUnavailable));

    let mut mac = device();
    mac.platform = Platform::Macos;
    let (fake, log) = Fake::new(show("3.0.24", None), vec![snapshot(vec![])], Some(0));
    let outcome = start_with(fake, &mac, &job(&details, false)).err().unwrap();
    assert_eq!(reason(&outcome), Some(Reason::InvalidRequest));
    assert_eq!(log.lock().unwrap().scans, 0);

    let target = InstallTarget {
        manager: PackageManager::Winget,
        id: "Kitlane.Kitlane".into(),
        url: "https://example.test".into(),
    };
    let (mut fake, _) = Fake::new(show("3.0.24", None), vec![], None);
    assert_eq!(
        reason(&inspect_with(fake.as_mut(), &device(), &target).unwrap_err()),
        Some(Reason::Excluded)
    );
}

#[cfg(windows)]
#[test]
#[ignore = "read-only: runs `winget source export` and `winget show` via the protected App Installer; never installs"]
fn read_only_native_winget_details() {
    let device = DeviceInfo {
        architecture: std::env::consts::ARCH.into(),
        ..device()
    };
    let mut runner = native::runner(&device).expect("trusted App Installer");
    let target = |id: &str| InstallTarget {
        manager: PackageManager::Winget,
        id: id.into(),
        url: format!("https://winget.run/pkg/{}", id.replace('.', "/")),
    };
    let details = inspect_with(runner.as_mut(), &device, &target("Spotify.Spotify"))
        .expect("read-only details");
    eprintln!("{details:#?}");
    assert_eq!(details.id, "Spotify.Spotify");
    assert!(details.publisher.is_some() && details.installer_type.is_some());
    // Survey only: report which scope each package resolves to, or why it is refused.
    for id in [
        "VideoLAN.VLC",
        "Mozilla.Firefox",
        "Google.Chrome",
        "Valve.Steam",
        "OBSProject.OBSStudio",
        "Notepad++.Notepad++",
    ] {
        match inspect_with(runner.as_mut(), &device, &target(id)) {
            Ok(details) => eprintln!(
                "SURVEY {id}: acceptable {:?}-scope installer '{}' version {}",
                details.scope,
                details.installer_type.as_deref().unwrap_or("?"),
                details.version
            ),
            Err(outcome) => eprintln!("SURVEY {id}: refused {outcome:?}"),
        }
    }
}
