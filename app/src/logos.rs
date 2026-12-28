use crate::theme::Palette;
use eframe::egui;
use kitlane_core::{catalog::MatchOutcome, model::InstalledApp};

/// Fixed vendor associations only. Unknown metadata uses a local initial tile.
fn asset(
    app: &InstalledApp,
    matched: Option<&MatchOutcome>,
) -> Option<(&'static str, &'static [u8], &'static str)> {
    let id = match matched {
        Some(MatchOutcome::Matched(product)) => product.id.as_str(),
        _ if app.name == "Blender" && app.publisher.as_deref() == Some("Blender Foundation") => {
            "blender"
        }
        _ => return None,
    };
    match id {
        "visual-studio-code" => Some((
            "vscode.png",
            include_bytes!("../assets/programs/visual-studio-code.png"),
            "https://code.visualstudio.com/",
        )),
        "vlc-media-player" => Some((
            "vlc.svg",
            include_bytes!("../assets/programs/vlc.svg"),
            "https://www.videolan.org/vlc/",
        )),
        "notepad-plus-plus" => Some((
            "notepad.svg",
            include_bytes!("../assets/programs/notepad-plus-plus.svg"),
            "https://notepad-plus-plus.org/",
        )),
        "blender" => Some((
            "blender.svg",
            include_bytes!("../assets/programs/blender.svg"),
            "https://www.blender.org/",
        )),
        _ => None,
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    app: &InstalledApp,
    matched: Option<&MatchOutcome>,
    p: &Palette,
    local: Option<&super::native_icons::LocalIcon>,
) {
    // Every logo sits in the same square, so names line up whatever the artwork's shape.
    ui.allocate_ui_with_layout(
        egui::Vec2::splat(SLOT),
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
        |ui| {
            ui.set_min_size(egui::Vec2::splat(SLOT));
            artwork(ui, app, matched, p, local);
        },
    );
}

const SLOT: f32 = 32.0;

fn artwork(
    ui: &mut egui::Ui,
    app: &InstalledApp,
    matched: Option<&MatchOutcome>,
    p: &Palette,
    local: Option<&super::native_icons::LocalIcon>,
) {
    if let Some(local) = local {
        ui.add(
            egui::Image::from_bytes(local.uri.clone(), local.bytes.clone())
                .fit_to_exact_size(egui::vec2(28.0, 28.0))
                .maintain_aspect_ratio(true),
        )
        .on_hover_text("Icon from this installed program");
    } else if let Some((id, bytes, url)) =
        // Blender's bundled artwork is a wide wordmark, unreadable at this size.
        asset(app, matched).filter(|(id, ..)| *id != "blender.svg")
    {
        // Some artwork is dark line art, so it always sits on white.
        ui.painter()
            .rect_filled(ui.max_rect().shrink(1.0), 7, egui::Color32::WHITE);
        let response = ui
            .add(
                egui::Image::from_bytes(format!("bytes://program/{id}"), bytes)
                    .max_size(egui::vec2(24.0, 24.0))
                    .maintain_aspect_ratio(true)
                    .sense(egui::Sense::click()),
            )
            .on_hover_text("Open the official program website");
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::WidgetType::Link,
                true,
                format!("{} official website", app.name),
            )
        });
        if response.clicked() {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    } else {
        let (rect, _) = ui.allocate_exact_size(egui::Vec2::splat(SLOT), egui::Sense::hover());
        ui.painter().rect_filled(rect.shrink(1.0), 7, p.selected);
        let initial = app.name.chars().next().unwrap_or('?').to_uppercase();
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            initial.to_string(),
            egui::FontId::new(14.0, crate::theme::semibold()),
            p.text,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kitlane_core::{
        catalog::Catalog,
        model::{InstallScope, InventorySource},
    };

    #[test]
    fn unknown_names_and_unreviewed_publishers_do_not_get_vendor_logos() {
        let mut app = InstalledApp {
            id: "test".into(),
            name: "VLC media player".into(),
            publisher: Some("Someone else".into()),
            version: None,
            scope: InstallScope::User,
            source: InventorySource::WindowsRegistry,
            native_id: None,
            origin: None,
        };
        let catalog = Catalog::bundled().unwrap();
        assert!(asset(&app, Some(&catalog.match_app(&app))).is_none());
        app.publisher = Some("VideoLAN".into());
        assert_eq!(
            asset(&app, Some(&catalog.match_app(&app))).unwrap().0,
            "vlc.svg"
        );
        app.name = "Blender".into();
        assert!(asset(&app, None).is_none());
    }
}
