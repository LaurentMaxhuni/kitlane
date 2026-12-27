#[path = "account.rs"]
mod account;
#[path = "assistant.rs"]
mod assistant;
#[path = "chrome.rs"]
mod chrome;
#[path = "devices.rs"]
mod devices;
#[path = "features.rs"]
mod features;
#[path = "library.rs"]
mod library;
#[path = "logos.rs"]
mod logos;
#[path = "native_icons.rs"]
pub(crate) mod native_icons;
#[path = "pairing.rs"]
mod pairing;
#[path = "view.rs"]
mod view;

use eframe::egui;
use kitlane_core::{
    catalog::{Catalog, MatchOutcome},
    model::{AppSettings, DeviceInfo, InventorySnapshot, Platform},
    planner::{self, PlanEntry},
};
use zeroize::Zeroize;

use crate::worker::{self, Command, Event, Worker};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Library,
    Devices,
    Assistant,
    Settings,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum LibraryFilter {
    #[default]
    All,
    Known,
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PairingStep {
    Service,
    Consent,
    Review,
    Done,
}

#[derive(Default)]
struct SyncUi {
    code_input: String,
    consent: bool,
    busy: bool,
    message: Option<String>,
    generated: Option<kitlane_account_client::PairCode>,
    creating_code: bool,
}

impl Drop for SyncUi {
    fn drop(&mut self) {
        self.code_input.zeroize();
    }
}

#[derive(Default)]
pub struct KitlaneApp {
    page: Page,
    dark: bool,
    settings: AppSettings,
    onboarding: bool,
    setup_name: String,
    setup_busy: bool,
    setup_pair: bool,
    worker: Option<Worker>,
    device: Option<DeviceInfo>,
    snapshot: Option<InventorySnapshot>,
    matches: Vec<MatchOutcome>,
    rows: Vec<usize>,
    search_names: Vec<String>,
    query: String,
    scanning: bool,
    cached: bool,
    error: Option<String>,
    sync: SyncUi,
    peers: Vec<InventorySnapshot>,
    plans: Vec<PlanEntry>,
    library_filter: LibraryFilter,
    selected_app: Option<String>,
    local_icons: native_icons::Icons,
    pairing: Option<PairingStep>,
    pairing_transition: Option<PairingStep>,
    transition_key: Option<(Page, bool, u8)>,
    account: Option<kitlane_account_client::Account>,
    auth_busy: bool,
    signing_in: bool,
    paired_devices: Vec<DeviceInfo>,
    features: features::Features,
    installs: devices::InstallUi,
    claude: assistant::ClaudeUi,
    /// Indices into `plans` derived from user-confirmed AI matches.
    ai_plan_entries: std::collections::BTreeSet<usize>,
    /// Devices-page navigation target set by `open_proposal`.
    proposal_focus: Option<kitlane_core::assistant::ProposalFocus>,
    proposal_scrolled: bool,
    /// Device whose removal awaits confirmation.
    removing_device: Option<String>,
}

impl KitlaneApp {
    #[cfg(debug_assertions)]
    #[allow(dead_code)] // Used only by the diagnostic preview binary.
    pub(crate) fn preview(page: usize, dark: bool, state: &str) -> Self {
        use kitlane_core::model::{InstallScope, InstalledApp, InventorySource};
        let device = DeviceInfo {
            id: kitlane_core::new_device_id(),
            name: "Studio workstation".into(),
            platform: Platform::Windows,
            architecture: "x86_64".into(),
        };
        let mut app = Self {
            page: match page {
                1 => Page::Devices,
                2 => Page::Settings,
                12 => Page::Assistant,
                _ => Page::Library,
            },
            dark,
            device: Some(device.clone()),
            account: Some(kitlane_account_client::Account {
                account_id: kitlane_core::new_device_id(),
                email: "alex@example.com".into(),
                name: "Alex".into(),
            }),
            ..Self::default()
        };
        let mut apps: Vec<_> = [
            (
                "Microsoft Visual Studio Code (User)",
                "Microsoft Corporation",
                "1.105.0",
            ),
            ("VLC media player", "VideoLAN", "3.0.21"),
            ("Notepad++ (64-bit x64)", "Notepad++ Team", "8.8.5"),
            ("Figma", "Figma, Inc.", "124.0"),
            ("Spotify", "Spotify AB", "1.2.73"),
            ("Blender", "Blender Foundation", "4.5.0"),
            ("Obsidian", "Dynalist Inc.", "1.9.12"),
        ]
        .into_iter()
        .enumerate()
        .map(|(i, (name, publisher, version))| InstalledApp {
            id: format!("preview-{i}"),
            name: name.into(),
            publisher: Some(publisher.into()),
            version: Some(version.into()),
            scope: InstallScope::User,
            source: InventorySource::WindowsRegistry,
            native_id: None,
            origin: None,
        })
        .collect();
        if state == "empty" {
            apps.clear();
        }
        if state == "many" {
            // A real library is mostly apps the catalog does not know.
            apps.extend(
                (0..150)
                    .map(|i| InstalledApp {
                        id: format!("preview-many-{i}"),
                        name: format!("Sample tool {}", i + 1),
                        publisher: Some("Independent publisher".into()),
                        version: Some(format!("{}.{}.0", i % 9 + 1, i % 7)),
                        ..apps[0].clone()
                    })
                    .collect::<Vec<_>>(),
            );
        }
        if state == "long" {
            apps[0].name = "A very long application name ".repeat(15);
            apps[0].publisher = Some("An unusually long publisher name ".repeat(15));
            apps[0].version = Some("2026.10.11.long-version".repeat(5));
        }
        app.set_snapshot(InventorySnapshot {
            device,
            scanned_at_unix_secs: 1,
            apps,
            warnings: Vec::new(),
        });
        if state == "loading" {
            app.scanning = true;
        }
        if state == "error" {
            app.error = Some("Inventory scan failed. Your saved library is still available. Try refreshing again.".into());
        }
        if (3..=6).contains(&page) {
            app.onboarding = true;
            app.settings.onboarding_step = (page - 3).min(3) as u8;
            app.setup_name = "Studio workstation".into();
        }
        if (7..=11).contains(&page) {
            app.page = Page::Devices;
            app.pairing = Some(match page {
                8 => PairingStep::Consent,
                9 => PairingStep::Review,
                10 => PairingStep::Done,
                _ => PairingStep::Service,
            });
            app.sync.consent = true;
            app.sync.code_input = "ABCD2345".into();
        }
        if page == 8 && state == "generated" {
            app.sync.creating_code = true;
            app.sync.generated = Some(kitlane_account_client::PairCode {
                code: "ABCD2345".into(),
                expires_at: kitlane_account_client::now() + 300,
            });
        }
        if page == 1 && state == "loading" {
            app.sync.busy = true;
        }
        if page == 1 && state == "error" {
            app.error = None;
            app.sync.message =
                Some("Cannot reach the account service. Refresh devices to try again.".into());
        }
        if page == 1 && state != "empty" {
            let mut peer = app.snapshot.clone().unwrap();
            peer.device.id = kitlane_core::new_device_id();
            peer.device.name = "Design laptop".into();
            if state == "long" {
                peer.device.name = "A very long device name ".repeat(5);
            }
            peer.device.platform = Platform::Macos;
            peer.scanned_at_unix_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                .saturating_sub(900);
            if state == "details" {
                // A Windows peer with apps this computer lacks shows install proposals.
                peer.device.name = "Home PC".into();
                peer.device.platform = Platform::Windows;
                if let Some(snapshot) = app.snapshot.as_mut() {
                    snapshot.apps.truncate(1);
                }
            }
            app.paired_devices.push(peer.device.clone());
            let peer_id = peer.device.id.clone();
            app.peers.push(peer);
            app.rebuild_plans();
            if state == "details" {
                app.removing_device = Some(peer_id.clone());
                app.proposal_focus = app
                    .plans
                    .iter()
                    .find(|plan| plan.install.is_some())
                    .and_then(|plan| plan.product_id.clone())
                    .map(|product_id| kitlane_core::assistant::ProposalFocus {
                        peer_device_id: peer_id,
                        product_id,
                    });
            }
        }
        if page == 11 {
            app.account = None;
            app.onboarding = false;
        }
        if state == "reduced" {
            app.settings.reduced_motion = true;
        }
        if matches!(state, "details" | "alternatives") {
            app.selected_app = app
                .snapshot
                .as_ref()
                .and_then(|snapshot| snapshot.apps.first().map(|app| app.id.clone()));
        }
        if matches!(state, "automation" | "alternatives") {
            app.features.focus_preview = true;
        }
        if matches!(state, "alternatives" | "ai-settings") {
            app.features.configured = true;
        }
        if state == "install" {
            app.preview_install();
        }
        if state == "chat" {
            app.claude.configured = Some(true);
            app.preview_chat();
        }
        if state == "identify" {
            app.claude.configured = Some(true);
            app.selected_app = Some("preview-6".into());
        }
        if state == "ai-settings" {
            app.features.focus_ai_settings = true;
        }
        if state == "filtered" {
            app.query = "figma".into();
            app.library_filter = LibraryFilter::Unknown;
            app.filter_rows();
        }
        app
    }

    pub fn new(ctx: egui::Context) -> Self {
        let features = features::Features::start(ctx.clone());
        let claude = assistant::ClaudeUi::start(ctx.clone());
        let worker = worker::start(ctx);
        Self {
            features,
            claude,
            worker: Some(worker),
            auth_busy: true,
            ..Self::default()
        }
    }

    fn scan(&mut self) {
        if self.account.is_none() {
            return;
        }
        let Some(worker) = &self.worker else {
            return;
        };
        match worker.try_send(Command::Scan) {
            Ok(()) => {
                self.scanning = true;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("Cannot start inventory scan: {error}"));
            }
        }
    }

    fn receive_events(&mut self, ctx: &egui::Context) {
        if self.features.poll(ctx, self.device.as_ref()) && !self.scanning {
            self.scan();
        }
        if self.claude.poll() {
            self.rebuild_plans();
        }
        loop {
            let event = self
                .worker
                .as_ref()
                .and_then(|worker| worker.events.try_recv().ok());
            let Some(event) = event else {
                break;
            };
            match event {
                Event::Ready {
                    device,
                    settings,
                    cached,
                } => {
                    self.device = Some(device);
                    self.dark = settings.dark_theme;
                    self.setup_name = self.device.as_ref().unwrap().name.clone();
                    self.onboarding = !settings.onboarding_completed;
                    self.settings = settings;
                    crate::theme::apply(ctx, self.dark);
                    if let Some(snapshot) = cached {
                        self.cached = true;
                        self.set_snapshot(snapshot);
                    }
                }
                Event::SetupSaved { device, settings } => {
                    self.setup_busy = false;
                    self.device = Some(device.clone());
                    if let Some(snapshot) = &mut self.snapshot {
                        snapshot.device = device;
                    }
                    self.onboarding = !settings.onboarding_completed;
                    self.dark = settings.dark_theme;
                    let completed = settings.onboarding_completed;
                    self.settings = settings;
                    if completed {
                        self.page = if self.setup_pair {
                            Page::Devices
                        } else {
                            Page::Library
                        };
                        if self.setup_pair {
                            self.open_pairing();
                        }
                        if self.settings.scan_on_startup {
                            self.scan();
                        }
                    }
                }
                Event::SetupFailed(error) => {
                    self.setup_busy = false;
                    self.error = Some(error);
                }
                Event::Scanned(snapshot) => {
                    self.scanning = false;
                    self.cached = false;
                    self.set_snapshot(snapshot);
                }
                Event::IconsLoaded(icons) => {
                    for (id, old) in &self.local_icons {
                        if icons.get(id).is_none_or(|new| new.uri != old.uri) {
                            ctx.forget_image(&old.uri);
                        }
                    }
                    self.local_icons = icons;
                }
                Event::ScanFailed(error) => {
                    self.scanning = false;
                    self.error = Some(error);
                }
                Event::StorageFailed(error) => {
                    self.auth_busy = false;
                    self.scanning = false;
                    self.error = Some(error);
                }
                Event::AccountReady(account) => {
                    self.auth_busy = false;
                    self.signing_in = false;
                    self.error = None;
                    self.account = Some(account);
                    self.send_sync(Command::RefreshDevices);
                    if self.settings.onboarding_completed && self.settings.scan_on_startup {
                        self.scan();
                    }
                }
                Event::Reconnected => {
                    if !self.sync.busy {
                        self.send_sync(Command::RefreshDevices);
                    }
                }
                Event::SignedOut(message) => {
                    self.clear_account();
                    self.auth_busy = false;
                    self.signing_in = false;
                    self.error = message;
                }
                Event::CodeGenerated(code) => {
                    self.sync.busy = false;
                    self.sync.generated = Some(code);
                    self.sync.message = None;
                }
                Event::Devices(devices) => {
                    let connected = devices
                        .iter()
                        .any(|d| !self.paired_devices.iter().any(|old| old.id == d.id));
                    self.sync.busy = false;
                    self.sync.message = None;
                    self.paired_devices = devices;
                    self.peers
                        .retain(|peer| self.paired_devices.iter().any(|d| d.id == peer.device.id));
                    self.rebuild_plans();
                    if self.pairing == Some(PairingStep::Review)
                        || (connected && self.sync.creating_code && self.pairing.is_some())
                    {
                        self.pairing = Some(PairingStep::Done);
                        self.sync.message = Some(
                            "Device connected. Sync when you are ready to share inventory.".into(),
                        );
                    }
                }
                Event::Synced(peers) => {
                    self.sync.busy = false;
                    self.peers = peers
                        .into_iter()
                        .filter(|peer| {
                            self.device
                                .as_ref()
                                .is_none_or(|device| device.id != peer.device.id)
                        })
                        .collect();
                    self.rebuild_plans();
                    self.sync.message =
                        Some("Inventory shared and peer snapshots refreshed.".into());
                }
                Event::SyncFailed(error) => {
                    self.sync.busy = false;
                    self.sync.message = Some(error);
                }
            }
        }
    }

    fn set_snapshot(&mut self, snapshot: InventorySnapshot) {
        self.search_names = snapshot
            .apps
            .iter()
            .map(|app| {
                format!("{} {}", app.name, app.publisher.as_deref().unwrap_or("")).to_lowercase()
            })
            .collect();
        match Catalog::bundled() {
            Ok(catalog) => {
                self.matches = snapshot
                    .apps
                    .iter()
                    .map(|app| catalog.match_app(app))
                    .collect();
            }
            Err(error) => {
                self.matches.clear();
                self.error = Some(format!("Catalog unavailable: {error}"));
            }
        }
        self.snapshot = Some(snapshot);
        self.filter_rows();
        self.rebuild_plans();
    }

    fn rebuild_plans(&mut self) {
        self.plans.clear();
        self.ai_plan_entries.clear();
        if let Some(snapshot) = &self.snapshot {
            match Catalog::bundled() {
                Ok(catalog) => match planner::build_plan(&catalog, snapshot, &self.peers) {
                    // Deterministic plan first; confirmed AI matches only upgrade Unknown entries.
                    Ok(plans) => {
                        (self.plans, self.ai_plan_entries) =
                            kitlane_core::ai_match::apply_confirmed_matches(
                                &catalog,
                                snapshot,
                                &self.peers,
                                plans,
                                &self.claude.store,
                            )
                    }
                    Err(error) => {
                        self.error = Some(format!("Cannot build compatibility plan: {error}"))
                    }
                },
                Err(error) => self.error = Some(error.to_string()),
            }
        }
    }

    fn send_sync(&mut self, command: Command) {
        if self.account.is_none()
            || (matches!(&command, Command::Sync { .. }) && !self.sync.consent)
        {
            self.sync.message = Some("Sign in and choose inventory sharing before syncing.".into());
            return;
        }
        if let Some(worker) = &self.worker {
            match worker.try_send(command) {
                Ok(()) => {
                    self.sync.busy = true;
                    self.sync.message = None;
                }
                Err(_) => {
                    self.sync.message =
                        Some("Background worker unavailable or busy. Try again.".into())
                }
            }
        }
    }

    fn filter_rows(&mut self) {
        let query = self.query.trim().to_lowercase();
        self.rows = self
            .search_names
            .iter()
            .enumerate()
            .filter_map(|(index, name)| {
                let known = matches!(self.matches.get(index), Some(MatchOutcome::Matched(_)));
                let visible = match self.library_filter {
                    LibraryFilter::All => true,
                    LibraryFilter::Known => known,
                    LibraryFilter::Unknown => !known,
                };
                (visible && name.contains(&query)).then_some(index)
            })
            .collect();
    }
}

impl eframe::App for KitlaneApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.content(ui);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rendered_text(
        ctx: &egui::Context,
        app: &mut KitlaneApp,
        width: f32,
        height: f32,
    ) -> Vec<(String, egui::Rect, egui::Rect)> {
        crate::theme::install_fonts(ctx);
        crate::theme::apply(ctx, app.dark);
        egui_extras::install_image_loaders(ctx);
        let mut text = Vec::new();
        // egui's clock must never run backwards when a test renders one context repeatedly.
        let start = ctx.input(|input| input.time);
        for frame in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(start + 1.0 + frame as f64),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, height),
                    )),
                    ..Default::default()
                },
                |ui| app.content(ui),
            );
            text = output
                .shapes
                .iter()
                .filter_map(|clipped| {
                    if let egui::Shape::Text(text) = &clipped.shape {
                        Some((
                            text.galley.text().to_owned(),
                            text.galley.rect.translate(text.pos.to_vec2()),
                            clipped.clip_rect,
                        ))
                    } else {
                        None
                    }
                })
                .collect();
            output.textures_delta.clear();
        }
        text
    }

    #[test]
    fn compact_library_shows_first_app_without_scrolling() {
        for dark in [false, true] {
            for height in [360.0, 640.0] {
                let mut app = KitlaneApp::preview(0, dark, "normal");
                let text = rendered_text(&egui::Context::default(), &mut app, 480.0, height);
                assert!(
                    text.iter()
                        .any(|(text, rect, clip)| text.contains("Visual Studio Code")
                            && clip.contains_rect(*rect)),
                    "First app must be visible at 480×{height}, dark={dark}"
                );
                assert!(
                    text.iter()
                        .any(|(text, rect, clip)| text.contains("Microsoft Corporation")
                            && clip.contains_rect(*rect)),
                    "First app publisher must be visible at 480×{height}, dark={dark}"
                );
            }
        }
    }

    #[test]
    fn compact_navigation_keeps_all_pages_on_one_row() {
        for dark in [false, true] {
            let mut app = KitlaneApp::preview(0, dark, "normal");
            app.claude.configured = Some(true);
            let text = rendered_text(&egui::Context::default(), &mut app, 480.0, 360.0);
            let top = |label: &str| {
                text.iter()
                    .find(|(text, rect, clip)| text == label && clip.contains_rect(*rect))
                    .map(|(_, rect, _)| rect.top())
                    .unwrap_or_else(|| panic!("{label} navigation must be visible"))
            };
            let row = top("Library");
            for label in ["Devices", "Assistant", "Settings"] {
                // Rows are 38 px apart; glyph metrics shift text by about a pixel.
                assert!(
                    (top(label) - row).abs() < 8.0,
                    "{label} wrapped to another row"
                );
            }
        }
    }

    #[test]
    fn library_result_count_fits_inside_its_clip_rectangle() {
        for dark in [false, true] {
            for (width, height) in [(480.0, 360.0), (480.0, 640.0), (1360.0, 900.0)] {
                let mut app = KitlaneApp::preview(0, dark, "normal");
                let text = rendered_text(&egui::Context::default(), &mut app, width, height);
                assert!(
                    text.iter().any(|(text, rect, clip)| text == "7 apps shown"
                        && egui::Rect::from_min_max(
                            clip.min,
                            egui::pos2(clip.right() - 12.0, clip.bottom())
                        )
                        .contains_rect(*rect)),
                    "Result count must fit at {width}×{height}, dark={dark}"
                );
            }
        }
    }

    #[test]
    fn library_coverage_footer_is_reachable_after_scrolling() {
        let ctx = egui::Context::default();
        let mut app = KitlaneApp::preview(0, false, "reduced");
        rendered_text(&ctx, &mut app, 1000.0, 700.0);
        let mut footer_visible = false;
        for frame in 3..7 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(frame as f64),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    events: if frame == 3 {
                        vec![
                            egui::Event::PointerMoved(egui::pos2(900.0, 100.0)),
                            egui::Event::MouseWheel {
                                unit: egui::MouseWheelUnit::Point,
                                delta: egui::vec2(0.0, -10000.0),
                                phase: egui::TouchPhase::Move,
                                modifiers: Default::default(),
                            },
                        ]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                },
                |ui| app.content(ui),
            );
            footer_visible = output.shapes.iter().any(|clipped| {
                if let egui::Shape::Text(text) = &clipped.shape {
                    text.galley.text() == "About availability & scan coverage"
                        && clipped
                            .clip_rect
                            .contains_rect(text.galley.rect.translate(text.pos.to_vec2()))
                } else {
                    false
                }
            });
            output.textures_delta.clear();
        }
        assert!(
            footer_visible,
            "Coverage must remain reachable when the outer Library scrolls"
        );
    }

    #[test]
    fn device_refresh_failure_is_visible_and_survives_opening_pairing() {
        let ctx = egui::Context::default();
        let (worker, commands, events) = worker::test_worker();
        let mut app = KitlaneApp::preview(1, false, "empty");
        app.worker = Some(worker);
        events.send(Event::AccountReady(account())).unwrap();
        app.receive_events(&ctx);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::RefreshDevices
        ));
        events
            .send(Event::SyncFailed("Device service unavailable".into()))
            .unwrap();
        app.receive_events(&ctx);
        let text = rendered_text(&ctx, &mut app, 1000.0, 700.0);
        assert!(
            text.iter()
                .any(|(text, rect, clip)| text == "Device service unavailable"
                    && clip.contains_rect(*rect))
        );
        let retry = text
            .iter()
            .find(|(text, _, _)| text == "Refresh devices")
            .unwrap()
            .1
            .center();
        app.open_pairing();
        assert_eq!(
            app.sync.message.as_deref(),
            Some("Device service unavailable")
        );
        app.pairing = None;
        for time in [3.0, 4.0] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 700.0),
                    )),
                    events: vec![
                        egui::Event::PointerMoved(retry),
                        egui::Event::PointerButton {
                            pos: retry,
                            button: egui::PointerButton::Primary,
                            pressed: true,
                            modifiers: Default::default(),
                        },
                        egui::Event::PointerButton {
                            pos: retry,
                            button: egui::PointerButton::Primary,
                            pressed: false,
                            modifiers: Default::default(),
                        },
                    ],
                    ..Default::default()
                },
                |ui| app.content(ui),
            );
            output.textures_delta.clear();
        }
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::RefreshDevices
        ));
        assert!(app.sync.busy);
        assert!(
            commands.try_recv().is_err(),
            "Retry must not upload inventory"
        );
        events.send(Event::Devices(Vec::new())).unwrap();
        app.receive_events(&ctx);
        assert!(!app.sync.busy);
        assert!(app.sync.message.is_none());
    }

    fn account() -> kitlane_account_client::Account {
        kitlane_account_client::Account {
            account_id: kitlane_core::new_device_id(),
            email: "test@example.com".into(),
            name: "Test".into(),
        }
    }

    #[test]
    fn signed_out_startup_cannot_scan_or_unlock_workspace() {
        let ctx = egui::Context::default();
        let (worker, commands, events) = worker::test_worker();
        let mut app = KitlaneApp {
            worker: Some(worker),
            ..Default::default()
        };
        events
            .send(Event::Ready {
                device: DeviceInfo {
                    id: kitlane_core::new_device_id(),
                    name: "Test".into(),
                    platform: Platform::Windows,
                    architecture: "x86_64".into(),
                },
                settings: AppSettings {
                    onboarding_completed: true,
                    ..Default::default()
                },
                cached: None,
            })
            .unwrap();
        app.receive_events(&ctx);
        app.scan();
        assert!(
            commands.try_recv().is_err(),
            "Scanning requires verified Google login"
        );
    }

    #[test]
    fn signout_preserves_local_inventory_and_preferences_but_clears_cloud_consent() {
        let mut app = KitlaneApp::preview(1, true, "normal");
        app.sync.consent = true;
        app.sync.code_input = "ABCD2345".into();
        let local = app.snapshot.clone();
        let settings = app.settings.clone();
        app.clear_account();
        assert!(app.account.is_none());
        assert!(app.paired_devices.is_empty());
        assert!(app.peers.is_empty());
        assert!(!app.sync.consent);
        assert!(app.sync.code_input.is_empty());
        assert_eq!(app.snapshot, local);
        assert_eq!(app.settings, settings);
    }

    #[test]
    fn login_and_pairing_do_not_upload_and_sync_requires_fresh_consent() {
        let ctx = egui::Context::default();
        let (worker, commands, events) = worker::test_worker();
        let mut app = KitlaneApp::preview(0, false, "normal");
        app.worker = Some(worker);
        app.account = None;
        events.send(Event::AccountReady(account())).unwrap();
        app.receive_events(&ctx);
        assert!(matches!(
            commands.try_recv().unwrap(),
            Command::RefreshDevices
        ));
        assert!(commands.try_recv().is_err());
        events
            .send(Event::Devices(vec![DeviceInfo {
                id: kitlane_core::new_device_id(),
                name: "Peer".into(),
                platform: Platform::Windows,
                architecture: "x86_64".into(),
            }]))
            .unwrap();
        app.receive_events(&ctx);
        assert_eq!(app.paired_devices.len(), 1);
        assert!(app.peers.is_empty());
        assert!(commands.try_recv().is_err());
        app.send_sync(Command::Sync {
            snapshot: Box::new(app.snapshot.clone().unwrap()),
        });
        assert!(commands.try_recv().is_err());
        app.sync.consent = true;
        app.send_sync(Command::Sync {
            snapshot: Box::new(app.snapshot.clone().unwrap()),
        });
        assert!(matches!(commands.try_recv().unwrap(), Command::Sync { .. }));
    }

    #[test]
    fn reduced_motion_loading_does_not_schedule_continuous_repaint() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply(&ctx, true);
        egui_extras::install_image_loaders(&ctx);
        let mut app = KitlaneApp::preview(0, true, "loading");
        app.settings.reduced_motion = true;
        let mut idle_frames = 0;
        for frame in 0..100 {
            let input = egui::RawInput {
                time: Some(frame as f64),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1000.0, 700.0),
                )),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| app.content(ui));
            output.textures_delta.clear();
            if output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                > std::time::Duration::ZERO
            {
                idle_frames += 1;
                if idle_frames == 4 {
                    break;
                }
            } else {
                idle_frames = 0;
            }
            // Image decoding can request a repaint even with animation disabled.
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(idle_frames, 4, "Repaint causes: {:?}", ctx.repaint_causes());
        assert_eq!(ctx.global_style().animation_time, 0.0);
    }

    #[test]
    fn filters_combine_with_search_and_keep_unknown_apps() {
        let mut app = KitlaneApp::preview(0, false, "normal");
        app.library_filter = LibraryFilter::Known;
        app.filter_rows();
        assert_eq!(app.rows.len(), 5); // WinGet metadata now recognizes Figma too.
        app.library_filter = LibraryFilter::Unknown;
        app.filter_rows();
        assert_eq!(app.rows.len(), 2);
        app.query = "figma".into();
        app.filter_rows();
        assert!(app.rows.is_empty());
        app.library_filter = LibraryFilter::Known;
        app.filter_rows();
        assert_eq!(app.rows.len(), 1);
    }

    #[test]
    fn onboarding_blocks_scans_until_successful_completion() {
        for scan_on_startup in [false, true] {
            let ctx = egui::Context::default();
            let (worker, commands, events) = worker::test_worker();
            let mut app = KitlaneApp {
                worker: Some(worker),
                ..Default::default()
            };
            let device = DeviceInfo {
                id: kitlane_core::new_device_id(),
                name: "Test PC".into(),
                platform: Platform::Windows,
                architecture: "x86_64".into(),
            };
            let mut settings = AppSettings {
                onboarding_step: 2,
                scan_on_startup,
                ..Default::default()
            };
            events
                .send(Event::Ready {
                    device: device.clone(),
                    settings: settings.clone(),
                    cached: None,
                })
                .unwrap();
            app.receive_events(&ctx);
            assert!(app.onboarding);
            assert_eq!(app.settings.onboarding_step, 2);
            assert!(commands.try_recv().is_err());
            events.send(Event::AccountReady(account())).unwrap();
            app.receive_events(&ctx);
            assert!(matches!(
                commands.try_recv().unwrap(),
                Command::RefreshDevices
            ));
            app.setup_busy = true;
            events.send(Event::SetupFailed("Disk full".into())).unwrap();
            app.receive_events(&ctx);
            assert!(app.onboarding);
            assert!(!app.setup_busy);
            assert!(commands.try_recv().is_err());
            settings.onboarding_completed = true;
            events.send(Event::SetupSaved { device, settings }).unwrap();
            app.receive_events(&ctx);
            assert!(!app.onboarding);
            assert_eq!(app.scanning, scan_on_startup);
            if scan_on_startup {
                assert!(matches!(commands.try_recv().unwrap(), Command::Scan));
            } else {
                assert!(commands.try_recv().is_err());
            }
        }
    }

    #[test]
    fn onboarding_renders_all_steps_in_both_themes_and_small_windows() {
        for dark in [false, true] {
            for step in 0..4 {
                for width in [480.0, 1440.0] {
                    let ctx = egui::Context::default();
                    crate::theme::install_fonts(&ctx);
                    crate::theme::apply(&ctx, dark);
                    egui_extras::install_image_loaders(&ctx);
                    let mut app = KitlaneApp::preview(step + 3, dark, "normal");
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 600.0),
                        )),
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input, |ui| app.content(ui));
                    assert!(!output.shapes.is_empty());
                    output.textures_delta.clear();
                    assert!(app.onboarding);
                    assert!(!app.scanning);
                }
            }
        }
    }

    #[test]
    fn all_pages_render_in_both_themes_without_continuous_repaint() {
        for width in [480.0, 900.0, 1440.0] {
            let ctx = egui::Context::default();
            let mut frame_time = 0.0;
            egui_extras::install_image_loaders(&ctx);
            crate::theme::install_fonts(&ctx);
            for dark in [false, true] {
                crate::theme::apply(&ctx, dark);
                for page in [
                    Page::Library,
                    Page::Devices,
                    Page::Assistant,
                    Page::Settings,
                ] {
                    let mut app = KitlaneApp {
                        page,
                        dark,
                        account: Some(account()),
                        ..Default::default()
                    };
                    app.set_snapshot(InventorySnapshot {
                        device: DeviceInfo {
                            id: kitlane_core::new_device_id(),
                            name: "Test device".into(),
                            platform: Platform::Windows,
                            architecture: "x86_64".into(),
                        },
                        scanned_at_unix_secs: 1,
                        apps: vec![kitlane_core::model::InstalledApp {
                            id: "vlc-test".into(),
                            name: "VLC media player".into(),
                            publisher: Some("VideoLAN".into()),
                            version: Some("3.0".into()),
                            scope: kitlane_core::model::InstallScope::Machine,
                            source: kitlane_core::model::InventorySource::WindowsRegistry,
                            native_id: None,
                            origin: None,
                        }],
                        warnings: vec!["Partial inventory coverage".into()],
                    });
                    assert!(matches!(app.matches[0], MatchOutcome::Matched(_)));
                    let mut peer = app.snapshot.clone().unwrap();
                    app.device = Some(peer.device.clone());
                    peer.device.id = kitlane_core::new_device_id();
                    peer.device.name = "Peer device".into();
                    peer.apps[0].name = "Notepad++ (64-bit x64)".into();
                    peer.apps[0].publisher = Some("Notepad++ Team".into());
                    app.paired_devices = vec![peer.device.clone()];
                    app.peers = vec![peer];
                    app.rebuild_plans();
                    assert_eq!(app.plans.len(), 1);
                    let input = |time| egui::RawInput {
                        time: Some(time),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(width, 720.0),
                        )),
                        ..Default::default()
                    };
                    let mut output = ctx.run_ui(input(frame_time), |ui| {
                        app.content(ui);
                    });
                    let mut idle_frames = 0;
                    for _ in 0..100 {
                        output.textures_delta.clear();
                        // egui's animation clock must never run backwards between pages.
                        frame_time += 1.0;
                        output = ctx.run_ui(input(frame_time), |ui| {
                            app.content(ui);
                        });
                        if output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                            > std::time::Duration::ZERO
                        {
                            idle_frames += 1;
                            if idle_frames == 4 {
                                break;
                            }
                        } else {
                            idle_frames = 0;
                        }
                        // Raster image decoding runs on background threads; let it finish.
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    output.textures_delta.clear();
                    assert!(!output.shapes.is_empty());
                    assert_eq!(idle_frames, 4, "Repaint causes: {:?}", ctx.repaint_causes());
                }
            }
        }
    }

    #[test]
    fn primary_content_and_actions_fit_at_the_minimum_window_size() {
        for (page, state, label) in [
            (0, "normal", "Linux"),
            (1, "empty", "Connect a device"),
            (3, "normal", "Continue"),
            (4, "normal", "Continue"),
            (4, "normal", "Light"),
            (5, "normal", "Continue"),
            (5, "normal", "Device name"),
            (6, "normal", "Open Kitlane"),
            (6, "normal", "Studio workstation"),
            (11, "normal", "Continue with Google"),
            (12, "normal", "Open Claude settings"),
        ] {
            for dark in [false, true] {
                let mut app = KitlaneApp::preview(page, dark, state);
                let text = rendered_text(&egui::Context::default(), &mut app, 480.0, 360.0);
                assert!(
                    text.iter()
                        .any(|(text, rect, clip)| text == label && clip.contains_rect(*rect)),
                    "Preview {page}: {label} is clipped at 480 × 360, dark={dark}"
                );
            }
        }
    }

    #[test]
    fn keyboard_navigation_and_appearance_work_without_a_worker() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply(&ctx, false);
        egui_extras::install_image_loaders(&ctx);
        let mut app = KitlaneApp::preview(0, false, "normal");
        app.claude.configured = Some(true);
        let mut time = 0.0;
        let mut press = |app: &mut KitlaneApp, key: Option<egui::Key>| {
            time += 1.0;
            let mut input = egui::RawInput {
                time: Some(time),
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1440.0, 900.0),
                )),
                ..Default::default()
            };
            if let Some(key) = key {
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: Default::default(),
                });
                input.events.push(egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: false,
                    repeat: false,
                    modifiers: Default::default(),
                });
            }
            let mut output = ctx.run_ui(input, |ui| app.content(ui));
            output.textures_delta.clear();
        };
        press(&mut app, None);
        // Window controls precede sidebar navigation in keyboard focus order.
        for _ in 0..4 {
            press(&mut app, Some(egui::Key::Tab));
        }
        press(&mut app, Some(egui::Key::Tab));
        assert!(ctx.memory(|memory| memory.focused()).is_some());
        press(&mut app, Some(egui::Key::Tab));
        press(&mut app, Some(egui::Key::Enter));
        assert!(app.page == Page::Devices);
        press(&mut app, Some(egui::Key::Tab));
        press(&mut app, Some(egui::Key::Enter));
        assert!(app.page == Page::Assistant);
        press(&mut app, Some(egui::Key::Tab));
        press(&mut app, Some(egui::Key::Enter));
        assert!(app.page == Page::Settings);
        press(&mut app, Some(egui::Key::Tab));
        press(&mut app, Some(egui::Key::Tab));
        press(&mut app, Some(egui::Key::Enter));
        assert!(app.dark);
        assert!(app.worker.is_none());
        assert!(app.sync.code_input.is_empty());
    }

    #[test]
    fn inventory_search_matches_name_and_publisher_without_changing_records() {
        let mut app = KitlaneApp {
            search_names: vec!["editor acme".into(), "player example".into()],
            ..Default::default()
        };
        app.query = " ACME ".into();
        app.filter_rows();
        assert_eq!(app.rows, [0]);
        app.query.clear();
        app.filter_rows();
        assert_eq!(app.rows, [0, 1]);
    }

    fn shows(text: &[(String, egui::Rect, egui::Rect)], wanted: &str) -> bool {
        text.iter().any(|(text, _, _)| text == wanted)
    }

    fn click(ctx: &egui::Context, app: &mut KitlaneApp, label: &str) {
        let position = rendered_text(ctx, app, 1000.0, 1600.0)
            .into_iter()
            .find(|(text, _, _)| text == label)
            .unwrap_or_else(|| panic!("{label} is not shown"))
            .1
            .center();
        let start = ctx.input(|input| input.time);
        for (time, pressed) in [(start + 1.0, true), (start + 1.1, false)] {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1000.0, 1600.0),
                    )),
                    events: vec![
                        egui::Event::PointerMoved(position),
                        egui::Event::PointerButton {
                            pos: position,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                    ..Default::default()
                },
                |ui| app.content(ui),
            );
            output.textures_delta.clear();
        }
    }

    #[test]
    fn reconnecting_reloads_devices_and_keeps_the_workspace_open() {
        let ctx = egui::Context::default();
        let (worker, commands, events) = worker::test_worker();
        let mut app = KitlaneApp::preview(1, false, "normal");
        app.worker = Some(worker);
        events.send(Event::SyncFailed("Offline".into())).unwrap();
        events.send(Event::Reconnected).unwrap();
        app.receive_events(&ctx);
        assert!(matches!(commands.try_recv(), Ok(Command::RefreshDevices)));
        assert!(app.account.is_some() && !app.peers.is_empty());
    }

    #[test]
    fn removing_a_device_needs_confirmation_and_can_be_cancelled() {
        let ctx = egui::Context::default();
        let (worker, commands, _events) = worker::test_worker();
        let mut app = KitlaneApp::preview(1, false, "reduced");
        app.worker = Some(worker);
        let id = app.paired_devices[0].id.clone();
        click(&ctx, &mut app, "Remove device");
        assert!(commands.try_recv().is_err(), "asks before removing");
        click(&ctx, &mut app, "Keep device");
        assert!(app.removing_device.is_none());
        click(&ctx, &mut app, "Remove device");
        click(&ctx, &mut app, "Yes, remove");
        assert!(
            matches!(commands.try_recv(), Ok(Command::RemoveDevice { id: sent }) if sent == id)
        );
        assert!(app.removing_device.is_none());
    }

    #[test]
    fn ai_features_stay_hidden_until_a_key_is_added() {
        let ctx = egui::Context::default();
        let unmatched = |app: &mut KitlaneApp| {
            app.matches = vec![
                MatchOutcome::Unknown(
                    kitlane_core::catalog::UnknownReason::UnrecognizedMetadata
                );
                app.matches.len()
            ];
        };
        let mut app = KitlaneApp::preview(0, false, "details");
        unmatched(&mut app);
        let text = rendered_text(&ctx, &mut app, 1000.0, 3000.0);
        for hidden in ["Assistant", "Find an alternative", "Identify this app"] {
            assert!(!shows(&text, hidden), "{hidden}");
        }
        app.features.configured = true;
        app.claude.configured = Some(true);
        let text = rendered_text(&ctx, &mut app, 1000.0, 3000.0);
        for shown in ["Assistant", "Find an alternative", "Identify this app"] {
            assert!(shows(&text, shown), "{shown}");
        }
        app.page = Page::Settings;
        app.features.configured = false;
        app.claude.configured = Some(false);
        let text = rendered_text(&ctx, &mut app, 1000.0, 3000.0);
        assert!(shows(&text, "Optional AI features"));
        assert!(!shows(&text, "Claude (Anthropic)"));
        click(&ctx, &mut app, "Add an API key");
        let text = rendered_text(&ctx, &mut app, 1000.0, 3000.0);
        assert!(shows(&text, "Claude (Anthropic)") && shows(&text, "AI recommendations"));
    }

    #[test]
    fn app_names_line_up_whatever_their_logo() {
        let mut app = KitlaneApp::preview(0, false, "normal");
        let text = rendered_text(&egui::Context::default(), &mut app, 1200.0, 780.0);
        let left = |name: &str| {
            text.iter()
                .find(|(text, _, _)| text == name)
                .unwrap_or_else(|| panic!("{name} is not shown"))
                .1
                .left()
        };
        for name in ["VLC media player", "Figma", "Obsidian"] {
            assert!(
                (left(name) - left("Notepad++ (64-bit x64)")).abs() < 1.0,
                "{name}"
            );
        }
    }

    #[test]
    fn library_page_does_not_scroll_until_coverage_is_opened() {
        for (width, height) in [(480.0, 640.0), (1200.0, 780.0)] {
            let mut app = KitlaneApp::preview(0, false, "normal");
            let text = rendered_text(&egui::Context::default(), &mut app, width, height);
            let footer = text
                .iter()
                .find(|(text, _, _)| text == "About availability & scan coverage");
            assert!(
                footer.is_some_and(|(_, rect, _)| rect.bottom() <= height),
                "Footer must fit at {width}×{height}"
            );
        }
    }

    #[test]
    fn selecting_an_app_opens_details_beside_or_in_place_of_the_list() {
        for (width, list_stays) in [(1200.0, true), (700.0, false)] {
            let mut app = KitlaneApp::preview(0, false, "details");
            let text = rendered_text(&egui::Context::default(), &mut app, width, 780.0);
            assert!(shows(&text, "On this computer"), "details at {width}");
            assert_eq!(
                shows(&text, "VLC media player"),
                list_stays,
                "list at {width}"
            );
        }
        let ctx = egui::Context::default();
        let mut app = KitlaneApp::preview(0, false, "normal");
        click(&ctx, &mut app, "VideoLAN");
        assert!(app.selected_app.is_some(), "the whole row opens details");
    }

    #[test]
    fn install_confirmation_keeps_its_buttons_on_screen() {
        for (width, height) in [(480.0, 360.0), (480.0, 640.0), (1200.0, 780.0)] {
            let mut app = KitlaneApp::preview(1, false, "install");
            let text = rendered_text(&egui::Context::default(), &mut app, width, height);
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
            for label in [
                "Install VLC media player on this computer?",
                "Cancel",
                "Install",
            ] {
                assert!(
                    text.iter().any(|(text, rect, clip)| text == label
                        && screen.contains_rect(*rect)
                        && clip.contains_rect(*rect)),
                    "{label} must fit at {width}×{height}"
                );
            }
        }
        let mut app = KitlaneApp::preview(1, false, "install");
        let text = rendered_text(&egui::Context::default(), &mut app, 1200.0, 780.0);
        let publisher = text
            .iter()
            .find(|(text, _, _)| text == "Publisher")
            .unwrap();
        assert!(
            publisher.1.height() < 24.0,
            "Detail labels stay on one line"
        );
    }

    #[test]
    fn consent_preview_follows_peer_changes_that_keep_the_app_count() {
        let ctx = egui::Context::default();
        let mut app = KitlaneApp::preview(12, false, "reduced");
        app.claude.configured = Some(true);
        let mut peer = app.snapshot.clone().unwrap();
        peer.device.id = kitlane_core::new_device_id();
        peer.apps[0].name = "Before refresh".into();
        app.peers.push(peer);
        click(&ctx, &mut app, "Preview the exact data Claude can request");
        let contains = |app: &mut KitlaneApp, name: &str| {
            rendered_text(&ctx, app, 1000.0, 1600.0)
                .iter()
                .any(|(text, _, _)| text.contains(name))
        };
        assert!(contains(&mut app, "Before refresh"));
        app.peers[0].apps[0].name = "After refresh".into();
        assert!(contains(&mut app, "After refresh"));
        assert!(!contains(&mut app, "Before refresh"));
    }
}
