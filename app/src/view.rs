use super::*;
use crate::theme::{self, Icon, Palette};
use egui::{Color32, Frame, Margin, RichText, Stroke, Vec2};
use kitlane_core::{catalog::Availability, model::InventorySource};

pub(super) fn card(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(12)
        .inner_margin(20)
}

pub(super) fn caption(ui: &mut egui::Ui, text: impl Into<String>, p: &Palette) {
    ui.add(egui::Label::new(RichText::new(text).size(13.0).color(p.muted)).wrap());
}

/// One settings group: its name on the left and its controls on the right, stacked when narrow.
pub(super) fn section(
    ui: &mut egui::Ui,
    title: &str,
    p: &Palette,
    add: impl FnOnce(&mut egui::Ui),
) {
    const NAME_WIDTH: f32 = 184.0;
    ui.add_space(20.0);
    let line = egui::Rect::from_min_size(ui.cursor().min, Vec2::new(ui.available_width(), 1.0));
    ui.painter().rect_filled(line, 0, p.border);
    ui.add_space(21.0);
    let name = RichText::new(title).size(15.0).family(theme::semibold());
    if ui.available_width() < 620.0 {
        ui.label(name);
        ui.add_space(4.0);
        add(ui);
    } else {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                Vec2::new(NAME_WIDTH, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(NAME_WIDTH);
                    ui.add(egui::Label::new(name).wrap());
                },
            );
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                add(ui);
            });
        });
    }
}

/// Vertical page scroll with the scrollbar in the window gutter instead of over the content.
fn scroll_page<R>(
    ui: &mut egui::Ui,
    id: &str,
    animated: bool,
    margin: Margin,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    egui::ScrollArea::vertical()
        .animated(animated)
        .id_salt(id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            Frame::new().inner_margin(margin).show(ui, add).inner
        })
        .inner
}

/// Full-width button. `min_size` alone leaves the text on the left edge.
pub(super) fn wide(ui: &mut egui::Ui, enabled: bool, button: egui::Button<'_>) -> egui::Response {
    let size = Vec2::new(ui.available_width(), 40.0);
    ui.add_enabled_ui(enabled, |ui| ui.add_sized(size, button))
        .inner
}

/// Availability as a mark: check, cross or question mark, never colour alone.
pub(super) fn availability_mark(
    ui: &egui::Ui,
    center: egui::Pos2,
    availability: Availability,
    p: &Palette,
) {
    let area = |size| egui::Rect::from_center_size(center, Vec2::splat(size));
    match availability {
        Availability::Available => {
            theme::icon_image(Icon::Check, 18.0, p.success_text).paint_at(ui, area(18.0));
        }
        Availability::Unavailable => {
            theme::icon_image(Icon::Close, 14.0, p.muted).paint_at(ui, area(14.0));
        }
        Availability::Unknown => {
            ui.painter().text(
                center,
                egui::Align2::CENTER_CENTER,
                "?",
                egui::FontId::proportional(14.0),
                p.muted,
            );
        }
    }
}

pub(super) fn primary(text: &str, p: &Palette, enabled: bool) -> egui::Button<'static> {
    // Disabled buttons are dimmed as a whole by egui, so they still read as buttons.
    let _ = enabled;
    egui::Button::new(
        RichText::new(text.to_owned())
            .family(theme::semibold())
            .color(p.action_text),
    )
    .fill(p.action)
    .stroke(Stroke::NONE)
    .min_size(Vec2::new(0.0, 34.0))
}

pub(super) fn brand(ui: &mut egui::Ui, dark: bool) {
    ui.horizontal(|ui| {
        ui.add(
            egui::Image::from_bytes(
                "bytes://kitlane-app-icon",
                include_bytes!("../../design-system/assets/icons/app-icon-128.png"),
            )
            .fit_to_exact_size(Vec2::splat(22.0)),
        );
        let (uri, bytes): (&str, &[u8]) = if dark {
            (
                "bytes://kitlane-wordmark-dark",
                include_bytes!("../../design-system/assets/logos/kitlane-wordmark-reversed.png"),
            )
        } else {
            (
                "bytes://kitlane-wordmark-light",
                include_bytes!("../../design-system/assets/logos/kitlane-wordmark.png"),
            )
        };
        ui.add(egui::Image::from_bytes(uri, bytes).fit_to_exact_size(Vec2::new(78.0, 22.0)));
    });
}

struct AppTable<'a> {
    snapshot: &'a InventorySnapshot,
    rows: &'a [usize],
    matches: &'a [MatchOutcome],
    icons: &'a super::native_icons::Icons,
    selected: Option<&'a str>,
    /// This computer's system; its lane is tinted.
    local: Option<Platform>,
    height: f32,
    short: bool,
}

/// The app list, with one lane per operating system. Returns the selected app.
fn app_table(ui: &mut egui::Ui, table: AppTable<'_>, p: &Palette) -> Option<String> {
    const PLATFORMS: [Platform; 3] = [Platform::Windows, Platform::Macos, Platform::Linux];
    let mut selected = table.selected.map(str::to_owned);
    let narrow = ui.available_width() < 640.0;
    let (header_height, row_height) = if table.short {
        (26.0, 48.0)
    } else {
        (34.0, 54.0)
    };
    let line = Stroke::new(1.0, p.border);
    let lane = |ui: &egui::Ui, platform| {
        let cell = ui.max_rect();
        if table.local == Some(platform) {
            ui.painter()
                .rect_filled(cell, 0, p.info_text.gamma_multiply(0.07));
        }
        cell
    };
    let underline = |ui: &egui::Ui, cell: egui::Rect| {
        ui.painter()
            .hline(cell.x_range(), cell.bottom() - 0.5, line);
    };
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        // Give a needed scrollbar its own strip so it never covers the last lane.
        let body = table.rows.len() as f32 * row_height;
        let overflows = body > table.height - header_height;
        ui.spacing_mut().scroll.floating_allocated_width = if overflows { 10.0 } else { 0.0 };
        let mut builder = egui_extras::TableBuilder::new(ui)
            .id_salt(("library-table", narrow))
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(egui_extras::Column::remainder().clip(true));
        if !narrow {
            builder = builder.column(egui_extras::Column::exact(116.0).clip(true));
        }
        builder
            .columns(
                egui_extras::Column::exact(if narrow { 62.0 } else { 84.0 }).clip(true),
                3,
            )
            .max_scroll_height((table.height - header_height).max(80.0))
            .auto_shrink([false, false])
            .header(header_height, |mut row| {
                let names: &[&str] = if narrow {
                    &["App"]
                } else {
                    &["App", "Version"]
                };
                for name in names {
                    row.col(|ui| {
                        underline(ui, ui.max_rect());
                        ui.label(RichText::new(*name).size(12.0).color(p.muted));
                    });
                }
                for platform in PLATFORMS {
                    row.col(|ui| {
                        let cell = lane(ui, platform);
                        underline(ui, cell);
                        let local = table.local == Some(platform);
                        let text = RichText::new(platform.label()).size(12.0);
                        ui.put(
                            cell,
                            egui::Label::new(if local {
                                text.family(theme::semibold()).color(p.text)
                            } else {
                                text.color(p.muted)
                            }),
                        );
                    });
                }
            })
            .body(|body| {
                body.rows(row_height, table.rows.len(), |mut row| {
                    let index = table.rows[row.index()];
                    let app = &table.snapshot.apps[index];
                    let matched = table.matches.get(index);
                    row.set_selected(selected.as_deref() == Some(app.id.as_str()));
                    let mut toggle = false;
                    row.col(|ui| {
                        underline(ui, ui.max_rect());
                        ui.add_space(4.0);
                        logos::show(ui, app, matched, p, table.icons.get(&app.id));
                        ui.add_space(12.0);
                        toggle |= app_name(ui, app, p);
                    });
                    if !narrow {
                        row.col(|ui| {
                            underline(ui, ui.max_rect());
                            ui.set_max_width(ui.available_width() - 12.0);
                            let version = app.version.as_deref().unwrap_or("Unknown");
                            ui.add(
                                egui::Label::new(RichText::new(version).size(13.0).color(p.muted))
                                    .truncate()
                                    .selectable(false),
                            )
                            .on_hover_text(version);
                        });
                    }
                    for platform in PLATFORMS {
                        row.col(|ui| {
                            let cell = lane(ui, platform);
                            underline(ui, cell);
                            platform_mark(ui, cell, platform, matched, p);
                        });
                    }
                    toggle |= row.response().clicked();
                    if toggle {
                        selected = if selected.as_deref() == Some(app.id.as_str()) {
                            None
                        } else {
                            Some(app.id.clone())
                        };
                    }
                });
            });
    });
    selected
}

/// App name and publisher. Returns true when the name was activated.
fn app_name(ui: &mut egui::Ui, app: &kitlane_core::model::InstalledApp, p: &Palette) -> bool {
    let publisher = app.publisher.as_deref().unwrap_or("Publisher unknown");
    let source = match app.source {
        InventorySource::WindowsRegistry => publisher.to_owned(),
        InventorySource::MacosBundle => app
            .native_id
            .clone()
            .unwrap_or_else(|| "Unknown bundle ID".into()),
        InventorySource::Flatpak => format!(
            "Flatpak from {} (unverified)",
            app.origin.as_deref().unwrap_or("an unknown origin")
        ),
        InventorySource::WindowsMsix => format!("{publisher}, Microsoft Store"),
        InventorySource::Manual => format!("{publisher}, added manually"),
    };
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width() - 8.0, 38.0),
        egui::Layout::top_down(egui::Align::LEFT),
        |ui| {
            ui.spacing_mut().item_spacing.y = 1.0;
            ui.spacing_mut().interact_size.y = 0.0;
            let response = ui
                .add(
                    egui::Label::new(
                        RichText::new(&app.name)
                            .size(14.0)
                            .family(theme::semibold()),
                    )
                    .truncate()
                    .selectable(false)
                    .sense(egui::Sense::click()),
                )
                .on_hover_text(&app.name);
            response.widget_info(|| {
                egui::WidgetInfo::labeled(
                    egui::WidgetType::Button,
                    true,
                    format!("Show details for {}", app.name),
                )
            });
            theme::feedback(ui, &response);
            ui.add(
                egui::Label::new(RichText::new(&source).size(12.0).color(p.muted))
                    .truncate()
                    .selectable(false),
            );
            response.clicked()
        },
    )
    .inner
}

/// One availability mark; with evidence it links to the source.
fn platform_mark(
    ui: &mut egui::Ui,
    cell: egui::Rect,
    platform: Platform,
    matched: Option<&MatchOutcome>,
    p: &Palette,
) {
    let support = match matched {
        Some(MatchOutcome::Matched(product)) => Some(product.support(platform)),
        _ => None,
    };
    let availability = support
        .as_ref()
        .filter(|support| !support.evidence.is_empty())
        .map_or(Availability::Unknown, |support| support.availability);
    availability_mark(ui, cell.center(), availability, p);
    let label = format!("{}: {}", platform.label(), availability.label());
    let area = egui::Rect::from_center_size(cell.center(), Vec2::splat(28.0));
    let id = ui.id().with(("availability", platform.label()));
    if let Some((support, evidence)) = support
        .as_ref()
        .and_then(|support| support.evidence.first().map(|evidence| (support, evidence)))
    {
        let response = ui
            .interact(area, id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(format!(
                "{label}\n{}\nOpens the source in your browser",
                support.compatibility_note
            ));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Link,
                true,
                format!("{label}, open source"),
            )
        });
        theme::feedback(ui, &response);
        if response.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(&evidence.url));
        }
    } else {
        ui.interact(area, id, egui::Sense::hover())
            .on_hover_text(format!("{label}\nNo catalog match yet"));
    }
}

impl KitlaneApp {
    fn save_setup_step(&mut self, step: u8, completed: bool) {
        if self.account.is_none() {
            return;
        }
        let Some(worker) = &self.worker else {
            return;
        };
        let settings = AppSettings {
            dark_theme: self.dark,
            onboarding_step: step,
            onboarding_completed: completed,
            ..self.settings.clone()
        };
        match worker.try_send(Command::SaveSetup {
            name: self.setup_name.clone(),
            settings,
        }) {
            Ok(()) => {
                self.setup_busy = true;
                self.error = None;
            }
            Err(error) => {
                self.error = Some(format!("Setup could not be saved: {error}. Try again."))
            }
        }
    }

    fn setup_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        let short = ui.available_height() < 480.0;
        let gap = if short { 4.0 } else { 20.0 };
        let step = self.settings.onboarding_step;
        let has_device = self.device.is_some();
        let margin = if short { 12 } else { 24 };
        let frame = Frame::new().fill(p.bg).inner_margin(margin);

        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            let width = ui.available_width().min(520.0);
            if !short {
                ui.add_space(ui.available_height() * 0.12);
            }
            let top = ui.next_widget_position().y;
            let left = ui.next_widget_position().x + (ui.available_width() - width) / 2.0;
            let height = (ui.ctx().content_rect().bottom() - top - f32::from(margin)).max(0.0);
            let bounds = egui::Rect::from_min_size(egui::pos2(left, top), Vec2::new(width, height));
            let action_height = if has_device { 42.0 + gap } else { 0.0 };
            ui.scope_builder(egui::UiBuilder::new().max_rect(bounds), |ui| {
                ui.set_width(width);
                if short {
                    ui.spacing_mut().item_spacing.y = 5.0;
                    ui.spacing_mut().interact_size.y = 32.0;
                }
                let valid = egui::ScrollArea::vertical()
                    .animated(!self.settings.reduced_motion)
                    .id_salt(("setup-step", step))
                    .max_height((height - action_height).max(0.0))
                    .show(ui, |ui| {
                        caption(ui, format!("Step {} of 4", step + 1), p);
                        ui.add(
                            egui::ProgressBar::new((step + 1) as f32 / 4.0)
                                .fill(p.action)
                                .desired_height(4.0)
                                .desired_width(ui.available_width()),
                        );
                        ui.add_space(gap);
                        if !has_device {
                            ui.heading("Getting your workspace ready");
                            if let Some(error) = &self.error {
                                ui.colored_label(p.danger_text, error);
                            } else {
                                theme::activity(ui);
                            }
                            return false;
                        }

                        let titles = [
                            "Set up Kitlane",
                            "Choose an appearance",
                            "Name this computer",
                            "Review your setup",
                        ];
                        ui.label(
                            RichText::new(titles[usize::from(step)])
                                .size(if short { 20.0 } else { 24.0 })
                                .family(egui::FontFamily::Name("Sora".into())),
                        );
                        ui.add_space(gap);
                        ui.add_enabled_ui(!self.setup_busy, |ui| {
                            self.setup_fields(ui, step, gap, p);
                        });

                        if let Some(error) = &self.error {
                            ui.colored_label(p.danger_text, error);
                        }
                        let valid = self.device.as_ref().is_some_and(|device| {
                            let mut draft = device.clone();
                            draft.name = self.setup_name.trim().to_owned();
                            draft.validate().is_ok()
                        });
                        if step == 2 && !valid {
                            ui.colored_label(
                                p.danger_text,
                                "Use a device name of 1–128 bytes without control characters.",
                            );
                        }
                        valid
                    })
                    .inner;

                if has_device {
                    ui.add_space(gap);
                    ui.horizontal_wrapped(|ui| {
                        if step > 0
                            && ui
                                .add_enabled(!self.setup_busy, egui::Button::new("Back"))
                                .clicked()
                        {
                            self.save_setup_step(step - 1, false);
                        }
                        let enabled = !self.setup_busy && valid;
                        let label = if step == 3 {
                            "Open Kitlane"
                        } else {
                            "Continue"
                        };
                        if ui
                            .add_enabled(enabled, primary(label, p, enabled))
                            .clicked()
                        {
                            self.save_setup_step((step + 1).min(3), step == 3);
                        }
                        if self.setup_busy {
                            theme::activity(ui);
                            ui.label("Saving your choices…");
                        }
                    });
                }
            });
        });
    }

    fn setup_fields(&mut self, ui: &mut egui::Ui, step: u8, gap: f32, p: &Palette) {
        match step {
            0 => {
                ui.label("Bring your installed apps into one library and see where they work across your devices.");
                ui.add_space(gap);
                ui.label(
                    RichText::new("Your library starts on this computer.")
                        .family(crate::theme::semibold()),
                );
                caption(
                    ui,
                    "Scanning reads installed-app metadata. Sharing requires optional pairing, explicit consent, and Sync now.",
                    p,
                );
            }
            1 => {
                ui.horizontal_wrapped(|ui| {
                    for (dark, label) in [(false, "Light"), (true, "Dark")] {
                        if theme::choice(ui, self.dark == dark, label).clicked() {
                            self.dark = dark;
                            theme::apply(ui.ctx(), dark);
                        }
                    }
                });
                ui.add_space(gap);
                if theme::toggle(ui, &mut self.settings.reduced_motion, "Reduced motion").changed()
                {
                    theme::motion(ui.ctx(), self.settings.reduced_motion);
                }
                caption(ui, "You can change appearance later in Settings.", p);
            }
            2 => {
                let label = ui.label("Device name");
                theme::input(
                    ui,
                    &mut self.setup_name,
                    "For example, Studio workstation",
                    false,
                    128,
                )
                .labelled_by(label.id);
                ui.add_space(gap);
                theme::toggle(
                    ui,
                    &mut self.settings.scan_on_startup,
                    "Scan installed apps now and on future launches",
                );
                caption(
                    ui,
                    "Turn this off to scan manually from Library. Scanning reads app metadata.",
                    p,
                );
            }
            _ => {
                ui.add(
                    egui::Label::new(
                        RichText::new(self.setup_name.trim()).family(crate::theme::semibold()),
                    )
                    .truncate(),
                )
                .on_hover_text(self.setup_name.trim());
                let appearance = if self.dark { "Dark" } else { "Light" };
                let scan = if self.settings.scan_on_startup {
                    "Scan on launch"
                } else {
                    "Manual scans"
                };
                caption(ui, format!("{appearance} appearance. {scan}."), p);
                ui.add_space(gap);
                theme::toggle(
                    ui,
                    &mut self.setup_pair,
                    "Open Devices to pair another computer after setup",
                );
                caption(
                    ui,
                    "Pair with a short code under the same Google account. Your inventory stays on this computer during setup.",
                    p,
                );
            }
        }
    }

    fn navigation(&mut self, ui: &mut egui::Ui, compact: bool) {
        let p = theme::palette(self.dark);
        // Up to four items share one compact row without wrapping at the 480 px minimum.
        if compact {
            ui.spacing_mut().button_padding.x = 8.0;
            ui.spacing_mut().item_spacing.x = 6.0;
        }
        let compact_width =
            ((ui.available_width() - ui.spacing().item_spacing.x * 3.0) / 4.0).clamp(80.0, 108.0);
        let assistant = self.claude.configured == Some(true);
        for (page, label, icon) in [
            (Page::Library, "Library", Icon::Library),
            (Page::Devices, "Devices", Icon::Devices),
            (Page::Assistant, "Assistant", Icon::Assistant),
            (Page::Settings, "Settings", Icon::Settings),
        ] {
            if page == Page::Assistant && !assistant {
                continue;
            }
            let selected = self.page == page;
            let icon = theme::icon_image(icon, 17.0, if selected { p.text } else { p.muted });
            let text = if selected {
                RichText::new(label).family(theme::semibold()).color(p.text)
            } else {
                RichText::new(label).color(p.muted)
            };
            let button = if compact {
                egui::Button::image_and_text(icon, text)
            } else {
                egui::Button::new((icon, text, egui::Atom::grow()))
            }
            .selected(selected)
            .fill(if selected {
                p.selected
            } else {
                Color32::TRANSPARENT
            })
            .stroke(Stroke::NONE)
            .corner_radius(6);
            let size = if compact {
                Vec2::new(compact_width, 34.0)
            } else {
                Vec2::new(ui.available_width(), 36.0)
            };
            let response = ui.add_sized(size, button);
            theme::feedback(ui, &response);
            if response.clicked() {
                self.page = page;
            }
        }
    }

    pub(super) fn content(&mut self, ui: &mut egui::Ui) {
        self.receive_events(ui.ctx());
        theme::motion(ui.ctx(), self.settings.reduced_motion);
        self.window_chrome(ui);
        if self.account.is_none() {
            self.sign_in_view(ui);
            return;
        }
        let key = (self.page, self.onboarding, self.settings.onboarding_step);
        if self.transition_key != Some(key) {
            self.transition_key = Some(key);
            ui.ctx()
                .animate_bool_with_time(egui::Id::new("page-enter"), false, 0.0);
        }
        let enter = if self.settings.reduced_motion {
            1.0
        } else {
            ui.ctx().animate_bool(egui::Id::new("page-enter"), true)
        };
        ui.multiply_opacity(0.45 + enter * 0.55);
        if self.onboarding || (self.worker.is_some() && self.device.is_none()) {
            self.setup_view(ui);
            self.pairing_wizard(ui.ctx());
            return;
        }
        let p = theme::palette(self.dark);
        let compact = ui.available_width() < 860.0;
        if compact {
            egui::Panel::top("compact-navigation")
                .frame(
                    Frame::new()
                        .fill(p.sidebar)
                        .inner_margin(Margin::symmetric(12, 4)),
                )
                .show_separator_line(false)
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| self.navigation(ui, true));
                });
        } else {
            egui::Panel::left("navigation")
                .exact_size(200.0)
                .resizable(false)
                .show_separator_line(false)
                .frame(
                    Frame::new()
                        .fill(p.sidebar)
                        .inner_margin(Margin::symmetric(12, 12)),
                )
                .show(ui, |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    self.navigation(ui, false);
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        caption(ui, format!("Kitlane {}", env!("CARGO_PKG_VERSION")), p);
                    });
                });
        }
        // Details open beside the list when there is room, and replace it when there is not.
        let beside = ui.ctx().content_rect().width() >= 1080.0;
        if beside && self.page == Page::Library && self.selected_app.is_some() {
            egui::Panel::right("app-details")
                .exact_size(348.0)
                .resizable(false)
                .frame(Frame::new().fill(p.bg))
                .show(ui, |ui| {
                    scroll_page(
                        ui,
                        "app-details-scroll",
                        !self.settings.reduced_motion,
                        Margin::same(20),
                        |ui| self.library_details(ui, true),
                    );
                });
        }
        let side: i8 = if compact { 12 } else { 28 };
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(Margin {
                left: side,
                right: 0,
                top: 0,
                bottom: 0,
            }))
            .show(ui, |ui| {
                // Top padding scrolls with the page, so content runs up to the title bar.
                let top: i8 = if compact { 12 } else { 24 };
                if let Some(error) = &self.error {
                    ui.add_space(f32::from(top));
                    Frame::new()
                        .outer_margin(Margin {
                            right: side,
                            ..Margin::ZERO
                        })
                        .fill(p.danger_bg)
                        .corner_radius(8)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.horizontal(|ui| {
                                theme::icon(ui, Icon::Alert, 18.0, p.danger_text);
                                ui.add(
                                    egui::Label::new(RichText::new(error).color(p.danger_text))
                                        .wrap(),
                                );
                            });
                        });
                }
                let animated = !self.settings.reduced_motion;
                let margin = Margin {
                    left: 0,
                    right: side,
                    top,
                    bottom: 24,
                };
                match self.page {
                    Page::Library if self.selected_app.is_some() && !beside => {
                        scroll_page(ui, "app-details-page", animated, margin, |ui| {
                            self.library_details(ui, false)
                        })
                    }
                    Page::Library => {
                        let height = ui.available_height() - f32::from(top);
                        let margin = Margin {
                            bottom: 0,
                            ..margin
                        };
                        scroll_page(ui, "library-page", animated, margin, |ui| {
                            self.library_view(ui, height)
                        })
                    }
                    Page::Devices => scroll_page(ui, "devices-page", animated, margin, |ui| {
                        self.devices_view(ui)
                    }),
                    Page::Assistant => scroll_page(ui, "assistant-page", animated, margin, |ui| {
                        self.assistant_view(ui)
                    }),
                    Page::Settings => scroll_page(ui, "settings-page", animated, margin, |ui| {
                        self.settings_view(ui)
                    }),
                }
            });
        self.pairing_wizard(ui.ctx());
    }

    fn library_view(&mut self, ui: &mut egui::Ui, height: f32) {
        let p = theme::palette(self.dark);
        let short = ui.ctx().content_rect().height() < 500.0;
        let gap = if short { 6.0 } else { 14.0 };
        let count = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.apps.len());
        let known = self
            .matches
            .iter()
            .filter(|m| matches!(m, MatchOutcome::Matched(_)))
            .count();
        ui.horizontal(|ui| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let enabled = !self.scanning && self.worker.is_some();
                let button = egui::Button::image_and_text(
                    theme::icon_image(Icon::Refresh, 15.0, p.text),
                    "Refresh library",
                );
                if ui.add_enabled(enabled, button).clicked() {
                    self.scan();
                }
                if self.scanning {
                    theme::activity(ui);
                    caption(ui, "Scanning…", p);
                }
                ui.with_layout(egui::Layout::top_down(egui::Align::LEFT), |ui| {
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.heading("Library");
                    if !short {
                        let device = self.device.as_ref().map_or_else(
                            || "Reading this computer…".to_owned(),
                            |device| format!("{}, {}", device.name, device.platform.label()),
                        );
                        ui.add(
                            egui::Label::new(RichText::new(device).size(13.0).color(p.muted))
                                .truncate(),
                        );
                    }
                });
            });
        });
        ui.add_space(gap);
        let one_row = ui.available_width() >= 640.0;
        ui.horizontal(|ui| {
            let search_width = if one_row {
                240.0
            } else {
                (ui.available_width() - 104.0).max(120.0)
            };
            self.library_search(ui, search_width, p);
            if one_row {
                self.library_filters(ui, count, known, p);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.add_space(2.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{} apps shown", self.rows.len()))
                            .size(12.0)
                            .color(p.muted),
                    )
                    .extend(),
                );
            });
        });
        if !one_row {
            ui.add_space(if short { 0.0 } else { 4.0 });
            ui.horizontal(|ui| self.library_filters(ui, count, known, p));
        }
        ui.add_space(gap);
        if self.cached {
            caption(
                ui,
                "Showing saved inventory while this computer is checked.",
                p,
            );
            ui.add_space(8.0);
        }
        let Some(snapshot) = &self.snapshot else {
            if self.empty_library(
                ui,
                p,
                if self.scanning {
                    "Getting your tools together"
                } else {
                    "Your library starts here"
                },
                if self.scanning {
                    "Reading installed applications on this computer…"
                } else {
                    "Refresh your library to see the applications on this computer."
                },
            ) {
                self.query.clear();
                self.library_filter = LibraryFilter::All;
                self.filter_rows();
            }
            return;
        };
        let mut reset_filters = false;
        if self.rows.is_empty() {
            reset_filters = self.empty_library(
                ui,
                p,
                if self.query.trim().is_empty() && self.library_filter == LibraryFilter::All {
                    "No applications found"
                } else {
                    "No matching applications"
                },
                if self.query.trim().is_empty() && self.library_filter == LibraryFilter::All {
                    "Check scan coverage below, then refresh to try again."
                } else {
                    "Try another search or reset your filters to see all apps."
                },
            );
        } else {
            let content_offset = ui.cursor().top() - ui.max_rect().top();
            // Leave room for the coverage line, so the page itself only scrolls when it is open.
            let height = (height - content_offset - 60.0).max(120.0);
            self.selected_app = app_table(
                ui,
                AppTable {
                    snapshot,
                    rows: &self.rows,
                    matches: &self.matches,
                    icons: &self.local_icons,
                    selected: self.selected_app.as_deref(),
                    local: self.device.as_ref().map(|device| device.platform),
                    height,
                    short,
                },
                p,
            );
        }
        ui.add_space(6.0);
        ui.collapsing("About availability & scan coverage", |ui| {
            caption(ui, "A check means the app is available on that system, a cross means it is not, and a question mark means nobody has confirmed it. Select a mark to open its source.", p);
            caption(ui, "OS availability uses vendor evidence and WinGet, Homebrew or Flathub package listings. CPU and OS-version compatibility are not checked yet.", p);
            caption(ui, "Exact package identifiers cross-reference apps across OSes. Catalog snapshots work offline; missing or ambiguous metadata stays unknown. Community packaging does not establish official vendor support or verify the installed binary.", p);
            for warning in &snapshot.warnings { caption(ui, warning, p); }
        });
        if reset_filters {
            self.query.clear();
            self.library_filter = LibraryFilter::All;
            self.filter_rows();
        }
    }

    fn library_search(&mut self, ui: &mut egui::Ui, width: f32, p: &Palette) {
        let height = ui.spacing().interact_size.y;
        ui.allocate_ui_with_layout(
            Vec2::new(width, height),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| {
                ui.set_width(width);
                let bounds = egui::Rect::from_min_size(ui.max_rect().min, Vec2::new(width, height));
                ui.painter().rect(
                    bounds,
                    6,
                    p.surface,
                    Stroke::new(1.0, p.border),
                    egui::StrokeKind::Inside,
                );
                ui.add_space(10.0);
                ui.spacing_mut().item_spacing.x = 8.0;
                theme::icon(ui, Icon::Search, 16.0, p.muted);
                let reserve = if self.query.is_empty() { 8.0 } else { 40.0 };
                let response = ui.add(
                    egui::TextEdit::singleline(&mut self.query)
                        .frame(Frame::NONE)
                        .desired_width((ui.available_width() - reserve).max(60.0))
                        .hint_text("Search apps or publishers"),
                );
                response.widget_info(|| {
                    egui::WidgetInfo::labeled(
                        egui::WidgetType::TextEdit,
                        true,
                        "Search apps or publishers",
                    )
                });
                if response.changed() {
                    self.filter_rows();
                }
                if !self.query.is_empty() {
                    let clear = ui
                        .add(
                            egui::Button::image(theme::icon_image(Icon::Close, 14.0, p.muted))
                                .fill(Color32::TRANSPARENT)
                                .stroke(Stroke::NONE)
                                .min_size(Vec2::splat(24.0)),
                        )
                        .on_hover_text("Clear search");
                    clear.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Clear search")
                    });
                    theme::feedback(ui, &clear);
                    if clear.clicked() {
                        self.query.clear();
                        self.filter_rows();
                        response.request_focus();
                    }
                }
                if response.has_focus() {
                    ui.painter().rect_stroke(
                        bounds,
                        6,
                        Stroke::new(2.0, p.focus),
                        egui::StrokeKind::Inside,
                    );
                }
            },
        );
    }

    fn library_filters(&mut self, ui: &mut egui::Ui, count: usize, known: usize, p: &Palette) {
        ui.spacing_mut().item_spacing.x = 2.0;
        for (filter, label, amount) in [
            (LibraryFilter::All, "All", count),
            (LibraryFilter::Known, "Matched", known),
            (LibraryFilter::Unknown, "Unmatched", count - known),
        ] {
            let selected = self.library_filter == filter;
            let text = RichText::new(format!("{label} {amount}"));
            let text = if selected {
                text.family(theme::semibold()).color(p.text)
            } else {
                text.color(p.muted)
            };
            let response = ui.add(
                egui::Button::new(text)
                    .selected(selected)
                    .fill(if selected {
                        p.selected
                    } else {
                        Color32::TRANSPARENT
                    })
                    .stroke(Stroke::NONE),
            );
            theme::feedback(ui, &response);
            if response.clicked() {
                self.library_filter = filter;
                self.filter_rows();
            }
        }
    }

    fn empty_library(&self, ui: &mut egui::Ui, p: &Palette, heading: &str, detail: &str) -> bool {
        let mut reset = false;
        ui.scope(|ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(260.0);
            ui.vertical_centered(|ui| {
                ui.add_space(64.0);
                theme::icon(ui, Icon::Library, 32.0, p.muted);
                ui.add_space(12.0);
                ui.label(RichText::new(heading).size(16.0).family(theme::semibold()));
                ui.label(RichText::new(detail).color(p.muted));
                if !self.query.is_empty() || self.library_filter != LibraryFilter::All {
                    ui.add_space(8.0);
                    reset = ui.button("Reset filters").clicked();
                }
            });
        });
        reset
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        ui.set_max_width(ui.available_width().min(820.0));
        ui.heading("Settings");
        section(ui, "Appearance", p, |ui| {
            ui.horizontal_wrapped(|ui| {
                for (dark, label) in [(false, "Light"), (true, "Dark")] {
                    let selected = self.dark == dark;
                    if theme::choice(ui, selected, label).clicked() && !selected {
                        self.save_preferences(
                            AppSettings {
                                dark_theme: dark,
                                ..self.settings.clone()
                            },
                            ui.ctx(),
                        );
                    }
                }
            });
            let mut reduced = self.settings.reduced_motion;
            if theme::toggle(ui, &mut reduced, "Reduced motion").changed() {
                self.save_preferences(
                    AppSettings {
                        reduced_motion: reduced,
                        ..self.settings.clone()
                    },
                    ui.ctx(),
                );
            }
            caption(
                ui,
                "Use instant transitions and static loading indicators.",
                p,
            );
        });
        section(ui, "Library", p, |ui| {
            let mut scan = self.settings.scan_on_startup;
            if theme::toggle(ui, &mut scan, "Scan installed apps on launch").changed() {
                let settings = AppSettings {
                    scan_on_startup: scan,
                    ..self.settings.clone()
                };
                if let Some(worker) = &self.worker {
                    match worker.try_send(Command::SaveSettings(settings.clone())) {
                        Ok(()) => self.settings = settings,
                        Err(error) => {
                            self.error = Some(format!("Preferences could not be saved: {error}"))
                        }
                    }
                }
            }
            caption(
                ui,
                "Read installed apps when Kitlane opens. You can also refresh from Library at any time.",
                p,
            );
            ui.add_space(12.0);
            if ui
                .add_enabled(
                    !self.setup_busy && self.device.is_some(),
                    egui::Button::new("Run setup again"),
                )
                .clicked()
            {
                self.setup_name = self.device.as_ref().unwrap().name.clone();
                self.save_setup_step(0, false);
            }
        });
        self.automation_settings(ui);
        self.ai_settings(ui);
        if let Some(account) = self.account.clone() {
            section(ui, "Account and privacy", p, |ui| {
                ui.add(egui::Label::new(&account.email).wrap());
                caption(
                    ui,
                    "Pair computers signed in to this account. Inventory is shared only when you choose Sync now. Device credentials stay in your operating system's credential store.",
                    p,
                );
                if ui
                    .add_enabled(self.worker.is_some(), egui::Button::new("Sign out"))
                    .clicked()
                    && let Some(worker) = &self.worker
                {
                    match worker.try_send(Command::SignOut) {
                        Ok(()) => {
                            self.clear_account();
                            self.auth_busy = true;
                        }
                        Err(_) => self.error = Some("Sign-out could not start. Try again.".into()),
                    }
                }
            });
        }
    }
}
