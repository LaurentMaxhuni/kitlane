use super::view::{caption, primary, wide};
use super::*;
use crate::theme;
use egui::{Frame, RichText, Vec2};

impl KitlaneApp {
    pub(super) fn clear_account(&mut self) {
        self.account = None;
        self.peers.clear();
        self.paired_devices.clear();
        self.plans.clear();
        self.pairing = None;
        self.removing_device = None;
        self.pairing_transition = None;
        self.sync = SyncUi::default();
        self.claude.sign_out();
    }
    pub(super) fn sign_in_view(&mut self, ui: &mut egui::Ui) {
        let p = theme::palette(self.dark);
        egui::CentralPanel::default()
            .frame(Frame::new().fill(p.bg).inner_margin(16))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .animated(!self.settings.reduced_motion)
                    .show(ui, |ui| {
                        ui.add_space((ui.available_height() * 0.5 - 170.0).max(0.0));
                        ui.horizontal(|ui| {
                            let width = ui.available_width().min(340.0);
                            ui.add_space(((ui.available_width() - width) / 2.0).max(0.0));
                            ui.vertical(|ui| {
                                ui.set_width(width);
                                ui.add(
                                    egui::Image::from_bytes(
                                        "bytes://kitlane-app-icon",
                                        include_bytes!("../../design-system/assets/icons/app-icon-128.png"),
                                    )
                                    .fit_to_exact_size(Vec2::splat(48.0)),
                                );
                                ui.add_space(12.0);
                                ui.heading("Sign in to Kitlane");
                                ui.label(RichText::new("Use the same Google account on each computer you want to connect.").color(p.muted));
                                ui.add_space(16.0);
                                ui.scope(|ui| {
                                    if self.auth_busy {
                                        ui.horizontal_wrapped(|ui| {
                                            theme::activity(ui);
                                            ui.label(if self.signing_in {
                                                "Finish signing in in your browser"
                                            } else {
                                                "Checking your saved account…"
                                            });
                                        });
                                        if self.signing_in && ui.button("Cancel sign-in").clicked()
                                            && let Some(worker) = &self.worker
                                        {
                                            worker.cancel_sign_in();
                                        }
                                    } else {
                                        let ready = self.worker.is_some() && self.device.is_some();
                                        let response = wide(ui, ready, primary("Continue with Google", p, ready));
                                        theme::feedback(ui, &response);
                                        if response.clicked() && let Some(worker) = &self.worker {
                                            match worker.try_send(Command::SignIn) {
                                                Ok(()) => {
                                                    self.auth_busy = true;
                                                    self.signing_in = true;
                                                    self.error = None;
                                                }
                                                Err(_) => self.error = Some("Sign-in could not start. Try again.".into()),
                                            }
                                        }
                                    }
                                    if let Some(error) = &self.error {
                                        ui.colored_label(p.danger_text, error);
                                    }
                                    ui.add_space(8.0);
                                    caption(ui, "Your app list stays on this computer until you choose Sync.", p);
                                });
                            });
                        });
                    });
            });
    }
}
