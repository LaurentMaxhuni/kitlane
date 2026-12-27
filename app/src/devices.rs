use super::view::{caption, card};
use super::*;
use crate::theme::{self, Icon};
use egui::RichText;
use kitlane_core::{
    catalog::{InstallTarget, PackageManager},
    installs::{self, InstallOutcome, PackageDetails},
    maintenance::{
        AgreementAcceptance, InstallJob, JobKind, JobStatus, MaintenanceAction, MaintenanceJob,
        PackageScope,
    },
    planner::PlanStatus,
};
use std::sync::mpsc;

/// Results from the two background steps of the local install flow.
pub(super) enum InstallEvent {
    Details(Result<Box<PackageDetails>, String>),
    Queued(Result<(), String>),
}

/// Confirmation dialog states. Only `Review` with the required consent can submit.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum InstallStage {
    Fetching,
    Review {
        details: Box<PackageDetails>,
        /// Package agreements checkbox.
        accepted: bool,
        /// Separate "Allow administrator install" checkbox for machine-scope packages.
        administrator: bool,
    },
    Submitting,
    Queued,
    Failed(String),
}

impl InstallStage {
    fn apply(self, event: InstallEvent) -> Self {
        match (self, event) {
            (Self::Fetching, InstallEvent::Details(Ok(details))) => Self::Review {
                details,
                accepted: false,
                administrator: false,
            },
            (Self::Fetching, InstallEvent::Details(Err(error)))
            | (Self::Submitting, InstallEvent::Queued(Err(error))) => Self::Failed(error),
            (Self::Submitting, InstallEvent::Queued(Ok(()))) => Self::Queued,
            // Stale results never advance an unrelated stage.
            (stage, _) => stage,
        }
    }

    /// Both consents are independent and each is required when it applies.
    fn can_confirm(&self) -> bool {
        matches!(self, Self::Review { details, accepted, administrator }
            if (!details.requires_acceptance() || *accepted)
                && (!details.requires_administrator() || *administrator))
    }
}

pub(super) struct InstallDialog {
    product_id: String,
    name: String,
    target: InstallTarget,
    stage: InstallStage,
    events: Option<mpsc::Receiver<InstallEvent>>,
}

#[derive(Default)]
pub(super) struct InstallUi {
    dialog: Option<InstallDialog>,
}

/// Ledger request built only from what the user reviewed. Agreement and administrator
/// consent are each recorded (package, version, time) only when their own explicit
/// checkbox was ticked.
fn install_request(dialog: &InstallDialog, now: u64) -> Option<InstallJob> {
    let InstallStage::Review {
        details,
        accepted,
        administrator,
    } = &dialog.stage
    else {
        return None;
    };
    let consent = || AgreementAcceptance {
        package_id: dialog.target.id.clone(),
        version: details.version.clone(),
        accepted_at: now,
    };
    if !dialog.stage.can_confirm()
        || details.id != dialog.target.id
        || details.manager != dialog.target.manager
        || !InstallTarget::valid_id(&dialog.target.id)
    {
        return None;
    }
    Some(InstallJob {
        product_id: dialog.product_id.clone(),
        manager: dialog.target.manager,
        package_id: dialog.target.id.clone(),
        version: details.version.clone(),
        terms: details.terms(),
        source_url: dialog.target.url.clone(),
        agreements_accepted: (*accepted && details.requires_acceptance()).then(consent),
        scope: details.scope,
        administrator_approved: (*administrator && details.requires_administrator()).then(consent),
    })
}

fn describe(outcome: InstallOutcome) -> String {
    match outcome {
        InstallOutcome::NeedsUserAction { reason, detail } => format!("{detail} ({reason:?})"),
        InstallOutcome::AdministratorDeclined { detail } => {
            format!("Administrator approval declined: {detail}")
        }
        InstallOutcome::Unsupported => "Installs are not supported on this computer".into(),
        InstallOutcome::Installed { display_name, .. }
        | InstallOutcome::AlreadyInstalled { display_name } => {
            format!("{display_name} already appears to be installed")
        }
    }
}

fn latest_install<'a>(jobs: &'a [MaintenanceJob], product_id: &str) -> Option<&'a MaintenanceJob> {
    jobs.iter().rev().find(|job| {
        job.kind == JobKind::ProgramInstall
            && job
                .install
                .as_ref()
                .is_some_and(|install| install.product_id == product_id)
    })
}

/// Active or unreviewed installs block another attempt for the same product.
fn install_blocked(job: Option<&MaintenanceJob>) -> bool {
    job.is_some_and(|job| job.status.active() || job.status == JobStatus::Indeterminate)
}

fn install_status(job: &MaintenanceJob) -> String {
    let status = match job.status {
        JobStatus::Queued | JobStatus::Deferred => "Install queued",
        JobStatus::Running => "Installing",
        JobStatus::Succeeded => "Installed and verified",
        JobStatus::Current => "Already installed",
        JobStatus::Indeterminate => {
            "Needs review in Settings \u{2192} Automatic updates \u{2192} Update activity"
        }
        JobStatus::Failed => "Install needs attention",
        JobStatus::Cancelled if job.outcome.starts_with("Administrator approval declined") => {
            "Not installed"
        }
        JobStatus::Cancelled => "Install cancelled",
        JobStatus::Unsupported => "Install unsupported here",
        JobStatus::Available => "Install pending",
    };
    format!("{status} \u{b7} {}", job.outcome)
}

/// Shown for every machine-scope package before the user can confirm.
const MACHINE_WIDE_NOTE: &str = "This install is machine-wide: it affects all users of this computer, and Windows will ask for administrator approval. WinGet offers no user-only installer that Kitlane can verify for this package. Kitlane itself does not run as administrator. If you decline the Windows prompt, nothing is installed and nothing is retried. A restart request stops the job for your review.";
const ADMINISTRATOR_CONSENT: &str = "Allow administrator install";

fn scope_label(scope: PackageScope) -> &'static str {
    match scope {
        PackageScope::User => "Your user only",
        PackageScope::Machine => "Machine-wide (all users)",
    }
}

fn unverified(manager: PackageManager) -> Option<&'static str> {
    match manager {
        PackageManager::Winget => None,
        PackageManager::Homebrew => Some("Homebrew installs are not yet verified on a real Mac."),
        PackageManager::Flathub => {
            Some("Flatpak installs are not yet verified on a real Linux computer.")
        }
    }
}

pub(super) fn sync_age(scanned_at: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |v| v.as_secs());
    if scanned_at > now {
        return "Timestamp ahead of this computer".into();
    }
    let elapsed = now.saturating_sub(scanned_at);
    match elapsed {
        0..60 => "Scanned less than a minute ago".into(),
        60..3600 => format!("Scanned {} minutes ago", elapsed / 60),
        3600..86400 => format!("Scanned {} hours ago", elapsed / 3600),
        _ => format!("Scanned {} days ago", elapsed / 86400),
    }
}

impl KitlaneApp {
    pub(super) fn devices_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        ui.heading("Devices");
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            let connect = ui.add(
                egui::Button::image_and_text(
                    theme::icon_image(Icon::Plus, 16.0, p.action_text),
                    RichText::new("Connect a device")
                        .family(theme::semibold())
                        .color(p.action_text),
                )
                .fill(p.action)
                .stroke(egui::Stroke::NONE),
            );
            theme::feedback(ui, &connect);
            if connect.clicked() {
                self.open_pairing();
            }
            if !self.paired_devices.is_empty() && ui.button("Sync libraries").clicked() {
                self.pairing = Some(PairingStep::Done);
            }
            if ui
                .add_enabled(
                    !self.sync.busy && self.worker.is_some(),
                    egui::Button::new("Refresh devices"),
                )
                .clicked()
            {
                self.send_sync(Command::RefreshDevices);
            }
            if self.sync.busy {
                theme::activity(ui);
                ui.label("Updating connected devices…");
            }
        });
        if let Some(message) = &self.sync.message {
            ui.add(egui::Label::new(message).wrap());
        }
        ui.add_space(12.0);
        if self.paired_devices.is_empty() {
            if self.sync.busy {
                return;
            }
            ui.add_space(40.0);
            ui.vertical_centered(|ui| {
                theme::icon(ui, Icon::Devices, 32.0, p.muted);
                ui.add_space(8.0);
                ui.label(RichText::new("No connected devices yet").size(16.0).family(theme::semibold()));
                ui.add(egui::Label::new(RichText::new("Sign in with the same Google account on your other computer, then connect it with a short code.").color(p.muted)).wrap());
            });
            return;
        }
        let mut requested = None;
        let mut removing = self.removing_device.clone();
        let mut confirmed = None;
        let local_manager = self.local_install_manager();
        for device in &self.paired_devices {
            let peer = self.peers.iter().find(|peer| peer.device.id == device.id);
            card(p).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                let confirming = removing.as_ref() == Some(&device.id);
                ui.horizontal(|ui| {
                    theme::icon(ui, Icon::Devices, 24.0, p.muted);
                    ui.add_space(4.0);
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if !confirming && ui.push_id(("remove", &device.id), |ui| ui.button("Remove device")).inner.clicked() {
                            removing = Some(device.id.clone());
                        }
                        ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            ui.add(egui::Label::new(RichText::new(&device.name).size(16.0).family(theme::semibold())).truncate());
                            let status = peer.map_or_else(
                                || format!("{}, app list not shared yet", device.platform.label()),
                                |peer| format!("{}, {} apps. {}", device.platform.label(), peer.apps.len(), sync_age(peer.scanned_at_unix_secs)),
                            );
                            caption(ui, status, p);
                        });
                    });
                });
                if confirming {
                    ui.add_space(8.0);
                    ui.add(egui::Label::new(format!("Remove {}? The two computers will stop sharing app lists. Installed apps stay, and you can pair again with a new code.", device.name)).wrap());
                    ui.horizontal_wrapped(|ui| {
                        let ready = !self.sync.busy && self.worker.is_some();
                        if ui.add_enabled(ready, egui::Button::new(RichText::new("Yes, remove").color(p.danger_text))).clicked() {
                            confirmed = Some(device.id.clone());
                        }
                        if ui.button("Keep device").clicked() { removing = None; }
                    });
                }
                ui.add_space(8.0);
                if peer.is_some(){ui.push_id(&device.id, |ui| {
                    // `open_proposal` focus: expand once, then let the user collapse it.
                    let focus_here = !self.proposal_scrolled && self.proposal_focus.as_ref().is_some_and(|f| f.peer_device_id == device.id);
                    egui::CollapsingHeader::new("Shared apps & compatibility").open(focus_here.then_some(true)).show(ui, |ui| {
                        caption(ui, "Compatibility with this computer. Nothing installs unless you choose Install and confirm it on this computer.", p);
                        // One page scroll; a second scroll area inside the card trapped the wheel.
                        ui.vertical(|ui| {
                            for (index, plan) in self.plans.iter().enumerate().filter(|(_, plan)| plan.source_devices.contains(&device.id)) {
                                let focused = self.proposal_focus.as_ref().is_some_and(|f| f.peer_device_id == device.id && plan.product_id.as_deref() == Some(f.product_id.as_str()));
                                ui.add_space(8.0);
                                let entry = egui::Frame::new().fill(if focused { p.selected } else { egui::Color32::TRANSPARENT }).corner_radius(6).inner_margin(egui::Margin::symmetric(if focused { 8 } else { 0 }, 4)).show(ui, |ui| {
                                    let install = (plan.status == PlanStatus::ReviewRequired).then_some(()).and(plan.product_id.as_ref().zip(plan.install.as_ref()));
                                    let job = install.and_then(|(product_id, _)| latest_install(&self.features.state.jobs, product_id));
                                    ui.horizontal(|ui| {
                                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                            if let Some((product_id, target)) = install {
                                                let ready = local_manager == Some(target.manager) && !install_blocked(job);
                                                if ui.add_enabled(ready, egui::Button::new(format!("Install with {}", target.manager.label())))
                                                    .on_hover_text("Review package details and agreements before anything installs")
                                                    .clicked()
                                                {
                                                    requested = Some((product_id.clone(), plan.name.clone(), target.clone()));
                                                }
                                            }
                                            ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                                                ui.spacing_mut().item_spacing.y = 1.0;
                                                ui.add(egui::Label::new(RichText::new(&plan.name).family(theme::semibold())).truncate());
                                                caption(ui, plan.status.label(), p);
                                            });
                                        });
                                    });
                                    ui.spacing_mut().interact_size.y = 22.0;
egui::CollapsingHeader::new(RichText::new("Compatibility notes").size(13.0).color(p.muted))
                                        .id_salt(("notes", index))
                                        .default_open(focused)
                                        .show_unindented(ui, |ui| caption(ui, &plan.reason, p));
                                    super::assistant::plan_entry_ai(ui, &mut self.claude, &self.peers, self.device.as_ref(), &device.id, plan, self.ai_plan_entries.contains(&index), p);
                                    if let Some(note) = install.and_then(|(_, target)| unverified(target.manager)) { caption(ui, note, p); }
                                    if let Some(job) = job { caption(ui, install_status(job), p); }
                                }).response;
                                if focused && !self.proposal_scrolled {
                                    entry.scroll_to_me(Some(egui::Align::Center));
                                    self.proposal_scrolled = true;
                                }
                                ui.add_space(8.0);
                            }
                            if focus_here { self.proposal_scrolled = true; }
                            if self.plans.is_empty() { caption(ui, "Scan and sync this computer's Library to build compatibility proposals.", p); }
                        });
                    });
                });}
            });
            ui.add_space(16.0);
        }
        self.removing_device = removing;
        if let Some(id) = confirmed {
            self.removing_device = None;
            self.send_sync(Command::RemoveDevice { id });
        }
        if let Some((product_id, name, target)) = requested {
            self.open_install(ui.ctx(), product_id, name, target);
        }
        self.install_dialog(ui.ctx());
    }

    /// Installs run only for this computer's own OS package manager.
    fn local_install_manager(&self) -> Option<PackageManager> {
        let device = self.device.as_ref()?;
        (self.worker.is_some()
            && self.installs.dialog.is_none()
            && Platform::current() == Some(device.platform))
        .then(|| PackageManager::for_platform(device.platform))
    }

    fn open_install(
        &mut self,
        ctx: &egui::Context,
        product_id: String,
        name: String,
        target: InstallTarget,
    ) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let (sender, receiver) = mpsc::channel();
        let (ctx, inspect) = (ctx.clone(), target.clone());
        // Read-only provider checks can take many seconds; keep them off the UI thread.
        std::thread::spawn(move || {
            let details = installs::inspect(&device, &inspect)
                .map(Box::new)
                .map_err(describe);
            let _ = sender.send(InstallEvent::Details(details));
            ctx.request_repaint();
        });
        self.installs.dialog = Some(InstallDialog {
            product_id,
            name,
            target,
            stage: InstallStage::Fetching,
            events: Some(receiver),
        });
    }

    fn confirm_install(&mut self, ctx: &egui::Context) {
        let (Some(dialog), Some(device)) = (self.installs.dialog.as_mut(), self.device.clone())
        else {
            return;
        };
        let Some(install) = install_request(dialog, kitlane_core::maintenance::now()) else {
            return;
        };
        let display_name = dialog.name.clone();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result = (|| {
                let id = crate::maintenance_agent::mutate(|state| {
                    state.device = Some(device);
                    state.enqueue(MaintenanceAction::InstallProgram {
                        display_name,
                        install,
                    })
                })?;
                if let Err(error) = crate::maintenance_agent::ensure_running() {
                    // Packaged builds ship the agent on every platform; this is reached only
                    // when it is absent (e.g. a development build) or cannot start. Never leave
                    // a confirmed install queued for a later, unexpected start.
                    let _ = crate::maintenance_agent::mutate(|state| {
                        state.requests.retain(|request| request.id != id);
                        Ok(())
                    });
                    return Err(format!(
                        "{}. Nothing was queued.",
                        error.trim_end_matches('.')
                    ));
                }
                Ok(())
            })();
            let _ = sender.send(InstallEvent::Queued(result));
            ctx.request_repaint();
        });
        dialog.stage = InstallStage::Submitting;
        dialog.events = Some(receiver);
    }

    /// Fixture for the preview tool: a machine-wide package with agreements to review.
    #[cfg(debug_assertions)]
    pub(super) fn preview_install(&mut self) {
        self.installs.dialog = Some(InstallDialog {
            product_id: "vlc-media-player".into(),
            name: "VLC media player".into(),
            target: InstallTarget {
                manager: PackageManager::Winget,
                id: "VideoLAN.VLC".into(),
                url: "https://winget.run/pkg/VideoLAN/VLC".into(),
            },
            stage: InstallStage::Review {
                details: Box::new(PackageDetails {
                    manager: PackageManager::Winget,
                    id: "VideoLAN.VLC".into(),
                    name: "VLC media player".into(),
                    version: "3.0.24".into(),
                    publisher: Some("VideoLAN".into()),
                    homepage: Some("https://www.videolan.org/".into()),
                    license: Some("GPL-2.0".into()),
                    license_url: Some("https://www.videolan.org/legal.html".into()),
                    privacy_url: None,
                    agreements: Some("Sample agreement text for this preview.".into()),
                    installer_type: Some("wix".into()),
                    notes: vec![],
                    scope: PackageScope::Machine,
                }),
                accepted: false,
                administrator: false,
            },
            events: None,
        });
    }

    fn install_dialog(&mut self, ctx: &egui::Context) {
        let Some(dialog) = self.installs.dialog.as_mut() else {
            return;
        };
        while let Some(event) = dialog
            .events
            .as_ref()
            .and_then(|events| events.try_recv().ok())
        {
            dialog.stage =
                std::mem::replace(&mut dialog.stage, InstallStage::Fetching).apply(event);
        }
        let p = theme::palette(self.dark);
        let reduced = self.settings.reduced_motion;
        let live = self.worker.is_some();
        let (mut close, mut confirm) = (false, false);
        let width = ctx.content_rect().width();
        let height = ctx.content_rect().height();
        let response = egui::Modal::new(egui::Id::new("install-proposal"))
            .frame(
                egui::Frame::new()
                    .fill(p.surface)
                    .stroke(egui::Stroke::new(1.0, p.border))
                    .corner_radius(12)
                    .inner_margin(24),
            )
            .show(ctx, |ui| {
                ui.set_width((width - 96.0).clamp(240.0, 520.0));
                let manager = dialog.target.manager;
                egui::ScrollArea::vertical()
                    .animated(!reduced)
                    // Everything above the buttons scrolls, so they stay on screen in short windows.
                    .max_height((height - 150.0).max(120.0))
                    .show(ui, |ui| egui::Frame::new().inner_margin(egui::Margin { right: 14, ..egui::Margin::ZERO }).show(ui, |ui| {
                ui.label(RichText::new(format!("Install {} on this computer?", dialog.name)).size(20.0).family(egui::FontFamily::Name("Sora".into())));
                caption(ui, format!("{} package {}", dialog.target.manager.label(), dialog.target.id), p);
                ui.hyperlink_to("Catalog source", &dialog.target.url);
                if let Some(note) = unverified(dialog.target.manager) {
                    ui.label(RichText::new(note).color(p.warning_text));
                }
                ui.add_space(8.0);
                egui::Frame::new().fill(p.info_bg).corner_radius(8).inner_margin(10).show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new("Package listings may be community-maintained. Installing downloads and runs a third-party installer on this computer. Kitlane reports success only after the app appears in a fresh scan.").color(p.info_text)).wrap());
                });
                ui.add_space(12.0);
                    match &mut dialog.stage {
                        InstallStage::Fetching => {
                            ui.horizontal(|ui| {
                                theme::activity(ui);
                                ui.label(format!("Checking package details with {}\u{2026}", manager.label()));
                            });
                        }
                        InstallStage::Review { details, accepted, administrator } => {
                            // Machine scope is stated first, before any other detail.
                            if details.requires_administrator() {
                                egui::Frame::new().stroke(egui::Stroke::new(1.0, p.warning_text)).corner_radius(8).inner_margin(10).show(ui, |ui| {
                                    ui.add(egui::Label::new(RichText::new("Machine-wide install: administrator approval required").family(crate::theme::semibold()).color(p.warning_text)).wrap());
                                    ui.add(egui::Label::new(RichText::new(MACHINE_WIDE_NOTE).color(p.warning_text)).wrap());
                                });
                                ui.checkbox(administrator, ADMINISTRATOR_CONSENT);
                                if !*administrator {
                                    caption(ui, "Installing machine-wide requires this separate approval.", p);
                                }
                                ui.add_space(8.0);
                            }
                            egui::Grid::new("install-details").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
                                let rows = [
                                    ("Package", Some(details.name.clone())),
                                    ("Publisher", details.publisher.clone()),
                                    ("Version", Some(details.version.clone())),
                                    ("License", details.license.clone()),
                                    ("Installer type", details.installer_type.clone()),
                                    ("Scope", Some(scope_label(details.scope).into())),
                                ];
                                // Scope is a WinGet choice; Homebrew and Flatpak installs are per-user.
                                for (label, value) in rows.into_iter().filter(|(label, _)| *label != "Scope" || manager == PackageManager::Winget) {
                                    ui.add(egui::Label::new(RichText::new(label).size(13.0).color(p.muted)).extend());
                                    ui.add(egui::Label::new(value.unwrap_or_else(|| "Not reported".into())).wrap());
                                    ui.end_row();
                                }
                            });
                            for (label, url) in [("License terms", &details.license_url), ("Privacy policy", &details.privacy_url), ("Homepage", &details.homepage)] {
                                if let Some(url) = url.as_ref().filter(|url| url.starts_with("https://")) {
                                    ui.hyperlink_to(label, url);
                                }
                            }
                            for note in &details.notes {
                                caption(ui, note, p);
                            }
                            if manager == PackageManager::Winget && !details.requires_administrator() {
                                caption(ui, "Installs for your user only. If the package needs administrator rights or a restart, the job stops and asks for your review.", p);
                            }
                            if let Some(agreements) = &details.agreements {
                                ui.add_space(8.0);
                                ui.label(RichText::new("Package agreements").family(crate::theme::semibold()));
                                egui::Frame::new().stroke(egui::Stroke::new(1.0, p.border)).corner_radius(8).inner_margin(8).show(ui, |ui| {
                                    ui.add(egui::Label::new(agreements.as_str()).wrap().selectable(true));
                                });
                                ui.checkbox(accepted, format!("I accept these agreements for {} {}", details.id, details.version));
                                if !*accepted {
                                    caption(ui, "Installing requires accepting this package's agreements.", p);
                                }
                            }
                        }
                        InstallStage::Submitting => {
                            ui.horizontal(|ui| {
                                theme::activity(ui);
                                ui.label("Saving your confirmed install request\u{2026}");
                            });
                        }
                        InstallStage::Queued => {
                            ui.add(egui::Label::new("Install requested. Its status appears under this proposal and in Settings \u{2192} Automatic updates \u{2192} Update activity.").wrap());
                        }
                        InstallStage::Failed(error) => {
                            ui.add(egui::Label::new(RichText::new(error.as_str()).color(p.danger_text)).wrap());
                        }
                    }
                    }));
                ui.add_space(16.0);
                // Same order as the pairing dialog: main action on the right edge.
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if matches!(dialog.stage, InstallStage::Review { .. }) {
                        let ready = live && dialog.stage.can_confirm();
                        let response = ui.add_enabled(ready, super::view::primary("Install", p, ready));
                        theme::feedback(ui, &response);
                        confirm = response.clicked();
                    }
                    let finished = matches!(dialog.stage, InstallStage::Queued | InstallStage::Failed(_));
                    if ui.button(if finished { "Close" } else { "Cancel" }).clicked() {
                        close = true;
                    }
                });
            });
        if confirm {
            self.confirm_install(ctx);
        } else if close || response.should_close() {
            self.installs.dialog = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(agreements: Option<&str>) -> PackageDetails {
        PackageDetails {
            manager: PackageManager::Winget,
            id: "VideoLAN.VLC".into(),
            name: "VLC media player".into(),
            version: "3.0.24".into(),
            publisher: Some("VideoLAN".into()),
            homepage: None,
            license: Some("GPL-2.0".into()),
            license_url: None,
            privacy_url: None,
            agreements: agreements.map(str::to_owned),
            installer_type: Some("wix".into()),
            notes: vec![],
            scope: PackageScope::User,
        }
    }

    fn machine_details(agreements: Option<&str>) -> PackageDetails {
        PackageDetails {
            scope: PackageScope::Machine,
            ..details(agreements)
        }
    }

    fn dialog(stage: InstallStage) -> InstallDialog {
        InstallDialog {
            product_id: "vlc".into(),
            name: "VLC media player".into(),
            target: InstallTarget {
                manager: PackageManager::Winget,
                id: "VideoLAN.VLC".into(),
                url: "https://winget.run/pkg/VideoLAN/VLC".into(),
            },
            stage,
            events: None,
        }
    }

    fn review(agreements: Option<&str>, accepted: bool) -> InstallDialog {
        dialog(InstallStage::Review {
            details: Box::new(details(agreements)),
            accepted,
            administrator: false,
        })
    }

    fn machine_review(
        agreements: Option<&str>,
        accepted: bool,
        administrator: bool,
    ) -> InstallDialog {
        dialog(InstallStage::Review {
            details: Box::new(machine_details(agreements)),
            accepted,
            administrator,
        })
    }

    #[test]
    fn machine_scope_needs_its_own_administrator_consent_in_addition_to_agreements() {
        let terms = Some("EULA https://example.test/eula");
        let consent = AgreementAcceptance {
            package_id: "VideoLAN.VLC".into(),
            version: "3.0.24".into(),
            accepted_at: 5,
        };
        // Every combination of the two checkboxes for a machine package with agreements.
        for (accepted, administrator) in [(false, false), (true, false), (false, true)] {
            let dialog = machine_review(terms, accepted, administrator);
            assert!(!dialog.stage.can_confirm(), "{accepted} {administrator}");
            assert!(install_request(&dialog, 5).is_none());
        }
        let request = install_request(&machine_review(terms, true, true), 5).unwrap();
        request.validate().unwrap();
        assert_eq!(request.scope, PackageScope::Machine);
        assert!(request.approves_administrator() && request.accepts_agreements());
        assert_eq!(request.administrator_approved, Some(consent.clone()));
        // Without agreements, the administrator checkbox alone gates the request.
        assert!(install_request(&machine_review(None, false, false), 5).is_none());
        let request = install_request(&machine_review(None, false, true), 5).unwrap();
        request.validate().unwrap();
        assert!(request.agreements_accepted.is_none());
        assert_eq!(request.administrator_approved, Some(consent));
        // A user-scope package never records administrator consent, even if ticked.
        let user = dialog(InstallStage::Review {
            details: Box::new(details(None)),
            accepted: false,
            administrator: true,
        });
        let request = install_request(&user, 5).unwrap();
        request.validate().unwrap();
        assert_eq!(request.scope, PackageScope::User);
        assert!(request.administrator_approved.is_none());
        // Fresh details always start with both boxes unticked.
        let stage = InstallStage::Fetching
            .apply(InstallEvent::Details(Ok(Box::new(machine_details(None)))));
        assert!(matches!(
            stage,
            InstallStage::Review {
                accepted: false,
                administrator: false,
                ..
            }
        ));
        assert!(!stage.can_confirm());
    }

    #[test]
    fn dialog_advances_only_through_reviewed_states() {
        let stage = InstallStage::Fetching.apply(InstallEvent::Queued(Ok(())));
        assert_eq!(stage, InstallStage::Fetching, "stale submit result ignored");
        let stage = stage.apply(InstallEvent::Details(Ok(Box::new(details(None)))));
        assert!(matches!(
            stage,
            InstallStage::Review {
                accepted: false,
                ..
            }
        ));
        assert!(stage.can_confirm());
        assert_eq!(
            InstallStage::Fetching.apply(InstallEvent::Details(Err("No".into()))),
            InstallStage::Failed("No".into())
        );
        assert_eq!(
            InstallStage::Submitting.apply(InstallEvent::Queued(Ok(()))),
            InstallStage::Queued
        );
        assert!(!InstallStage::Submitting.can_confirm());
        assert!(install_request(&dialog(InstallStage::Fetching), 5).is_none());
    }

    #[test]
    fn agreement_consent_is_explicit_and_recorded_per_package_version() {
        let terms = Some("EULA https://example.test/eula");
        let unticked = review(terms, false);
        assert!(!unticked.stage.can_confirm());
        assert!(install_request(&unticked, 5).is_none());
        let request = install_request(&review(terms, true), 5).unwrap();
        request.validate().unwrap();
        assert!(request.accepts_agreements());
        assert_eq!(
            request.agreements_accepted,
            Some(AgreementAcceptance {
                package_id: "VideoLAN.VLC".into(),
                version: "3.0.24".into(),
                accepted_at: 5
            })
        );
        assert_eq!(request.terms, details(terms).terms());
        // Without listed agreements nothing is recorded, so no acceptance flag is passed.
        let plain = install_request(&review(None, false), 5).unwrap();
        assert!(plain.agreements_accepted.is_none());
        // Details for another package never produce a request.
        let mut other = dialog(InstallStage::Review {
            details: Box::new(details(None)),
            accepted: true,
            administrator: false,
        });
        if let InstallStage::Review { details, .. } = &mut other.stage {
            details.id = "Evil.VLC".into();
        }
        assert!(install_request(&other, 5).is_none());
    }

    #[test]
    fn dialog_renders_every_stage_and_stays_open_without_input() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply(&ctx, false);
        egui_extras::install_image_loaders(&ctx);
        // 720 is a compact window; 1400 fits every Review row without scrolling.
        for (reduced, height) in [(false, 1400.0), (true, 1400.0), (false, 720.0)] {
            for stage in [
                InstallStage::Fetching,
                InstallStage::Review {
                    details: Box::new(details(Some("EULA https://example.test/eula"))),
                    accepted: false,
                    administrator: false,
                },
                InstallStage::Review {
                    details: Box::new(machine_details(Some("EULA https://example.test/eula"))),
                    accepted: false,
                    administrator: false,
                },
                InstallStage::Submitting,
                InstallStage::Queued,
                InstallStage::Failed("Fixture failure".into()),
            ] {
                let mut app = KitlaneApp::default();
                app.settings.reduced_motion = reduced;
                app.installs.dialog = Some(dialog(stage.clone()));
                // Modal areas and scroll regions settle over several frames.
                let mut output = Default::default();
                for frame in 0..8 {
                    let input = egui::RawInput {
                        time: Some(f64::from(frame)),
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1000.0, height),
                        )),
                        ..Default::default()
                    };
                    let mut frame_output: egui::FullOutput =
                        ctx.run_ui(input, |ui| app.install_dialog(ui.ctx()));
                    frame_output.textures_delta.clear();
                    output = frame_output;
                }
                let output: egui::FullOutput = output;
                let drawn = |needle: &str| {
                    output.shapes.iter().any(|clipped| {
                        matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text().contains(needle))
                    })
                };
                assert!(
                    drawn("community-maintained"),
                    "third-party note always shown"
                );
                if let InstallStage::Review { details, .. } = &stage {
                    let machine = details.requires_administrator();
                    // The machine-wide warning and its checkbox come first, so they are
                    // visible without scrolling even in a compact window.
                    for needle in [
                        "machine-wide",
                        "all users of this computer",
                        "Windows will ask for administrator approval",
                        ADMINISTRATOR_CONSENT,
                    ] {
                        assert_eq!(drawn(needle), machine, "{needle} at {height}");
                    }
                    if height > 1000.0 {
                        assert!(drawn("I accept these agreements for VideoLAN.VLC 3.0.24"));
                        assert!(drawn("https://example.test/eula"));
                        assert_eq!(drawn("Machine-wide (all users)"), machine);
                        assert_eq!(drawn("Installs for your user only"), !machine);
                    }
                }
                let open = app.installs.dialog.as_ref().expect("dialog stays open");
                assert_eq!(open.stage, stage, "no input never advances the dialog");
            }
        }
    }

    #[test]
    fn job_status_blocks_repeat_attempts_until_reviewed() {
        let job = |status| MaintenanceJob {
            id: kitlane_core::new_device_id(),
            kind: JobKind::ProgramInstall,
            status,
            app_id: None,
            winget_id: None,
            display_name: "VLC".into(),
            old_version: None,
            new_version: None,
            provenance: "Fixture".into(),
            outcome: "Fixture".into(),
            created_at: 1,
            updated_at: 1,
            pid: None,
            automatic: false,
            install: install_request(&review(None, false), 1),
        };
        let jobs = vec![job(JobStatus::Failed), job(JobStatus::Indeterminate)];
        let latest = latest_install(&jobs, "vlc");
        assert_eq!(latest.map(|j| j.status), Some(JobStatus::Indeterminate));
        assert!(install_blocked(latest));
        assert!(install_status(latest.unwrap()).contains("Settings"));
        assert!(!install_blocked(Some(&jobs[0])));
        assert!(install_blocked(Some(&job(JobStatus::Running))));
        assert!(latest_install(&jobs, "other").is_none());
    }
}
