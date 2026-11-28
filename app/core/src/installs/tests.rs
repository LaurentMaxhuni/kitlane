//! Fixture-only tests. The injected runner never starts a process.
use super::*;
use crate::maintenance::{AgreementAcceptance, InstallJob};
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

fn vlc_app(id: &str) -> InstalledApp {
    InstalledApp {
        id: id.into(),
        name: "VLC media player".into(),
        publisher: Some("VideoLAN".into()),
        version: Some("3.0.24".into()),
        scope: InstallScope::Machine,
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
    show: String,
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
                show,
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
        let stdout = match args[0].as_str() {
            "source" => self.source.clone(),
            "show" => self.show.clone(),
            other => panic!("unexpected probe {other}"),
        };
        Ok(ProbeOutput {
            code: 0,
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

fn job(details: &PackageDetails, accept: bool) -> InstallJob {
    InstallJob {
        product_id: product_id(),
        manager: details.manager,
        package_id: details.id.clone(),
        version: details.version.clone(),
        terms: details.terms(),
        source_url: "https://winget.run/pkg/VideoLAN/VLC".into(),
        agreements_accepted: accept.then(|| AgreementAcceptance {
            package_id: details.id.clone(),
            version: details.version.clone(),
            accepted_at: 1_700_000_000,
        }),
    }
}

fn reason(outcome: &InstallOutcome) -> Option<Reason> {
    match outcome {
        InstallOutcome::NeedsUserAction { reason, .. } => Some(*reason),
        _ => None,
    }
}

#[test]
fn install_arguments_are_exact_and_never_add_bypass_flags() {
    let args = winget_install_args(ID, "3.0.24", false);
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
    let accepted = winget_install_args(ID, "3.0.24", true);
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
        winget_show_args(ID)
            .iter()
            .all(|arg| !arg.contains("accept"))
    );
}

#[test]
fn invalid_ids_and_versions_are_refused_before_any_argument_is_built() {
    let details = parse_winget_show(&show("3.0.24", None), ID).unwrap();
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
    let details = parse_winget_show(&format!("   - \r\\ \r{}", show("3.0.24", None)), ID).unwrap();
    assert_eq!(details.name, "VLC media player");
    assert_eq!(details.version, "3.0.24");
    assert_eq!(details.publisher.as_deref(), Some("VideoLAN"));
    assert_eq!(details.license.as_deref(), Some("GPL-2.0"));
    assert_eq!(details.installer_type.as_deref(), Some("wix"));
    assert!(!details.requires_acceptance());

    let with_terms = parse_winget_show(
        &show(
            "3.0.24",
            Some("  Category: EULA\n  Terms apply to this player.\nhttps://example.test/eula\n"),
        ),
        ID,
    )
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
        reason(&parse_winget_show(&other, ID).unwrap_err()),
        Some(Reason::UntrustedSource)
    );
    let localized = show("3.0.24", None).replace("Found ", "Gefunden ");
    assert_eq!(
        reason(&parse_winget_show(&localized, ID).unwrap_err()),
        Some(Reason::ProviderFailed)
    );
    let duplicate = show("3.0.24", None).replace("Publisher: VideoLAN\n", "Version: 9.9\n");
    assert!(parse_winget_show(&duplicate, ID).is_err());
    let twice = format!("{}{}", show("3.0.24", None), show("3.0.24", None));
    assert!(parse_winget_show(&twice, ID).is_err());
    let dependencies = show("3.0.24", None).replace(
        "  Release Date",
        "  Dependencies:\n    - Package Dependencies:\n        Microsoft.VCRedist.2015+.x64\n  Release Date",
    );
    assert_eq!(
        reason(&parse_winget_show(&dependencies, ID).unwrap_err()),
        Some(Reason::Dependencies)
    );
    for kind in ["portable (zip)", "msix", "msstore", "zip", ""] {
        let fixture =
            show("3.0.24", None).replace("Installer Type: wix", &format!("Installer Type: {kind}"));
        assert_eq!(
            reason(&parse_winget_show(&fixture, ID).unwrap_err()),
            Some(Reason::UnsupportedInstaller),
            "{kind}"
        );
    }
    let no_version = show("--bad", None);
    assert_eq!(
        reason(&parse_winget_show(&no_version, ID).unwrap_err()),
        Some(Reason::UnknownVersion)
    );
    // A description line cannot pose as the installer section.
    let spoof = show("3.0.24", None).replace("  Plays everything.", "  Installer Type: exe");
    assert_eq!(
        parse_winget_show(&spoof, ID)
            .unwrap()
            .installer_type
            .as_deref(),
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
    let details = parse_winget_show(&show("3.0.24", None), ID).unwrap();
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
    assert_eq!(log.launches, [winget_install_args(ID, "3.0.24", false)]);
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
}

#[test]
fn agreements_need_explicit_recorded_consent_for_the_reviewed_version() {
    let terms = Some("  Category: EULA\n  https://example.test/eula\n");
    let details = parse_winget_show(&show("3.0.24", terms), ID).unwrap();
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
        [winget_install_args(ID, "3.0.24", true)]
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
    let details = parse_winget_show(&show("3.0.24", None), ID).unwrap();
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
    let target = InstallTarget {
        manager: PackageManager::Winget,
        id: "Spotify.Spotify".into(),
        url: "https://winget.run/pkg/Spotify/Spotify".into(),
    };
    let details = inspect_with(runner.as_mut(), &device, &target).expect("read-only details");
    eprintln!("{details:#?}");
    assert_eq!(details.id, "Spotify.Spotify");
    assert!(details.publisher.is_some() && details.installer_type.is_some());
}
