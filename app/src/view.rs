use super::*;
use crate::theme::{self, Icon, Palette};
use egui::{Color32, Frame, Margin, RichText, Stroke, Vec2};
use kitlane_core::{
    catalog::Availability,
    model::{InstallScope, InventorySource},
};

pub(super) fn card(p: &Palette) -> Frame {
    Frame::new()
        .fill(p.surface)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(12)
        .inner_margin(20)
}

pub(super) fn caption(ui: &mut egui::Ui, text: impl Into<String>, p: &Palette) {
    ui.label(RichText::new(text).size(12.0).color(p.muted));
}

pub(super) fn primary(text: &str, p: &Palette, enabled: bool) -> egui::Button<'static> {
    egui::Button::new(RichText::new(text.to_owned()).color(if enabled {
        p.action_text
    } else {
        p.muted
    }))
    .fill(if enabled { p.action } else { p.surface_raised })
    .stroke(if enabled {
        Stroke::NONE
    } else {
        Stroke::new(1.0, p.border)
    })
    .min_size(Vec2::new(120.0, 42.0))
}

pub(super) fn brand(ui: &mut egui::Ui, dark: bool) {
    ui.horizontal(|ui| {
        ui.add(
            egui::Image::from_bytes(
                "bytes://kitlane-app-icon",
                include_bytes!("../../design-system/assets/icons/app-icon-128.png"),
            )
            .fit_to_exact_size(Vec2::splat(28.0)),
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
        ui.add(egui::Image::from_bytes(uri, bytes).fit_to_exact_size(Vec2::new(106.0, 30.0)));
    });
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
            let width = ui.available_width().min(640.0);
            let top = ui.next_widget_position().y;
            let left = ui.next_widget_position().x + (ui.available_width() - width) / 2.0;
            let height = (ui.ctx().content_rect().bottom() - top - f32::from(margin)).max(0.0);
            let bounds = egui::Rect::from_min_size(egui::pos2(left, top), Vec2::new(width, height));
            let action_height = if has_device { 58.0 } else { 0.0 };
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
                        caption(ui, format!("Setup · Step {} of 4", step + 1), p);
                        ui.add(
                            egui::ProgressBar::new((step + 1) as f32 / 4.0)
                                .fill(p.action)
                                .desired_height(6.0)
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
                                .size(if short { 23.0 } else { 28.0 })
                                .strong(),
                        );
                        ui.add_space(gap);
                        card(p)
                            .inner_margin(if short { 12 } else { 20 })
                            .show(ui, |ui| {
                                ui.set_min_width(ui.available_width());
                                ui.add_enabled_ui(!self.setup_busy, |ui| {
                                    self.setup_fields(ui, step, gap, p);
                                });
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
                    ui.add_space(gap.min(8.0));
                    ui.horizontal_wrapped(|ui| {
                        if step > 0
                            && ui
                                .add_enabled(
                                    !self.setup_busy,
                                    egui::Button::new("Back").min_size(Vec2::new(100.0, 42.0)),
                                )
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
                theme::icon(ui, Icon::Shield, 28.0, p.info_text);
                ui.label(RichText::new("Your library starts on this computer.").strong());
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
                ui.add(egui::Label::new(RichText::new(self.setup_name.trim()).strong()).truncate())
                    .on_hover_text(self.setup_name.trim());
                let appearance = if self.dark { "Dark" } else { "Light" };
                let scan = if self.settings.scan_on_startup {
                    "Scan on launch"
                } else {
                    "Manual scans"
                };
                caption(ui, format!("{appearance} appearance · {scan}"), p);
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
            let icon = theme::icon_image(icon, 18.0, if selected { p.info_text } else { p.muted });
            let text = RichText::new(label).color(if selected { p.info_text } else { p.text });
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
            .corner_radius(8);
            let size = if compact {
                Vec2::new(compact_width, 38.0)
            } else {
                Vec2::new(ui.available_width(), 44.0)
            };
            let response = ui.add_sized(size, button);
            let hover = ui.ctx().animate_bool(
                response.id.with("accent"),
                response.hovered() || response.has_focus() || selected,
            );
            if hover > 0.0 {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(
                        response.rect.left_top() + Vec2::new(2.0, 10.0),
                        Vec2::new(3.0, response.rect.height() - 20.0),
                    ),
                    2,
                    p.info_text.gamma_multiply(hover),
                );
            }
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
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(16, 4)),
                )
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| self.navigation(ui, true));
                });
        } else {
            egui::Panel::left("navigation")
                .exact_size(184.0)
                .resizable(false)
                .frame(
                    Frame::new()
                        .fill(p.surface)
                        .inner_margin(Margin::symmetric(14, 20)),
                )
                .show(ui, |ui| {
                    self.navigation(ui, false);
                    ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                        caption(ui, format!("Kitlane  ·  {}", env!("CARGO_PKG_VERSION")), p);
                    });
                });
        }
        egui::CentralPanel::default()
            .frame(
                Frame::new()
                    .fill(p.bg)
                    .inner_margin(if compact { 12 } else { 32 }),
            )
            .show(ui, |ui| {
                if let Some(error) = &self.error {
                    Frame::new()
                        .fill(p.danger_bg)
                        .corner_radius(8)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                theme::icon(ui, Icon::Alert, 18.0, p.danger_text);
                                ui.add(
                                    egui::Label::new(RichText::new(error).color(p.danger_text))
                                        .wrap(),
                                );
                            });
                        });
                    ui.add_space(16.0);
                }
                match self.page {
                    Page::Library => {
                        let height = ui.available_height();
                        egui::ScrollArea::vertical()
                            .animated(!self.settings.reduced_motion)
                            .id_salt("library-page")
                            .show(ui, |ui| self.library_view(ui, height))
                            .inner
                    }
                    Page::Devices => {
                        egui::ScrollArea::vertical()
                            .animated(!self.settings.reduced_motion)
                            .id_salt("devices-page")
                            .show(ui, |ui| self.devices_view(ui))
                            .inner
                    }
                    Page::Assistant => {
                        egui::ScrollArea::vertical()
                            .animated(!self.settings.reduced_motion)
                            .id_salt("assistant-page")
                            .show(ui, |ui| self.assistant_view(ui))
                            .inner
                    }
                    Page::Settings => {
                        egui::ScrollArea::vertical()
                            .animated(!self.settings.reduced_motion)
                            .id_salt("settings-page")
                            .auto_shrink([false, false])
                            .show(ui, |ui| self.settings_view(ui))
                            .inner
                    }
                }
            });
        self.pairing_wizard(ui.ctx());
    }

    fn library_view(&mut self, ui: &mut egui::Ui, height: f32) {
        let p = theme::palette(self.dark);
        let compact = ui.available_width() < 600.0 || height < 500.0;
        let short = ui.ctx().content_rect().height() < 500.0;
        if compact {
            ui.style_mut().spacing.button_padding.y = 5.0;
            ui.style_mut().spacing.interact_size.y = if short { 24.0 } else { 30.0 };
        }
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                if short {
                    ui.label(RichText::new("Library").size(22.0).strong());
                } else {
                    ui.heading("Library");
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.set_min_width(ui.available_width());
                let enabled = !self.scanning && self.worker.is_some();
                let color = if enabled { p.action_text } else { p.muted };
                let button = egui::Button::image_and_text(
                    theme::icon_image(Icon::Refresh, 16.0, color),
                    RichText::new("Refresh library").color(color),
                )
                .fill(if enabled { p.action } else { p.surface_raised })
                .stroke(if enabled {
                    Stroke::NONE
                } else {
                    Stroke::new(1.0, p.border)
                })
                .min_size(Vec2::new(148.0, if short { 30.0 } else { 42.0 }));
                if ui
                    .add_enabled(!self.scanning && self.worker.is_some(), button)
                    .clicked()
                {
                    self.scan();
                }
            });
        });
        ui.add_space(if compact { 8.0 } else { 16.0 });
        let count = self
            .snapshot
            .as_ref()
            .map_or(0, |snapshot| snapshot.apps.len());
        let known = self
            .matches
            .iter()
            .filter(|m| matches!(m, MatchOutcome::Matched(_)))
            .count();
        if compact {
            if !short {
                ui.horizontal(|ui| {
                    let counts = format!("{count} apps · {known} matched");
                    let reserve = ui
                        .fonts_mut(|fonts| {
                            fonts.layout_no_wrap(
                                counts.clone(),
                                egui::FontId::proportional(12.0),
                                p.muted,
                            )
                        })
                        .size()
                        .x;
                    let width =
                        (ui.available_width() - reserve - ui.spacing().item_spacing.x).max(0.0);
                    ui.add_sized(
                        [width, 24.0],
                        egui::Label::new(
                            self.device
                                .as_ref()
                                .map_or("This computer", |device| device.name.as_str()),
                        )
                        .halign(egui::Align::Min)
                        .truncate(),
                    );
                    caption(ui, counts, p);
                });
                ui.add_space(8.0);
            }
        } else {
            card(p)
                .inner_margin(Margin::symmetric(16, 10))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        Frame::new()
                            .fill(p.selected)
                            .corner_radius(10)
                            .inner_margin(8)
                            .show(ui, |ui| {
                                theme::icon(ui, Icon::Monitor, 22.0, p.info_text);
                            });
                        ui.add_space(8.0);
                        ui.vertical(|ui| {
                            let reserve = if ui.available_width() > 500.0 {
                                280.0
                            } else {
                                120.0
                            };
                            ui.set_max_width((ui.available_width() - reserve).max(80.0));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(
                                        self.device
                                            .as_ref()
                                            .map_or("This computer", |device| &device.name),
                                    )
                                    .size(16.0)
                                    .strong(),
                                )
                                .truncate(),
                            );
                            caption(
                                ui,
                                self.device.as_ref().map_or(
                                    "Reading your local setup…".to_owned(),
                                    |device| {
                                        format!(
                                            "{} · {}",
                                            device.platform.label(),
                                            device.architecture
                                        )
                                    },
                                ),
                                p,
                            );
                        });
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.allocate_ui_with_layout(
                                Vec2::new(96.0, 44.0),
                                egui::Layout::top_down(egui::Align::RIGHT),
                                |ui| {
                                    ui.label(RichText::new(count.to_string()).size(20.0).strong());
                                    caption(ui, "installed apps", p);
                                },
                            );
                            if ui.available_width() > 100.0 {
                                ui.add_space(24.0);
                                ui.allocate_ui_with_layout(
                                    Vec2::new(110.0, 44.0),
                                    egui::Layout::top_down(egui::Align::RIGHT),
                                    |ui| {
                                        ui.label(
                                            RichText::new(known.to_string()).size(20.0).strong(),
                                        );
                                        caption(ui, "catalog matches", p);
                                    },
                                );
                            }
                        });
                    });
                });
            ui.add_space(16.0);
        }
        ui.horizontal(|ui| {
            // Floating page scrollbars overlap content at the trailing edge.
            ui.set_max_width((ui.available_width() - 12.0).max(0.0));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.scanning {
                    ui.label(RichText::new("Scanning…").size(12.0).color(p.muted));
                    theme::activity(ui);
                } else {
                    caption(ui, format!("{} apps shown", self.rows.len()), p);
                }
                Frame::new()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0, p.border))
                    .corner_radius(8)
                    .inner_margin(Margin::symmetric(12, if compact { 4 } else { 7 }))
                    .show(ui, |ui| {
                        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                            theme::icon(ui, Icon::Search, 18.0, p.muted);
                            let reserve = if self.query.is_empty() { 0.0 } else { 72.0 };
                            let response = ui.add(
                                egui::TextEdit::singleline(&mut self.query)
                                    .frame(Frame::NONE)
                                    .desired_width((ui.available_width() - reserve).max(60.0))
                                    .hint_text("Search apps or publishers"),
                            );
                            if response.changed() {
                                self.filter_rows();
                            }
                            if !self.query.is_empty()
                                && ui
                                    .add(
                                        egui::Button::new("Clear")
                                            .small()
                                            .min_size(Vec2::new(60.0, 24.0)),
                                    )
                                    .clicked()
                            {
                                self.query.clear();
                                self.filter_rows();
                                response.request_focus();
                            }
                            if response.has_focus() {
                                ui.painter().rect_stroke(
                                    ui.max_rect().expand2(Vec2::new(12.0, 4.0)),
                                    8,
                                    Stroke::new(2.0, p.focus),
                                    egui::StrokeKind::Inside,
                                );
                            }
                        });
                    });
            });
        });
        ui.add_space(if compact { 8.0 } else { 12.0 });
        ui.horizontal_wrapped(|ui| {
            for (filter, label) in [
                (LibraryFilter::All, "All apps"),
                (LibraryFilter::Known, "Catalog matches"),
                (LibraryFilter::Unknown, "Unmatched"),
            ] {
                if ui
                    .selectable_label(self.library_filter == filter, label)
                    .clicked()
                {
                    self.library_filter = filter;
                    self.filter_rows();
                }
            }
        });
        ui.add_space(if compact { 8.0 } else { 12.0 });
        self.library_details(ui);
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
            let narrow_table = ui.available_width() < 730.0;
            let content_offset = ui.cursor().top() - ui.max_rect().top();
            let height = (height - content_offset - 20.0).max(120.0);
            Frame::new()
                .fill(p.surface)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(12)
                .inner_margin(Margin::symmetric(if narrow_table { 8 } else { 16 }, 0))
                .show(ui, |ui| {
                    ui.style_mut().spacing.scroll = egui::style::ScrollStyle::solid();
                    if narrow_table {
                        ui.spacing_mut().item_spacing.x = 6.0;
                    }
                    let table = egui_extras::TableBuilder::new(ui)
                        .id_salt(("library-table", narrow_table))
                        .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                        .column(egui_extras::Column::remainder().clip(true));
                    let table = if narrow_table {
                        table
                    } else {
                        table.column(egui_extras::Column::exact(84.0).clip(true))
                    };
                    table
                        .columns(
                            egui_extras::Column::exact(if narrow_table { 66.0 } else { 90.0 })
                                .clip(true),
                            3,
                        )
                        .striped(true)
                        .max_scroll_height(height)
                        .auto_shrink([false, false])
                        .header(
                            if short {
                                22.0
                            } else if compact {
                                28.0
                            } else {
                                44.0
                            },
                            |mut row| {
                                let columns: &[&str] = if narrow_table {
                                    &["Application", "Windows", "macOS", "Linux"]
                                } else {
                                    &["Application", "Version", "Windows", "macOS", "Linux"]
                                };
                                for &label in columns {
                                    row.col(|ui| {
                                        ui.label(
                                            RichText::new(label).size(12.0).strong().color(p.muted),
                                        );
                                    });
                                }
                            },
                        )
                        .body(|body| {
                            body.rows(
                                if compact { 54.0 } else { 60.0 },
                                self.rows.len(),
                                |mut row| {
                                    let index = self.rows[row.index()];
                                    let app = &snapshot.apps[index];
                                    row.col(|ui| {
                                        logos::show(
                                            ui,
                                            app,
                                            self.matches.get(index),
                                            p,
                                            self.local_icons.get(&app.id),
                                        );
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(ui.available_width(), 42.0),
                                            egui::Layout::top_down(egui::Align::LEFT),
                                            |ui| {
                                                ui.set_min_height(42.0);
                                                let response = ui
                                                    .add(
                                                        egui::Label::new(
                                                            RichText::new(&app.name)
                                                                .size(14.0)
                                                                .strong(),
                                                        )
                                                        .truncate()
                                                        .sense(egui::Sense::click()),
                                                    )
                                                    .on_hover_text(format!(
                                                        "{} · Click for app details",
                                                        app.name
                                                    ));
                                                response.widget_info(|| {
                                                    egui::WidgetInfo::labeled(
                                                        egui::WidgetType::Button,
                                                        true,
                                                        format!("Show details for {}", app.name),
                                                    )
                                                });
                                                theme::feedback(ui, &response);
                                                if response.clicked() {
                                                    self.selected_app =
                                                        if self.selected_app.as_deref()
                                                            == Some(&app.id)
                                                        {
                                                            None
                                                        } else {
                                                            Some(app.id.clone())
                                                        };
                                                }
                                                let scope = match app.scope {
                                                    InstallScope::User => "User",
                                                    InstallScope::Machine => "Machine",
                                                    InstallScope::Unknown => "Unknown scope",
                                                };
                                                let source = match app.source {
                                                    InventorySource::WindowsRegistry => {
                                                        format!(
                                                            "{} · {scope}",
                                                            app.publisher
                                                                .as_deref()
                                                                .unwrap_or("Publisher unknown")
                                                        )
                                                    }
                                                    InventorySource::MacosBundle => format!(
                                                        "macOS bundle · {scope} · {}",
                                                        app.native_id
                                                            .as_deref()
                                                            .unwrap_or("Unknown bundle ID")
                                                    ),
                                                    InventorySource::Flatpak => format!(
                                                        "Flatpak · {scope} · {} (unverified)",
                                                        app.origin
                                                            .as_deref()
                                                            .unwrap_or("Unknown origin")
                                                    ),
                                                    InventorySource::WindowsMsix => format!(
                                                        "Store / MSIX · {scope} · {}",
                                                        app.publisher
                                                            .as_deref()
                                                            .unwrap_or("Publisher unknown")
                                                    ),
                                                    InventorySource::Manual => format!(
                                                        "Manual · {scope} · {}",
                                                        app.publisher
                                                            .as_deref()
                                                            .unwrap_or("Publisher unknown")
                                                    ),
                                                };
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&source)
                                                            .size(11.0)
                                                            .color(p.muted),
                                                    )
                                                    .truncate(),
                                                )
                                                .on_hover_text(format!(
                                                    "{source}\nObserved identifier: {}",
                                                    app.native_id.as_deref().unwrap_or("Unknown")
                                                ));
                                            },
                                        );
                                    });
                                    if !narrow_table {
                                        row.col(|ui| {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(
                                                        app.version.as_deref().unwrap_or("Unknown"),
                                                    )
                                                    .size(12.0)
                                                    .color(p.muted),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(
                                                app.version.as_deref().unwrap_or("Version unknown"),
                                            );
                                        });
                                    }
                                    for platform in
                                        [Platform::Windows, Platform::Macos, Platform::Linux]
                                    {
                                        row.col(|ui| {
                                            if let Some(MatchOutcome::Matched(product)) =
                                                self.matches.get(index)
                                            {
                                                let support = product.support(platform);
                                                let color = if support.availability
                                                    == Availability::Available
                                                {
                                                    p.success_text
                                                } else {
                                                    p.muted
                                                };
                                                if let Some(evidence) = support.evidence.first() {
                                                    ui.add(egui::Hyperlink::from_label_and_url(
                                                        RichText::new(support.availability.label())
                                                            .size(11.0)
                                                            .color(color),
                                                        &evidence.url,
                                                    ))
                                                    .on_hover_text(&support.compatibility_note);
                                                } else {
                                                    ui.label(
                                                        RichText::new("Unknown")
                                                            .size(11.0)
                                                            .color(p.muted),
                                                    );
                                                }
                                            } else {
                                                ui.label(
                                                    RichText::new("Unknown")
                                                        .size(11.0)
                                                        .color(p.muted),
                                                )
                                                .on_hover_text("No catalog metadata association.");
                                            }
                                        });
                                    }
                                },
                            )
                        });
                });
        }
        ui.add_space(12.0);
        ui.collapsing("About availability & scan coverage", |ui| {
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

    fn empty_library(&self, ui: &mut egui::Ui, p: &Palette, heading: &str, detail: &str) -> bool {
        let mut reset = false;
        card(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.set_min_height(180.0);
            ui.vertical_centered(|ui| {
                ui.add_space(24.0);
                theme::icon(ui, Icon::Library, 32.0, p.muted);
                ui.add_space(12.0);
                ui.label(RichText::new(heading).size(18.0));
                ui.label(RichText::new(detail).color(p.muted));
                if !self.query.is_empty() || self.library_filter != LibraryFilter::All {
                    reset = ui.button("Reset filters").clicked();
                }
            });
        });
        reset
    }

    fn settings_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        ui.set_max_width(ui.available_width().min(840.0));
        ui.heading("Settings");
        ui.add_space(8.0);
        card(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Appearance").size(18.0).strong());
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
        ui.add_space(16.0);
        card(p).show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new("Library").size(18.0).strong());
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
            caption(ui, "Read installed apps when Kitlane opens. You can also refresh from Library at any time.", p);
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
            ui.add_space(16.0);
            card(p).show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.label(RichText::new("Account and privacy").size(18.0).strong());
                ui.add(egui::Label::new(&account.email).wrap());
                caption(ui, "Pair computers signed in to this account. Inventory is shared only when you choose Sync now. Device credentials stay in your operating system's credential store.", p);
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
