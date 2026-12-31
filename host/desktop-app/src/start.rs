//! The first screen and the connect dialog.

use bbench_ingest::{
    link::serial_ports,
    sim::{SCENARIOS, ScenarioInfo},
};
use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, Align2, Color32, Rect, RichText, Sense, Stroke, StrokeKind, Ui, pos2, vec2};
use egui_phosphor::regular as icon;

use crate::{commands::Command, plugins::Plugins};

pub enum Choice {
    Run(Command),
    Connect(String),
}

pub const BAUDS: &[u32] = &[9_600, 38_400, 57_600, 74_880, 115_200, 230_400, 460_800, 921_600, 1_500_000, 3_000_000];

pub struct Connect {
    pub uri: String,
    pub error: Option<String>,
    ports: Vec<(String, String)>,
    listed: f64,
    baud: u32,
    pub plugins: Plugins,
}
impl Default for Connect {
    fn default() -> Self {
        Self { uri: String::new(), error: None, ports: vec![], listed: f64::MIN, baud: 115_200, plugins: Plugins::default() }
    }
}

/// Ports that exist without anything plugged in.
fn built_in(path: &str) -> bool {
    ["Bluetooth", "debug-console", "wlan-debug", "/dev/ttyS"].iter().any(|x| path.contains(x))
}

impl Connect {
    /// Ports come and go while people plug things in.
    fn refresh(&mut self, ui: &Ui) {
        let now = ui.input(|i| i.time);
        if now - self.listed > 1.5 {
            (self.ports, self.listed) = (serial_ports(), now);
            self.ports.sort_by_key(|p| built_in(&p.0));
            self.plugins.refresh();
        }
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(1600));
    }

    /// Every port the system reports, the ones it keeps for itself last.
    fn port_list(&mut self, ui: &mut Ui, theme: &Theme) -> Option<Choice> {
        self.refresh(ui);
        let mut out = None;
        let external = self.ports.partition_point(|p| !built_in(&p.0));
        if external == 0 {
            ui.label(RichText::new("No USB serial port detected. Plug in an adapter or a probe and it appears here.").color(theme.muted));
        }
        for (i, (path, product)) in self.ports.iter().enumerate() {
            if i == external {
                ui.add_space(8.0);
                ui.label(RichText::new("Built into this computer").font(sans(12.0)).color(theme.muted));
            }
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 196.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    let title = if product.is_empty() { path.rsplit('/').next().unwrap_or(path) } else { product };
                    ui.add(egui::Label::new(RichText::new(title).color(theme.text)).truncate());
                    ui.add(egui::Label::new(RichText::new(path).font(mono(11.0)).color(theme.muted)).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Serial console").on_hover_text("Show the text from any serial adapter, timed by this computer").clicked()
                    {
                        out = Some(Choice::Connect(format!("uart://{path}?baud={}", self.baud)));
                    }
                    if ui.button("Probe").on_hover_text("A microcontroller running BaudBench firmware").clicked() {
                        out = Some(Choice::Connect(format!("serial://{path}")));
                    }
                });
            });
        }
        out
    }

    pub fn dialog(&mut self, ctx: &egui::Context, theme: &Theme) -> Option<Option<Choice>> {
        let mut out = None;
        let modal =
            egui::Modal::new(egui::Id::unique("connect")).frame(egui::Frame::popup(&ctx.global_style()).inner_margin(20)).show(ctx, |ui| {
                ui.set_width(520.0);
                self.refresh(ui);
                if self.plugins.is_open() {
                    if ui.button(format!("{}  All connections", icon::ARROW_LEFT)).clicked() {
                        self.plugins.close();
                    }
                    ui.add_space(8.0);
                    if let Some(u) = self.plugins.form(ui, theme) {
                        out = Some(Some(Choice::Connect(u)));
                    }
                } else if let Some(c) = self.everything(ui, theme) {
                    out = Some(Some(c));
                }
                if let Some(e) = &self.error {
                    ui.add_space(4.0);
                    ui.colored_label(theme.error, e);
                }
            });
        if modal.should_close() {
            out = Some(None);
        }
        out
    }

    /// Ports, other hardware, and an address for whatever is left.
    fn everything(&mut self, ui: &mut Ui, theme: &Theme) -> Option<Choice> {
        let mut out = None;
        ui.horizontal(|ui| {
            ui.heading("Connect");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                egui::ComboBox::from_id_salt("baud").selected_text(format!("{} baud", self.baud)).show_ui(ui, |ui| {
                    BAUDS.iter().for_each(|b| {
                        ui.selectable_value(&mut self.baud, *b, b.to_string());
                    });
                });
                ui.label(RichText::new("Console speed").color(theme.muted));
            });
        });
        ui.add_space(6.0);
        let heading = |ui: &mut Ui, text: &str| {
            ui.label(RichText::new(text).font(bold(14.0)));
            ui.add_space(2.0);
        };
        egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 330.0).clamp(160.0, 460.0)).show(ui, |ui| {
            heading(ui, "Serial ports");
            if let Some(c) = self.port_list(ui, theme) {
                out = Some(c);
            }
            ui.add_space(6.0);
            if ui.button(format!("{}  Set up a board as a probe", icon::LIGHTNING)).clicked() {
                out = Some(Choice::Run(Command::Flash));
            }
            ui.add_space(12.0);
            heading(ui, "Instruments and plugins");
            self.plugins.list(ui, theme);
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        ui.label(RichText::new("Or enter an address").color(theme.muted));
        ui.horizontal(|ui| {
            let edit = egui::TextEdit::singleline(&mut self.uri)
                .font(mono(13.0))
                .hint_text("tcp://probe.local:7373")
                .desired_width(ui.available_width() - 90.0)
                .margin(vec2(8.0, 6.0));
            let r = ui.add(edit);
            let enter = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            if (primary(ui, theme, "Connect").clicked() || enter) && !self.uri.trim().is_empty() {
                out = Some(Choice::Connect(self.uri.trim().to_owned()));
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let port = self.ports.first().filter(|p| !built_in(&p.0)).map_or("/dev/ttyUSB0", |p| &p.0);
            for (label, uri) in [
                ("Network probe", "tcp://192.168.1.50:7373".to_owned()),
                ("Board that prints JSON lines", format!("serial://{port}?speaks=lines&baud={}", self.baud)),
            ] {
                if ui.button(RichText::new(label).size(12.0)).clicked() {
                    self.uri = uri;
                }
            }
        });
        out
    }

    /// Shown while the session has no sources.
    pub fn welcome(&mut self, ui: &mut Ui, theme: &Theme) -> Option<Choice> {
        let full = ui.available_rect_before_wrap();
        ui.painter().rect_filled(full, 0.0, theme.mask);
        let mut out = None;
        let width = (full.width() - 64.0).min(1040.0);
        let art_h = (full.height() * 0.42).clamp(150.0, 420.0);
        backdrop(ui, theme, Rect::from_min_max(full.min, pos2(full.right(), full.top() + art_h)));
        let area = Rect::from_min_max(
            pos2(full.center().x - width / 2.0, full.top() + art_h + 12.0),
            pos2(full.center().x + width / 2.0, full.bottom() - 16.0),
        );
        ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
            egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                ui.label(RichText::new("See what the board did, in the order it happened").font(bold(27.0)));
                ui.label(
                    RichText::new("Consoles, logic edges and power rails from every probe, on one clock.")
                        .font(sans(15.0))
                        .color(theme.muted),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if primary(ui, theme, &format!("{}  Connect", icon::PLUGS_CONNECTED)).clicked() {
                        out = Some(Choice::Run(Command::Connect));
                    }
                    if ui.button(format!("{}  Set up a board as a probe", icon::LIGHTNING)).clicked() {
                        out = Some(Choice::Run(Command::Flash));
                    }
                    if ui.button(format!("{}  Open a recording", icon::FOLDER_OPEN)).clicked() {
                        out = Some(Choice::Run(Command::Open));
                    }
                });
                ui.add_space(20.0);
                ui.spacing_mut().item_spacing.x = 48.0;
                ui.columns(2, |c| {
                    c.iter_mut().for_each(|u| u.spacing_mut().item_spacing.x = 8.0);
                    c[0].label(RichText::new("Serial ports").font(bold(15.0)));
                    c[0].add_space(4.0);
                    if let Some(x) = self.port_list(&mut c[0], theme) {
                        out = Some(x);
                    }
                    c[1].label(RichText::new("No hardware? Run a simulated board").font(bold(15.0)));
                    c[1].add_space(4.0);
                    c[1].spacing_mut().item_spacing.y = 2.0;
                    for (i, s) in SCENARIOS.iter().enumerate() {
                        if scenario_row(&mut c[1], theme, s).clicked() {
                            out = Some(Choice::Run(Command::Simulate(i)));
                        }
                    }
                });
            });
        });
        out
    }
}

pub fn primary(ui: &mut Ui, theme: &Theme, text: &str) -> egui::Response {
    // Neutral, so that color is left to data and state: white in the dark theme, black in the light one.
    let fill = if theme.dark { theme.text } else { egui::Color32::from_gray(0x0E) };
    let r = ui.add(egui::Button::new(RichText::new(text).font(bold(13.5)).color(theme.mask)).fill(fill));
    theme.hover(ui, &r, theme.mask, 6);
    r
}

fn scenario_row(ui: &mut Ui, theme: &Theme, s: &ScenarioInfo) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 46.0), Sense::click());
    let p = ui.painter_at(r);
    if resp.hovered() || resp.has_focus() {
        p.rect_filled(r, 6.0, theme.raised);
    }
    p.text(
        r.left_center() + vec2(18.0, 0.0),
        Align2::CENTER_CENTER,
        icon::PLAY,
        sans(15.0),
        if resp.hovered() { theme.gold } else { theme.muted },
    );
    p.text(pos2(r.left() + 38.0, r.top() + 14.0), Align2::LEFT_CENTER, s.title, sans(13.5), theme.text);
    p.text(pos2(r.left() + 38.0, r.top() + 32.0), Align2::LEFT_CENTER, s.blurb, sans(12.0), theme.muted);
    resp.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The product in one picture: a rail dips, reset falls, the console speaks.
fn backdrop(ui: &Ui, theme: &Theme, r: Rect) {
    let p = ui.painter_at(r);
    let mut x = r.left() + 40.0;
    while x < r.right() {
        p.vline(x, r.y_range(), Stroke::new(1.0, theme.grid));
        x += 80.0;
    }
    let h = r.height();
    let at = |fx: f32, fy: f32| pos2(r.left() + r.width() * fx, r.top() + h * fy);
    let rail: Vec<_> = (0..=400)
        .map(|i| {
            let x = i as f32 / 400.0;
            let dip = if x < 0.36 {
                0.0
            } else if x < 0.44 {
                1.0 - (-(x - 0.36) * 60.0).exp()
            } else {
                (-(x - 0.44) * 34.0).exp()
            };
            at(x, 0.22 + dip * 0.24 + (x * 700.0).sin() * 0.0022)
        })
        .collect();
    let (rst, up) = (0.425, 0.74);
    let line = |pts: Vec<egui::Pos2>, c: Color32| {
        p.line(pts.clone(), Stroke::new(8.0, c.gamma_multiply(0.10)));
        p.line(pts, Stroke::new(2.0, c));
    };
    line(rail, theme.rail(1));
    line(vec![at(0.0, 0.58), at(rst, 0.58), at(rst, 0.72), at(up, 0.72), at(up, 0.58), at(1.0, 0.58)], theme.probe(0));
    let bar = |a: f32, b: f32, text: &str, c: Color32| {
        let q = Rect::from_min_max(at(a, 0.84), at(b, 0.96));
        p.rect(q, 3.0, c.gamma_multiply(0.16), Stroke::new(1.0, c.gamma_multiply(0.5)), StrokeKind::Inside);
        p.with_clip_rect(q).text(q.left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, text, mono(12.0), c);
    };
    bar(0.05, 0.34, "I (1202) wifi: starting radio calibration", theme.muted);
    bar(0.76, 0.985, "rst:0xf (BROWNOUT_RST)", theme.critical);
    let thread = |a: egui::Pos2, b: egui::Pos2| {
        let k = vec2(0.0, (b.y - a.y) * 0.5);
        p.add(egui::epaint::CubicBezierShape::from_points_stroke(
            [a, a + k, b - k, b],
            false,
            Color32::TRANSPARENT,
            Stroke::new(2.0, theme.gold),
        ));
    };
    thread(at(0.375, 0.37), at(rst, 0.65));
    thread(at(rst, 0.65), at(0.76, 0.90));
    for q in [at(0.375, 0.37), at(rst, 0.65), at(0.76, 0.90)] {
        p.circle(q, 4.5, theme.gold, Stroke::new(2.0, theme.mask));
    }
}
