use super::view::{availability_mark, caption};
use super::*;
use crate::theme::{self, Icon};
use egui::RichText;
use kitlane_core::model::{InstallScope, InventorySource};

impl KitlaneApp {
    /// Details for the selected app, `beside` the list or in place of it.
    pub(super) fn library_details(&mut self, ui: &mut egui::Ui, beside: bool) {
        let Some(index) = self.snapshot.as_ref().and_then(|snapshot| {
            snapshot
                .apps
                .iter()
                .position(|app| Some(app.id.as_str()) == self.selected_app.as_deref())
        }) else {
            self.selected_app = None;
            return;
        };
        let app = self.snapshot.as_ref().unwrap().apps[index].clone();
        let matched = self.matches.get(index).cloned();
        let p = theme::palette(self.dark);
        let mut close = false;
        ui.set_max_width(ui.available_width().min(640.0));
        if !beside {
            close |= ui.button("Back to library").clicked();
            ui.add_space(12.0);
        }
        ui.horizontal_top(|ui| {
            logos::show(ui, &app, matched.as_ref(), p, self.local_icons.get(&app.id));
            let reserve = if beside { 40.0 } else { 0.0 };
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width() - reserve, 0.0),
                egui::Layout::top_down(egui::Align::LEFT),
                |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(&app.name)
                                .size(17.0)
                                .family(theme::semibold()),
                        )
                        .wrap(),
                    );
                    caption(
                        ui,
                        app.publisher.as_deref().unwrap_or("Publisher unknown"),
                        p,
                    );
                },
            );
            if beside {
                let button = ui
                    .add(
                        egui::Button::image(theme::icon_image(Icon::Close, 15.0, p.muted))
                            .fill(egui::Color32::TRANSPARENT)
                            .stroke(egui::Stroke::NONE)
                            .min_size(egui::Vec2::splat(28.0)),
                    )
                    .on_hover_text("Close details");
                button.widget_info(|| {
                    egui::WidgetInfo::labeled(egui::WidgetType::Button, true, "Close details")
                });
                theme::feedback(ui, &button);
                close |= button.clicked();
            }
        });
        self.program_update_control(ui, &app);
        ui.add_space(16.0);
        let product = match &matched {
            Some(MatchOutcome::Matched(product)) => Some(product),
            _ => None,
        };
        ui.label(RichText::new("Works on").family(theme::semibold()));
        if let Some(product) = product {
            ui.spacing_mut().item_spacing.y = 4.0;
            for support in &product.platforms {
                ui.spacing_mut().interact_size.y = 20.0;
                ui.horizontal(|ui| {
                    let (mark, _) =
                        ui.allocate_exact_size(egui::Vec2::splat(20.0), egui::Sense::hover());
                    availability_mark(ui, mark.center(), support.availability, p);
                    ui.label(support.platform.label());
                    caption(ui, support.availability.label(), p);
                });
            }
            ui.spacing_mut().item_spacing.y = 8.0;
            ui.spacing_mut().interact_size.y = 34.0;
        } else {
            caption(
                ui,
                "This app has no catalog match, so its other systems are unknown.",
                p,
            );
        }
        ui.add_space(16.0);
        ui.label(RichText::new("On this computer").family(theme::semibold()));
        let source = match app.source {
            InventorySource::WindowsRegistry => "Windows installed apps",
            InventorySource::WindowsMsix => "Microsoft Store or MSIX",
            InventorySource::MacosBundle => "macOS app bundle",
            InventorySource::Flatpak => "Flatpak",
            InventorySource::Manual => "Added manually",
        };
        let scope = match app.scope {
            InstallScope::User => "Your user only",
            InstallScope::Machine => "All users",
            InstallScope::Unknown => "Unknown",
        };
        let facts = [
            ("Version", Some(app.version.as_deref().unwrap_or("Unknown"))),
            ("Installed for", Some(scope)),
            ("Found in", Some(source)),
            ("Identifier", app.native_id.as_deref()),
            ("Origin", app.origin.as_deref()),
        ];
        egui::Grid::new(("app-facts", &app.id))
            .num_columns(2)
            .min_row_height(22.0)
            .spacing([16.0, 4.0])
            .show(ui, |ui| {
                for (label, value) in facts {
                    if let Some(value) = value {
                        ui.label(RichText::new(label).size(13.0).color(p.muted));
                        ui.add(egui::Label::new(value).truncate())
                            .on_hover_text(value);
                        ui.end_row();
                    }
                }
            });
        if let Some(product) = product {
            ui.add_space(16.0);
            ui.label(RichText::new("Packages").family(theme::semibold()));
            for package in &product.packages {
                ui.hyperlink_to(format!("{}: {}", package.manager, package.id), &package.url);
            }
            caption(
                ui,
                format!("Match source: {}", product.association.label()),
                p,
            );
            caption(
                ui,
                "Package references cross-check source metadata. Community packages may differ from vendor distributions. Executable identity and this device’s requirements still need verification.",
                p,
            );
        }
        ui.add_space(12.0);
        if ui.button("Copy app information").clicked() {
            ui.ctx().copy_text(format!(
                "{}\nPublisher: {}\nVersion: {}",
                app.name,
                app.publisher.as_deref().unwrap_or("Unknown"),
                app.version.as_deref().unwrap_or("Unknown")
            ));
        }
        self.suggestions_view(ui, &app);
        self.library_ai_match(ui, &app);
        if close {
            self.selected_app = None;
        }
    }
}
