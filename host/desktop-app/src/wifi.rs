//! Tell a probe on a cable which network to join.

use bbench_ingest::{Engine, Session};
use bbench_protocol::{NetStatus, net_state};
use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, Key, RichText, Ui, vec2};
use egui_phosphor::regular as icon;

use crate::start::primary;

pub fn status(n: NetStatus) -> String {
    match n.state {
        net_state::OFF => "not set up".into(),
        net_state::JOINING => "joining…".into(),
        net_state::ONLINE => std::net::Ipv4Addr::from(n.ip).to_string(),
        _ => "cannot join, retrying".into(),
    }
}

pub enum Done {
    Close,
    /// Leave the cable and continue at this address.
    Switch(usize, String),
}

pub struct Wifi {
    source: usize,
    ssid: String,
    password: String,
    error: Option<&'static str>,
    /// Restarts seen when the settings were sent, until the probe reports back.
    sent: Option<u32>,
}

impl Wifi {
    pub fn new(source: usize) -> Self {
        Self { source, ssid: String::new(), password: String::new(), error: None, sent: None }
    }

    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme, s: &Session, e: &Engine) -> Option<Done> {
        let src = s.sources.get(self.source)?;
        let mut done = None;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("wifi")).frame(frame).show(ctx, |ui| {
            ui.set_width(400.0);
            ui.heading("Wi-Fi");
            ui.add_space(2.0);
            let online = src.network_uri();
            // The old status stands until the probe has restarted with the new settings.
            if self.sent.is_some_and(|n| src.reboots > n || src.net.is_some_and(|n| n.state == net_state::JOINING)) {
                self.sent = None;
            }
            let (text, color) = match (src.net, self.sent) {
                (_, Some(_)) => (format!("Sending to {}…", src.name), theme.muted),
                (Some(n), _) if n.state == net_state::ONLINE => (format!("{} is online at {}", src.name, status(n)), theme.ok),
                (Some(n), _) if n.state == net_state::JOINING => (format!("{} is joining…", src.name), theme.warning),
                (Some(n), _) if n.state == net_state::FAILED => {
                    ("Cannot join. Check the name and password, and that the network is 2.4 GHz.".into(), theme.error)
                }
                _ => (format!("{} is not on a network yet.", src.name), theme.muted),
            };
            ui.label(RichText::new(text).color(color));
            if let (Some(uri), None) = (&online, self.sent) {
                ui.horizontal(|ui| {
                    if ui.button(format!("{}  Switch to Wi-Fi", icon::WIFI_HIGH)).clicked() {
                        done = Some(Done::Switch(self.source, uri.clone()));
                    }
                    if ui.button(format!("{}  Copy address", icon::COPY)).clicked() {
                        ui.copy_text(uri.clone());
                    }
                });
            }
            ui.add_space(10.0);
            let mut enter = false;
            let mut field = |ui: &mut Ui, label: &str, value: &mut String, secret: bool| {
                let l = ui.label(RichText::new(label).font(sans(12.5)).color(theme.muted));
                let edit = egui::TextEdit::singleline(value).password(secret).desired_width(f32::INFINITY).margin(vec2(8.0, 6.0));
                let r = ui.add(edit).labelled_by(l.id);
                enter |= r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            };
            field(ui, "Network name", &mut self.ssid, false);
            field(ui, "Password, empty if the network is open", &mut self.password, true);
            if let Some(e) = self.error {
                ui.colored_label(theme.error, e);
            }
            ui.add_space(4.0);
            let small = |t: &str| RichText::new(t).font(sans(12.0)).color(theme.muted);
            ui.label(small("Stored unencrypted on the probe. Anyone on that network can read what it captures."));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let join = primary(ui, theme, "Join").clicked() || enter;
                if join && self.ssid.is_empty() {
                    self.error = Some("Enter the network's name");
                } else if join {
                    self.send(e, src.reboots);
                }
                if src.net.is_some_and(|n| n.state != net_state::OFF) && ui.button("Forget network").clicked() {
                    (self.ssid, self.password) = Default::default();
                    self.send(e, src.reboots);
                    self.sent = None;
                }
                if ui.button("Close").clicked() {
                    done = Some(Done::Close);
                }
            });
        });
        if modal.should_close() {
            done = Some(Done::Close);
        }
        done
    }

    fn send(&mut self, e: &Engine, reboots: u32) {
        self.error = e.set_network(self.source, &self.ssid, &self.password).err();
        if self.error.is_none() {
            self.password.clear();
            self.sent = Some(reboots);
        }
    }
}
