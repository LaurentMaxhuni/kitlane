//! Claude-powered features: AI cross-OS matching and the Assistant page.
//!
//! Network calls run on worker threads and notify the UI with a repaint; the
//! UI never polls or animates while idle. Nothing here installs software:
//! proposals hand off to the Devices page through [`ProposalFocus`].
use std::{
    collections::BTreeMap,
    path::PathBuf,
    sync::{Arc, OnceLock, mpsc},
};

use super::view::{caption, card, primary};
use super::*;
use crate::claude_client::{self, Error as ClaudeError, ToolResult, Transport, Usage};
use crate::theme::{self, Palette};
use egui::{RichText, Stroke};
use kitlane_core::{
    ai_match::{
        self, Decision, MatchDecision, MatchRequest, MatchStore, MatchSubject, MatchVerdict,
    },
    assistant::{Context, Proposal, ProposalFocus},
    model::InstalledApp,
};
use serde_json::Value;
use zeroize::Zeroizing;

const MAX_MESSAGE_CHARS: usize = 2_000;

/// Bundled catalog, parsed once for UI-thread lookups.
pub(super) fn catalog() -> Option<&'static Catalog> {
    static CATALOG: OnceLock<Option<Catalog>> = OnceLock::new();
    CATALOG.get_or_init(|| Catalog::bundled().ok()).as_ref()
}

type MatchKey = (String, String);

enum ClaudeCommand {
    SaveKey(Zeroizing<String>),
    ForgetKey,
    CheckKey,
    Match(MatchSubject),
    Decide(MatchDecision),
    Forget(MatchKey),
    Chat {
        generation: u64,
        context: Box<Context>,
        history: Vec<Value>,
        text: String,
    },
}

pub(super) struct ChatReply {
    history: Vec<Value>,
    text: String,
    proposals: Vec<Proposal>,
    usage: Usage,
}

enum ClaudeEvent {
    Configured(Result<bool, String>),
    Checked(Result<(), String>),
    Store(Result<MatchStore, String>),
    Match(MatchKey, Result<MatchVerdict, String>),
    Chat(u64, Result<ChatReply, String>),
}

struct ClaudeWorker {
    commands: Option<mpsc::SyncSender<ClaudeCommand>>,
    events: mpsc::Receiver<ClaudeEvent>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ClaudeWorker {
    fn drop(&mut self) {
        self.commands.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn store_path() -> Result<PathBuf, String> {
    Ok(crate::maintenance_agent::state_dir()?.join(ai_match::STORE_FILE))
}

impl ClaudeWorker {
    fn start(ctx: egui::Context) -> Self {
        let (commands, receiver) = mpsc::sync_channel::<ClaudeCommand>(8);
        let (sender, events) = mpsc::channel();
        let handle = std::thread::spawn(move || {
            let client = claude_client::Client::new().map(Arc::new);
            let notify = |event| {
                let _ = sender.send(event);
                ctx.request_repaint();
            };
            let status = |client: &Result<Arc<claude_client::Client>, ClaudeError>| {
                ClaudeEvent::Configured(
                    client
                        .as_ref()
                        .map_err(ToString::to_string)
                        .and_then(|c| c.configured().map_err(|e| e.to_string())),
                )
            };
            notify(status(&client));
            notify(ClaudeEvent::Store(
                store_path().and_then(|p| MatchStore::load(&p)),
            ));
            while let Ok(command) = receiver.recv() {
                match command {
                    ClaudeCommand::SaveKey(key) => {
                        if let Err(e) = client
                            .as_ref()
                            .map_err(|e| *e)
                            .and_then(|c| c.save_key(key))
                        {
                            notify(ClaudeEvent::Configured(Err(e.to_string())));
                        }
                        notify(status(&client));
                    }
                    ClaudeCommand::ForgetKey => {
                        if let Err(e) = client.as_ref().map_err(|e| *e).and_then(|c| c.clear_key())
                        {
                            notify(ClaudeEvent::Configured(Err(e.to_string())));
                        }
                        notify(status(&client));
                    }
                    ClaudeCommand::Decide(decision) => {
                        let result = store_path().and_then(|path| {
                            let mut store = MatchStore::load(&path)?;
                            store.record(decision)?;
                            store.save(&path)?;
                            Ok(store)
                        });
                        notify(ClaudeEvent::Store(result.or_else(|error| {
                            // Report the failure, then resynchronize with what is on disk.
                            let _ = sender.send(ClaudeEvent::Store(Err(error)));
                            store_path().and_then(|p| MatchStore::load(&p))
                        })));
                    }
                    ClaudeCommand::Forget((device, app)) => {
                        let result = store_path().and_then(|path| {
                            let mut store = MatchStore::load(&path)?;
                            store.forget(&device, &app);
                            store.save(&path)?;
                            Ok(store)
                        });
                        notify(ClaudeEvent::Store(result));
                    }
                    network => {
                        let client = client.as_ref().map(Arc::clone).map_err(|e| e.to_string());
                        let sender = sender.clone();
                        let ctx = ctx.clone();
                        // Network work never blocks key or decision commands.
                        std::thread::spawn(move || {
                            let event = run_network(client, network);
                            let _ = sender.send(event);
                            ctx.request_repaint();
                        });
                    }
                }
            }
        });
        Self {
            commands: Some(commands),
            events,
            handle: Some(handle),
        }
    }
}

fn run_network(
    client: Result<Arc<claude_client::Client>, String>,
    command: ClaudeCommand,
) -> ClaudeEvent {
    match command {
        ClaudeCommand::CheckKey => {
            ClaudeEvent::Checked(client.and_then(|c| c.check_key().map_err(|e| e.to_string())))
        }
        ClaudeCommand::Match(subject) => {
            let key = (subject.device_id.clone(), subject.app_id.clone());
            ClaudeEvent::Match(
                key,
                client.and_then(|c| {
                    let transport = c.transport().map_err(|e| e.to_string())?;
                    find_match(&transport, subject)
                }),
            )
        }
        ClaudeCommand::Chat {
            generation,
            context,
            history,
            text,
        } => ClaudeEvent::Chat(
            generation,
            client.and_then(|c| {
                let transport = c.transport().map_err(|e| e.to_string())?;
                chat(&transport, &context, history, &text).map_err(|e| e.to_string())
            }),
        ),
        _ => unreachable!("only network commands reach run_network"),
    }
}

/// Local retrieval first; no request is made when nothing could match.
fn find_match(transport: &dyn Transport, subject: MatchSubject) -> Result<MatchVerdict, String> {
    let catalog = catalog().ok_or("The bundled catalog is unavailable.")?;
    let request = match MatchRequest::prepare(catalog, subject) {
        Ok(request) => request,
        Err(error) => return Ok(MatchVerdict::Abstained(error.to_string())),
    };
    let mut usage = Usage::default();
    match claude_client::choose_match(transport, catalog, &request, &mut usage) {
        Err(ClaudeError::Refused) => Ok(MatchVerdict::Abstained(ClaudeError::Refused.to_string())),
        other => other.map_err(|e| e.to_string()),
    }
}

/// One assistant turn with read-only local tools. Proposals are validated by code.
pub(super) fn chat(
    transport: &dyn Transport,
    context: &Context,
    mut history: Vec<Value>,
    text: &str,
) -> Result<ChatReply, ClaudeError> {
    let catalog = catalog().ok_or(ClaudeError::InvalidResponse)?;
    let mut proposals = Vec::new();
    let mut usage = Usage::default();
    let text = claude_client::run_turn(
        transport,
        kitlane_core::assistant::SYSTEM_PROMPT,
        &kitlane_core::assistant::tools(),
        &mut history,
        text,
        &mut usage,
        |name, input| {
            let out = context.execute(catalog, name, input);
            if let Some(proposal) = out.proposal
                && !proposals.contains(&proposal)
            {
                proposals.push(proposal);
            }
            ToolResult {
                content: out.content.to_string(),
                is_error: out.is_error,
            }
        },
    )?;
    Ok(ChatReply {
        history,
        text,
        proposals,
        usage,
    })
}

enum MatchState {
    Busy,
    Done(Result<MatchVerdict, String>),
}

struct Line {
    user: bool,
    text: String,
    proposals: Vec<Proposal>,
}

#[derive(Default)]
struct Chat {
    consent: bool,
    history: Vec<Value>,
    lines: Vec<Line>,
    busy: bool,
    generation: u64,
    usage: Usage,
    input: String,
    error: Option<String>,
    preview: Option<(String, String)>,
}

#[derive(Default)]
pub(super) struct ClaudeUi {
    worker: Option<ClaudeWorker>,
    /// `None` until the worker reports; `Some(false)` means no usable key.
    pub(super) configured: Option<bool>,
    key_input: String,
    message: Option<String>,
    checking: bool,
    pub(super) open_key_settings: bool,
    pub(super) store: MatchStore,
    matches: BTreeMap<MatchKey, MatchState>,
    match_target: Option<Platform>,
    chat: Chat,
    /// Set by optimistic store edits so the next poll rebuilds plans.
    dirty: bool,
}

impl Drop for ClaudeUi {
    fn drop(&mut self) {
        self.key_input.zeroize();
    }
}

impl ClaudeUi {
    pub(super) fn start(ctx: egui::Context) -> Self {
        let mut ui = Self::default();
        ui.worker = Some(ClaudeWorker::start(ctx));
        ui
    }

    fn send(&mut self, command: ClaudeCommand) -> bool {
        let sent = self
            .worker
            .as_ref()
            .and_then(|w| w.commands.as_ref())
            .is_some_and(|commands| commands.try_send(command).is_ok());
        if !sent {
            self.message = Some("Claude worker unavailable or busy. Try again.".into());
        }
        sent
    }

    /// Drains worker events. Returns true when saved match decisions changed.
    pub(super) fn poll(&mut self) -> bool {
        let mut store_changed = false;
        while let Some(event) = self.worker.as_ref().and_then(|w| w.events.try_recv().ok()) {
            match event {
                ClaudeEvent::Configured(Ok(configured)) => self.configured = Some(configured),
                ClaudeEvent::Configured(Err(error)) => self.message = Some(error),
                ClaudeEvent::Checked(result) => {
                    self.checking = false;
                    self.message = Some(match result {
                        Ok(()) => "Anthropic accepted the API key.".into(),
                        Err(error) => error,
                    });
                }
                ClaudeEvent::Store(Ok(store)) => {
                    store_changed |= store != self.store;
                    self.store = store;
                }
                ClaudeEvent::Store(Err(error)) => self.message = Some(error),
                ClaudeEvent::Match(key, result) => {
                    if self.matches.contains_key(&key) {
                        self.matches.insert(key, MatchState::Done(result));
                    }
                }
                ClaudeEvent::Chat(generation, result) => {
                    if generation != self.chat.generation {
                        continue; // Cleared or signed out while the request ran.
                    }
                    self.chat.busy = false;
                    match result {
                        Ok(reply) => {
                            self.chat.history = reply.history;
                            self.chat.usage.add(reply.usage);
                            self.chat.lines.push(Line {
                                user: false,
                                text: reply.text,
                                proposals: reply.proposals,
                            });
                        }
                        Err(error) => {
                            // The unanswered question is kept visible but not in history.
                            self.chat.error = Some(error);
                        }
                    }
                }
            }
        }
        std::mem::take(&mut self.dirty) || store_changed
    }

    fn clear_chat(&mut self) {
        let consent = self.chat.consent;
        let generation = self.chat.generation + 1;
        self.chat = Chat {
            consent,
            generation,
            ..Chat::default()
        };
    }

    /// Sign-out resets consent and drops conversation state, like sync consent.
    pub(super) fn sign_out(&mut self) {
        self.clear_chat();
        self.chat.consent = false;
        self.matches.clear();
    }

    /// Sends one message only with consent, a key, and no request in flight.
    fn send_chat(&mut self, context: Context) -> bool {
        let text = self.chat.input.trim().to_owned();
        if !self.chat.consent || self.chat.busy || text.is_empty() || self.configured != Some(true)
        {
            return false;
        }
        let text: String = text.chars().take(MAX_MESSAGE_CHARS).collect();
        let command = ClaudeCommand::Chat {
            generation: self.chat.generation,
            context: Box::new(context),
            history: self.chat.history.clone(),
            text: text.clone(),
        };
        if !self.send(command) {
            return false;
        }
        self.chat.input.clear();
        self.chat.error = None;
        self.chat.busy = true;
        self.chat.lines.push(Line {
            user: true,
            text,
            proposals: Vec::new(),
        });
        true
    }

    fn decide(&mut self, subject: &MatchSubject, found: &ai_match::AiMatch, decision: Decision) {
        let record = MatchDecision {
            device_id: subject.device_id.clone(),
            app_id: subject.app_id.clone(),
            app_name: subject.name.clone(),
            product_id: found.product_id.clone(),
            decision,
            confidence: found.confidence,
            rationale: found.rationale.clone(),
            model: found.model.clone(),
            decided_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs()),
        };
        if self.send(ClaudeCommand::Decide(record.clone())) {
            // Optimistic; the worker's saved store replaces this copy.
            self.dirty |= self.store.record(record).is_ok();
            self.matches
                .remove(&(subject.device_id.clone(), subject.app_id.clone()));
        }
    }
}

fn markdown_lite(ui: &mut egui::Ui, text: &str) {
    for line in text.lines() {
        let line = line.replace("**", "");
        let trimmed = line.trim_start();
        let shown = match trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            Some(rest) => format!("  •  {rest}"),
            None => match trimmed.strip_prefix('#') {
                Some(rest) => {
                    ui.label(
                        RichText::new(rest.trim_start_matches('#').trim())
                            .family(crate::theme::semibold()),
                    );
                    continue;
                }
                None => line.clone(),
            },
        };
        ui.add(egui::Label::new(shown).wrap());
    }
}

fn proposal_card(ui: &mut egui::Ui, proposal: &Proposal, p: &Palette) -> Option<ProposalFocus> {
    let mut open = None;
    egui::Frame::new()
        .fill(p.surface_raised)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(10)
        .inner_margin(14)
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            caption(ui, "Install proposal, nothing installed yet", p);
            ui.label(RichText::new(&proposal.product_name).family(crate::theme::semibold()));
            ui.add(
                egui::Label::new(format!(
                    "{} package {} for {}",
                    proposal.install.manager.label(),
                    proposal.install.id,
                    proposal.target_device_name
                ))
                .wrap(),
            );
            if proposal.ai_suggested {
                ui.label(RichText::new(ai_match::LABEL).color(p.warning_text).size(12.0));
            }
            match &proposal.focus {
                Some(focus) => {
                    if ui.button("Open in Devices").clicked() {
                        open = Some(focus.clone());
                    }
                }
                None if !proposal.target_is_local => caption(
                    ui,
                    "Kitlane installs only on the computer it runs on. Open Kitlane on that device to review this.",
                    p,
                ),
                None => caption(ui, "No shared device has this app, so there is no Devices proposal to review.", p),
            }
        });
    open
}

/// The "Find a match with AI" control for one app the catalog cannot identify.
pub(super) fn match_control(
    ui: &mut egui::Ui,
    claude: &mut ClaudeUi,
    subject: MatchSubject,
    p: &Palette,
) {
    let key = (subject.device_id.clone(), subject.app_id.clone());
    let app_view = InstalledApp {
        id: subject.app_id.clone(),
        name: subject.name.clone(),
        publisher: None,
        version: None,
        scope: kitlane_core::model::InstallScope::Unknown,
        source: kitlane_core::model::InventorySource::Manual,
        native_id: None,
        origin: None,
    };
    if let Some(decision) = claude
        .store
        .decision(&subject.device_id, &app_view)
        .cloned()
    {
        let name = catalog()
            .and_then(|c| c.product(&decision.product_id))
            .map_or(decision.product_id.clone(), |product| product.name);
        ui.horizontal_wrapped(|ui| {
            match decision.decision {
                Decision::Confirmed => {
                    ui.label(
                        RichText::new(ai_match::LABEL)
                            .color(p.warning_text)
                            .size(12.0),
                    );
                    ui.label(format!("· confirmed by you: {name}"));
                }
                Decision::Rejected => {
                    caption(
                        ui,
                        format!("You rejected the AI-suggested match {name}."),
                        p,
                    );
                }
            }
            if ui.small_button("Forget this decision").clicked()
                && claude.send(ClaudeCommand::Forget(key.clone()))
            {
                claude.store.forget(&key.0, &key.1);
                claude.dirty = true;
            }
        });
        return;
    }
    match claude.matches.get(&key) {
        None if claude.configured != Some(true) => {}
        None => {
            let ready = claude.worker.is_some();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(ready, egui::Button::new("Find a match with AI"))
                    .clicked()
                    && claude.send(ClaudeCommand::Match(subject.clone()))
                {
                    claude.matches.insert(key.clone(), MatchState::Busy);
                }
            });
            caption(
                ui,
                format!(
                    "Sends Anthropic this app's name, publisher and version, {} as its OS, {} as the target and up to 20 catalog candidates. No paths, identifiers or other apps.",
                    subject.source.label(),
                    subject.target.label()
                ),
                p,
            );
        }
        Some(MatchState::Busy) => {
            ui.horizontal(|ui| {
                theme::activity(ui);
                ui.label("Asking Claude to compare catalog candidates…");
            });
        }
        Some(MatchState::Done(result)) => {
            let mut action = None;
            match result {
                Ok(MatchVerdict::Matched(found)) => {
                    egui::Frame::new()
                        .fill(p.surface_raised)
                        .stroke(Stroke::new(1.0, p.border))
                        .corner_radius(10)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.label(
                                RichText::new(ai_match::LABEL)
                                    .color(p.warning_text)
                                    .size(12.0),
                            );
                            ui.label(
                                RichText::new(&found.product_name).family(crate::theme::semibold()),
                            );
                            caption(
                                ui,
                                format!(
                                    "Confidence {:.0}% · {}",
                                    found.confidence * 100.0,
                                    found.model
                                ),
                                p,
                            );
                            ui.add(egui::Label::new(&found.rationale).wrap());
                            caption(
                                ui,
                                match &found.install {
                                    Some(t) => format!(
                                        "Catalog package for {}: {} {}",
                                        found.target.label(),
                                        t.manager.label(),
                                        t.id
                                    ),
                                    None => format!(
                                        "No single catalog package for {}.",
                                        found.target.label()
                                    ),
                                },
                                p,
                            );
                            caption(
                                ui,
                                "Not reviewed. Confirm only if this is the same software.",
                                p,
                            );
                            ui.horizontal_wrapped(|ui| {
                                if ui.button("Confirm match").clicked() {
                                    action = Some(Some((Decision::Confirmed, found.clone())));
                                }
                                if ui.button("Reject").clicked() {
                                    action = Some(Some((Decision::Rejected, found.clone())));
                                }
                            });
                        });
                }
                Ok(MatchVerdict::Abstained(reason)) => {
                    ui.horizontal_wrapped(|ui| {
                        caption(ui, reason, p);
                        if ui.small_button("Dismiss").clicked() {
                            action = Some(None);
                        }
                    });
                }
                Err(error) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.colored_label(p.danger_text, error);
                        if ui.small_button("Dismiss").clicked() {
                            action = Some(None);
                        }
                    });
                }
            }
            // Some(Some(..)) records a decision; Some(None) dismisses the result.
            match action {
                Some(Some((decision, found))) => claude.decide(&subject, &found, decision),
                Some(None) => {
                    claude.matches.remove(&key);
                }
                None => {}
            }
        }
    }
}

/// Extras for one Devices plan entry: AI label, or the match control for an
/// Unknown entry whose app can be identified unambiguously on its peer.
#[allow(clippy::too_many_arguments)]
pub(super) fn plan_entry_ai(
    ui: &mut egui::Ui,
    claude: &mut ClaudeUi,
    peers: &[InventorySnapshot],
    local: Option<&DeviceInfo>,
    peer_id: &str,
    plan: &PlanEntry,
    ai: bool,
    p: &Palette,
) {
    if ai {
        ui.label(
            RichText::new(ai_match::LABEL)
                .color(p.warning_text)
                .size(12.0),
        );
        return;
    }
    if plan.status != planner::PlanStatus::Unknown || plan.product_id.is_some() {
        return;
    }
    let (Some(local), Some(peer), Some(catalog)) = (
        local,
        peers.iter().find(|peer| peer.device.id == peer_id),
        catalog(),
    ) else {
        return;
    };
    match ai_match::unknown_entry_apps(catalog, peer, &plan.name).as_slice() {
        [app] => {
            let subject = MatchSubject::new(peer_id, peer.device.platform, app, local.platform);
            ui.push_id(("ai-match", peer_id, &app.id), |ui| {
                match_control(ui, claude, subject, p)
            });
        }
        [] => {}
        _ if claude.configured != Some(true) => {}
        _ => caption(
            ui,
            "Several apps on that device share this name, so AI matching is unavailable.",
            p,
        ),
    }
}

impl KitlaneApp {
    /// Navigation hook: show the matching install proposal on the Devices page.
    pub(super) fn open_proposal(&mut self, focus: ProposalFocus) {
        self.page = Page::Devices;
        self.proposal_focus = Some(focus);
        self.proposal_scrolled = false;
    }

    /// Library details control for a local app the catalog cannot identify.
    /// Fixture for the preview tool: a consented chat with one install proposal.
    #[cfg(debug_assertions)]
    pub(super) fn preview_chat(&mut self) {
        self.claude.chat.consent = true;
        self.claude.chat.lines = vec![
            Line {
                user: true,
                text: "Which apps from my laptop can I install here?".into(),
                proposals: vec![],
            },
            Line {
                user: false,
                text:
                    "VLC media player is available for Windows. Review it before anything installs."
                        .into(),
                proposals: vec![Proposal {
                    product_id: "vlc-media-player".into(),
                    product_name: "VLC media player".into(),
                    target_device_name: "Studio workstation".into(),
                    target_is_local: true,
                    install: kitlane_core::catalog::InstallTarget {
                        manager: kitlane_core::catalog::PackageManager::Winget,
                        id: "VideoLAN.VLC".into(),
                        url: "https://winget.run/pkg/VideoLAN/VLC".into(),
                    },
                    focus: None,
                    ai_suggested: true,
                }],
            },
        ];
    }

    pub(super) fn library_ai_match(&mut self, ui: &mut egui::Ui, app: &InstalledApp) {
        let Some(device) = self.device.clone() else {
            return;
        };
        let index = self
            .snapshot
            .as_ref()
            .and_then(|s| s.apps.iter().position(|a| a.id == app.id));
        if index
            .and_then(|i| self.matches.get(i))
            .is_none_or(|m| matches!(m, MatchOutcome::Matched(_)))
        {
            return;
        }
        // Without a key only an earlier decision is worth showing.
        if self.claude.configured != Some(true)
            && self.claude.store.decision(&device.id, app).is_none()
        {
            return;
        }
        let p = theme::palette(self.dark);
        let default_target = self
            .peers
            .iter()
            .map(|peer| peer.device.platform)
            .find(|platform| *platform != device.platform)
            .unwrap_or(device.platform);
        let mut target = self.claude.match_target.unwrap_or(default_target);
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);
        ui.scope(|ui| {
            ui.set_min_width(ui.available_width());
            ui.label(
                egui::RichText::new("Identify this app")
                    .size(15.0)
                    .family(theme::semibold()),
            );
            caption(ui, "The catalog has no match for this app. Claude can compare it with catalog products; you decide whether the suggestion is right.", p);
            let busy = self.claude.matches.contains_key(&(device.id.clone(), app.id.clone()));
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.label("Counterpart for");
                    egui::ComboBox::from_id_salt(("ai-match-target", &app.id))
                        .selected_text(target.label())
                        .show_ui(ui, |ui| {
                            for candidate in [Platform::Windows, Platform::Macos, Platform::Linux] {
                                ui.selectable_value(&mut target, candidate, candidate.label());
                            }
                        });
                });
            });
            self.claude.match_target = Some(target);
            let subject = MatchSubject::new(&device.id, device.platform, app, target);
            match_control(ui, &mut self.claude, subject, p);
        });
    }

    pub(super) fn claude_settings(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        if std::mem::take(&mut self.claude.open_key_settings) {
            ui.scroll_to_cursor_animation(
                Some(egui::Align::Min),
                egui::style::ScrollAnimation::none(),
            );
        }
        super::view::section(ui, "Claude (Anthropic)", p, |ui| {
            caption(
                ui,
                "Powers AI-suggested matches for unknown apps and the Assistant. Requests run only when you ask.",
                p,
            );
            ui.label(match self.claude.configured {
                Some(true) => "API key available",
                Some(false) => "Add your Anthropic API key to enable Claude features",
                None => "Checking credential storage…",
            });
            let label = ui.label("Anthropic API key");
            theme::input(
                ui,
                &mut self.claude.key_input,
                "Enter your API key",
                true,
                512,
            )
            .labelled_by(label.id);
            let ready = self.claude.worker.is_some();
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        ready && !self.claude.key_input.trim().is_empty(),
                        egui::Button::new("Save key securely"),
                    )
                    .clicked()
                {
                    let key = Zeroizing::new(std::mem::take(&mut self.claude.key_input));
                    self.claude.message = None;
                    self.claude.send(ClaudeCommand::SaveKey(key));
                }
                if ui
                    .add_enabled(
                        ready && self.claude.configured == Some(true) && !self.claude.checking,
                        egui::Button::new("Check key"),
                    )
                    .clicked()
                    && self.claude.send(ClaudeCommand::CheckKey)
                {
                    self.claude.checking = true;
                    self.claude.message = None;
                }
                if ui
                    .add_enabled(ready, egui::Button::new("Forget saved key"))
                    .clicked()
                {
                    self.claude.message = None;
                    self.claude.send(ClaudeCommand::ForgetKey);
                }
                if self.claude.checking {
                    theme::activity(ui);
                }
            });
            caption(
                ui,
                "Saved keys stay in your operating system's credential store and take precedence over ANTHROPIC_API_KEY. Forget removes only the saved key. Check key contacts Anthropic without using tokens.",
                p,
            );
            if let Some(message) = &self.claude.message {
                caption(ui, message, p);
            }
        });
    }

    fn assistant_context(&self) -> Option<Context> {
        Some(Context {
            local: self.snapshot.clone()?,
            peers: self.peers.clone(),
            matches: self.claude.store.clone(),
        })
    }

    pub(super) fn assistant_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        ui.heading("Assistant");
        caption(
            ui,
            "Ask Claude about apps across your devices. It reads your inventory and can suggest installs.",
            p,
        );
        ui.add_space(8.0);
        if self.claude.configured != Some(true) {
            card(p).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(
                    RichText::new("Connect Claude")
                        .size(18.0)
                        .family(crate::theme::semibold()),
                );
                caption(
                    ui,
                    "Your Anthropic API key stays in your operating system’s credential store.",
                    p,
                );
                let configure = ui.add(primary("Open Claude settings", p, true));
                theme::feedback(ui, &configure);
                if configure.clicked() {
                    self.claude.open_key_settings = true;
                    self.page = Page::Settings;
                }
            });
            return;
        }
        let Some(context) = self.assistant_context() else {
            card(p).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label("Scan your library first so the Assistant has something to read.");
            });
            return;
        };
        if !self.claude.chat.consent {
            self.consent_card(ui, &context, p);
            return;
        }
        let mut open = None;
        card(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            if self.claude.chat.lines.is_empty() {
                caption(ui, "Try “Set up this computer like my PC” or “What dev tools am I missing on this laptop?”", p);
            }
            for line in &self.claude.chat.lines {
                ui.add_space(8.0);
                caption(ui, if line.user { "You" } else { "Claude" }, p);
                if line.user {
                    ui.add(egui::Label::new(RichText::new(&line.text).family(crate::theme::semibold())).wrap());
                } else {
                    markdown_lite(ui, &line.text);
                }
                for proposal in &line.proposals {
                    ui.add_space(6.0);
                    ui.push_id(("proposal", &proposal.product_id, &proposal.target_device_name), |ui| {
                        if let Some(focus) = proposal_card(ui, proposal, p) {
                            open = Some(focus);
                        }
                    });
                }
            }
            if self.claude.chat.busy {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    theme::activity(ui);
                    ui.label("Claude is reading your inventory…");
                });
            }
            if let Some(error) = &self.claude.chat.error {
                ui.add_space(8.0);
                ui.colored_label(p.danger_text, error);
            }
        });
        ui.add_space(12.0);
        let response = ui.add(
            egui::TextEdit::multiline(&mut self.claude.chat.input)
                .hint_text("Ask about your apps and devices")
                .margin(egui::Margin::symmetric(12, 9))
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .char_limit(MAX_MESSAGE_CHARS),
        );
        let submit = response.has_focus()
            && ui.input(|i| i.key_pressed(egui::Key::Enter) && i.modifiers.command);
        ui.horizontal_wrapped(|ui| {
            let enabled = !self.claude.chat.busy && !self.claude.chat.input.trim().is_empty();
            if (ui
                .add_enabled(enabled, primary("Send", p, enabled))
                .clicked()
                || submit)
                && enabled
            {
                self.claude.send_chat(context);
            }
            if ui
                .add_enabled(
                    !self.claude.chat.lines.is_empty() || self.claude.chat.busy,
                    egui::Button::new("Clear"),
                )
                .clicked()
            {
                self.claude.clear_chat();
            }
        });
        let usage = self.claude.chat.usage;
        if usage != Usage::default() {
            caption(
                ui,
                format!(
                    "Session usage: {} input tokens ({} from cache) · {} output tokens",
                    usage.input_tokens
                        + usage.cache_read_input_tokens
                        + usage.cache_creation_input_tokens,
                    usage.cache_read_input_tokens,
                    usage.output_tokens
                ),
                p,
            );
        }
        caption(
            ui,
            "Conversation stays in memory and is cleared on sign-out. Proposals never install anything.",
            p,
        );
        if let Some(focus) = open {
            self.open_proposal(focus);
        }
    }

    fn consent_card(&mut self, ui: &mut egui::Ui, context: &Context, p: &Palette) {
        card(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Before you start").size(18.0));
            ui.label("When Claude asks, Kitlane sends Anthropic:");
            let devices = std::iter::once(&context.local).chain(&context.peers);
            for snapshot in devices {
                ui.label(format!(
                    "  •  {} ({}): {} app names, publishers and versions",
                    snapshot.device.name,
                    snapshot.device.platform.label(),
                    snapshot.apps.len()
                ));
            }
            ui.label("  •  Catalog product ids and compatibility status, plus your messages");
            ui.add_space(6.0);
            ui.label("Never sent: install paths, registry keys, bundle or native ids, package origins, icons, app or device identifiers, or account details.");
            let key = format!(
                "{}:{}:{}",
                context.local.scanned_at_unix_secs,
                context.peers.len(),
                context.peers.iter().map(|s| s.apps.len()).sum::<usize>()
            );
            egui::CollapsingHeader::new("Preview the exact data Claude can request").show(ui, |ui| {
                if self.claude.chat.preview.as_ref().is_none_or(|(k, _)| *k != key) {
                    let text = serde_json::to_string_pretty(&context.consent_preview()).unwrap_or_default();
                    self.claude.chat.preview = Some((key.clone(), text));
                }
                egui::ScrollArea::vertical()
                    .animated(!self.settings.reduced_motion)
                    .max_height(240.0)
                    .show(ui, |ui| {
                        if let Some((_, text)) = &self.claude.chat.preview {
                            ui.add(egui::Label::new(RichText::new(text).monospace().size(11.0)).wrap());
                        }
                    });
            });
            ui.add_space(8.0);
            theme::toggle(ui, &mut self.claude.chat.consent, "Allow sending this to Anthropic for this session");
            caption(ui, "Consent lasts until you sign out. Requests run only when you send a message.", p);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::claude_client::tests::{Fake, reply, synthetic_context, tool_use};
    use serde_json::json;

    fn test_ui() -> (ClaudeUi, mpsc::Receiver<ClaudeCommand>) {
        let (commands, receiver) = mpsc::sync_channel(8);
        let (_events, events) = mpsc::channel();
        let mut ui = ClaudeUi::default();
        ui.worker = Some(ClaudeWorker {
            commands: Some(commands),
            events,
            handle: None,
        });
        ui.configured = Some(true);
        (ui, receiver)
    }

    fn workspace(dark: bool) -> KitlaneApp {
        use kitlane_core::model::{InstallScope, InventorySource};
        let device = |n: u128, name: &str, platform| DeviceInfo {
            id: format!("00000000-0000-0000-0000-{n:012x}"),
            name: name.into(),
            platform,
            architecture: "x86_64".into(),
        };
        let mut app = KitlaneApp {
            dark,
            account: Some(kitlane_account_client::Account {
                account_id: kitlane_core::new_device_id(),
                email: "test@example.com".into(),
                name: "Test".into(),
            }),
            device: Some(device(1, "Work Mac", Platform::Macos)),
            ..KitlaneApp::default()
        };
        let peer = InventorySnapshot {
            device: device(2, "Gaming PC", Platform::Windows),
            scanned_at_unix_secs: 1,
            apps: vec![InstalledApp {
                id: "mystery".into(),
                name: "Mystery Media Tool".into(),
                publisher: Some("Nobody".into()),
                version: Some("2.0".into()),
                scope: InstallScope::User,
                source: InventorySource::WindowsRegistry,
                native_id: None,
                origin: None,
            }],
            warnings: vec![],
        };
        app.paired_devices = vec![peer.device.clone()];
        app.peers = vec![peer];
        app.set_snapshot(InventorySnapshot {
            device: device(1, "Work Mac", Platform::Macos),
            scanned_at_unix_secs: 1,
            apps: vec![],
            warnings: vec![],
        });
        app
    }

    #[test]
    fn confirming_and_forgetting_a_match_rebuilds_the_devices_plan() {
        let ctx = egui::Context::default();
        let mut app = workspace(false);
        let (claude, commands) = test_ui();
        app.claude = claude;
        assert_eq!(app.plans.len(), 1);
        assert_eq!(app.plans[0].status, planner::PlanStatus::Unknown);
        let peer = app.peers[0].clone();
        let subject = MatchSubject::new(
            &peer.device.id,
            Platform::Windows,
            &peer.apps[0],
            Platform::Macos,
        );
        let found = ai_match::AiMatch {
            product_id: "vlc-media-player".into(),
            product_name: "VLC media player".into(),
            install: None,
            confidence: 0.9,
            rationale: "Same product.".into(),
            model: "claude-opus-5-5".into(),
            target: Platform::Macos,
        };
        app.claude.decide(&subject, &found, Decision::Confirmed);
        assert!(matches!(commands.try_recv(), Ok(ClaudeCommand::Decide(_))));
        app.receive_events(&ctx);
        assert_eq!(app.plans[0].status, planner::PlanStatus::ReviewRequired);
        assert_eq!(app.plans[0].install.as_ref().unwrap().id, "vlc");
        assert!(app.ai_plan_entries.contains(&0));
        // Forget through the same path the UI button uses.
        app.claude.store.forget(&subject.device_id, &subject.app_id);
        app.claude.dirty = true;
        app.receive_events(&ctx);
        assert_eq!(app.plans[0].status, planner::PlanStatus::Unknown);
        assert!(app.plans[0].install.is_none() && app.ai_plan_entries.is_empty());
    }

    #[test]
    fn assistant_page_renders_consent_and_chat_without_continuous_repaint() {
        for width in [480.0, 1440.0] {
            for dark in [false, true] {
                for consent in [false, true] {
                    let ctx = egui::Context::default();
                    crate::theme::install_fonts(&ctx);
                    crate::theme::apply(&ctx, dark);
                    egui_extras::install_image_loaders(&ctx);
                    let mut app = workspace(dark);
                    app.page = Page::Assistant;
                    app.claude = test_ui().0;
                    app.claude.chat.consent = consent;
                    if consent {
                        app.claude.chat.lines = vec![
                            Line {
                                user: true,
                                text: "Set up this Mac like my PC".into(),
                                proposals: vec![],
                            },
                            Line {
                                user: false,
                                text: "**Plan**
- VLC can be installed."
                                    .into(),
                                proposals: vec![Proposal {
                                    product_id: "vlc-media-player".into(),
                                    product_name: "VLC media player".into(),
                                    target_device_name: "Work Mac".into(),
                                    target_is_local: true,
                                    install: kitlane_core::catalog::InstallTarget {
                                        manager: kitlane_core::catalog::PackageManager::Homebrew,
                                        id: "vlc".into(),
                                        url: "https://formulae.brew.sh/cask/vlc".into(),
                                    },
                                    focus: None,
                                    ai_suggested: true,
                                }],
                            },
                        ];
                        app.claude.chat.usage.input_tokens = 10;
                    }
                    let mut idle = 0;
                    let mut texts = Vec::new();
                    for frame in 0..60 {
                        let mut output = ctx.run_ui(
                            egui::RawInput {
                                time: Some(f64::from(frame)),
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(width, 720.0),
                                )),
                                ..Default::default()
                            },
                            |ui| app.content(ui),
                        );
                        texts = output
                            .shapes
                            .iter()
                            .filter_map(|c| match &c.shape {
                                egui::Shape::Text(t) => Some(t.galley.text().to_owned()),
                                _ => None,
                            })
                            .collect();
                        output.textures_delta.clear();
                        if output.viewport_output[&egui::ViewportId::ROOT].repaint_delay
                            > std::time::Duration::ZERO
                        {
                            idle += 1;
                            if idle == 4 {
                                break;
                            }
                        } else {
                            idle = 0;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    assert_eq!(idle, 4, "Repaint causes: {:?}", ctx.repaint_causes());
                    // The proposal card renders after consent; the consent card before it.
                    let expected = if consent {
                        "Install proposal"
                    } else {
                        "Before you start"
                    };
                    assert!(
                        texts.iter().any(|t| t.contains(expected)),
                        "{expected} at {width}"
                    );
                }
            }
        }
    }

    #[test]
    fn open_proposal_navigates_to_devices_and_expands_the_source_device() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        crate::theme::apply(&ctx, false);
        egui_extras::install_image_loaders(&ctx);
        let mut app = KitlaneApp::preview(1, false, "reduced");
        app.page = Page::Assistant;
        let plan = app
            .plans
            .first()
            .cloned()
            .expect("preview has plan entries");
        app.open_proposal(ProposalFocus {
            peer_device_id: plan.source_devices[0].clone(),
            product_id: plan.product_id.clone().unwrap_or_default(),
        });
        assert!(app.page == Page::Devices);
        let mut visible = false;
        for time in 0..3 {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    time: Some(f64::from(time)),
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1200.0, 800.0),
                    )),
                    ..Default::default()
                },
                |ui| app.content(ui),
            );
            visible |= output.shapes.iter().any(|clipped| {
                matches!(&clipped.shape, egui::Shape::Text(text) if text.galley.text() == plan.name)
            });
            output.textures_delta.clear();
        }
        assert!(visible, "the focused device's plan list is expanded");
        assert!(
            app.proposal_scrolled,
            "focus applies once, then the user controls the header"
        );
    }

    #[test]
    fn chat_requires_consent_and_resets_on_sign_out() {
        let (mut ui, commands) = test_ui();
        ui.chat.input = "What am I missing?".into();
        assert!(
            !ui.send_chat(synthetic_context()),
            "no request before consent"
        );
        assert!(commands.try_recv().is_err());
        ui.chat.consent = true;
        ui.configured = Some(false);
        assert!(
            !ui.send_chat(synthetic_context()),
            "no request without a key"
        );
        ui.configured = Some(true);
        assert!(ui.send_chat(synthetic_context()));
        let Ok(ClaudeCommand::Chat { generation, .. }) = commands.try_recv() else {
            panic!("chat command")
        };
        assert!(ui.chat.busy);
        ui.chat.input = "again".into();
        assert!(!ui.send_chat(synthetic_context()), "one request at a time");
        ui.sign_out();
        assert!(!ui.chat.consent && ui.chat.lines.is_empty() && !ui.chat.busy);
        assert_ne!(ui.chat.generation, generation, "late replies are discarded");
    }

    #[test]
    fn assistant_turn_sends_no_private_fields_and_returns_validated_proposals() {
        let context = synthetic_context();
        let fake = Fake::new([
            reply(
                "tool_use",
                json!([
                    tool_use("a", "list_devices", json!({})),
                    tool_use("b", "list_apps", json!({"device": "peer-1"})),
                ]),
            ),
            reply(
                "tool_use",
                json!([
                    tool_use("c", "get_plan", json!({"target_device": "this-device"})),
                    tool_use(
                        "d",
                        "search_catalog",
                        json!({"query": "vlc", "platform": "macos"})
                    ),
                ]),
            ),
            reply(
                "tool_use",
                json!([
                    tool_use(
                        "e",
                        "propose_install",
                        json!({"product_id": "vlc-media-player", "target_device": "this-device"})
                    ),
                    tool_use(
                        "f",
                        "propose_install",
                        json!({"product_id": "made.up.package", "target_device": "this-device"})
                    ),
                ]),
            ),
            reply(
                "end_turn",
                json!([{"type": "text", "text": "- VLC can be installed."}]),
            ),
        ]);
        let reply = chat(&fake, &context, Vec::new(), "Set up this Mac like my PC").unwrap();
        assert_eq!(reply.proposals.len(), 1, "only the code-validated proposal");
        let proposal = &reply.proposals[0];
        assert_eq!(proposal.install.id, "vlc");
        assert_eq!(
            proposal.focus.as_ref().unwrap().peer_device_id,
            "00000000-0000-0000-0000-00000000beef"
        );
        let sent = fake.sent.borrow();
        assert_eq!(sent.len(), 4);
        for body in sent.iter() {
            let text = body.to_string();
            for sentinel in [
                "SENTINEL-APP-ID",
                "SENTINEL-NATIVE-ID",
                "SENTINEL-ORIGIN",
                "00000000beef",
                "000000000001",
            ] {
                assert!(!text.contains(sentinel), "{sentinel} leaked");
            }
            assert_eq!(
                body["system"][0]["text"],
                kitlane_core::assistant::SYSTEM_PROMPT
            );
        }
        let last = sent[3].to_string();
        assert!(last.contains("Gaming PC") && last.contains("Notepad++"));
        assert!(
            last.contains("\"is_error\":true"),
            "invalid proposal reported as a tool error"
        );
    }
}
