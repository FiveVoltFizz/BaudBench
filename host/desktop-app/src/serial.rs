//! The whole window as one serial console, for sessions that hold nothing else.
//! Also the console controls the docked tab shares with it.

use crate::{decode, start::BAUDS};
use bbench_ingest::{Engine, Session, decode::Decoders, record::LinkState, session::StreamData, store::Severity};
use bbench_timeline::{
    Theme, View,
    console::{Console, TimeMode},
    theme::*,
};
use eframe::egui::{self, Align, Color32, Frame, Layout, Margin, Panel, RichText, Sense, Stroke, Ui, vec2};
use egui_phosphor::regular as icon;

/// What is being typed to the board.
#[derive(Default)]
pub struct Input {
    pub text: String,
    /// The field took the keyboard once; after that focus is the user's business.
    focused: bool,
}

impl Input {
    /// Sends the line when Enter is pressed in `r`.
    pub fn submit(&mut self, ui: &Ui, r: &egui::Response, e: &Engine, source: usize, channel: u8) {
        if r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            e.write_uart(source, channel, format!("{}\r", self.text).as_bytes());
            self.text.clear();
            r.request_focus();
        }
    }
}

pub fn filter_box(ui: &mut Ui, c: &mut Console, width: f32) {
    let edit = egui::TextEdit::singleline(&mut c.filter).hint_text(format!("{}  Filter", icon::FUNNEL));
    ui.add(edit.desired_width(width).margin(vec2(8.0, 4.0)));
}

pub fn level_box(ui: &mut Ui, c: &mut Console) {
    let level = [(Severity::Info, "Everything"), (Severity::Warning, "Warnings and up"), (Severity::Error, "Errors only")];
    let now = level.iter().find(|l| l.0 == c.min_severity).map_or("", |l| l.1);
    egui::ComboBox::from_id_salt("level").width(130.0).selected_text(now).show_ui(ui, |ui| {
        level.iter().for_each(|l| {
            ui.selectable_value(&mut c.min_severity, l.0, l.1);
        });
    });
}

pub fn time_box(ui: &mut Ui, c: &mut Console, cursor: &str) {
    time_choice(ui, &mut c.time, cursor);
}
pub fn time_choice(ui: &mut Ui, time: &mut TimeMode, cursor: &str) {
    let times = [(TimeMode::Session, "Session time"), (TimeMode::Delta, "Since last row"), (TimeMode::Cursor, cursor)];
    let now = times.iter().find(|l| l.0 == *time).map_or("", |l| l.1);
    egui::ComboBox::from_id_salt("time").width(120.0).selected_text(now).show_ui(ui, |ui| {
        times.iter().for_each(|l| {
            ui.selectable_value(time, l.0, l.1);
        });
    });
}

fn state(theme: &Theme, state: LinkState, live: bool) -> (Color32, &'static str) {
    match state {
        _ if !live => (theme.muted, "Recorded"),
        LinkState::Up => (theme.ok, "Connected"),
        LinkState::Connecting => (theme.warning, "Connecting"),
        LinkState::Down => (theme.error, "Not connected, retrying"),
        LinkState::Closed => (theme.muted, "Disconnected"),
    }
}

/// The device name, also before the port has opened for the first time.
fn port_name(name: &str) -> &str {
    let path = name.split_once("://").map_or(name, |x| x.1);
    path.split('?').next().unwrap_or(path).rsplit('/').next().unwrap_or(path)
}

pub fn show(
    ui: &mut Ui,
    s: &Session,
    d: &Decoders,
    engine: Option<&Engine>,
    view: &mut View,
    console: &mut Console,
    input: &mut Input,
    theme: &Theme,
) {
    let bar = |y| Frame::new().fill(theme.panel).inner_margin(Margin::symmetric(14, y));
    Panel::top("serial-header").frame(bar(7)).show(ui, |ui| header(ui, s, engine, view, console, theme));

    let uart = |i: usize| s.sources[i].streams.iter().find(|x| matches!(x.data, StreamData::Uart(_)));
    let target = engine.and_then(|e| s.shown().filter(|(_, x)| x.can_transmit()).find_map(|(i, _)| Some((e, i, uart(i)?.id))));
    if let Some((e, source, channel)) = target {
        let src = &s.sources[source];
        Panel::bottom("serial-input").frame(bar(9)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let up = src.state == LinkState::Up;
                let (r, _) = ui.allocate_exact_size(vec2(14.0, ui.spacing().interact_size.y), Sense::hover());
                let k = Stroke::new(2.0, if up { theme.gold } else { theme.faint });
                let c = r.center();
                ui.painter().line(vec![c + vec2(-2.5, -5.0), c + vec2(2.5, 0.0), c + vec2(-2.5, 5.0)], k);
                let hint = if up { format!("Send a line to {}", port_name(&src.name)) } else { "The port is not connected".into() };
                let edit = egui::TextEdit::singleline(&mut input.text)
                    .font(mono(13.5))
                    .hint_text(hint)
                    .frame(Frame::NONE)
                    .desired_width(f32::INFINITY)
                    .align(egui::Align2::LEFT_CENTER)
                    .min_size(vec2(0.0, 26.0))
                    .margin(vec2(2.0, 4.0));
                // A line typed now would go out whenever the port came back.
                let r = ui.add_enabled(up, edit);
                if up && !std::mem::replace(&mut input.focused, true) {
                    r.request_focus();
                }
                input.submit(ui, &r, e, source, channel);
            });
        });
    }

    egui::CentralPanel::default().frame(Frame::new().fill(theme.mask)).show(ui, |ui| {
        if !console.show_full(ui, s, d, view, theme, engine.is_some()) {
            empty(ui, s, engine.is_some(), console, theme);
        }
    });
}

fn header(ui: &mut Ui, s: &Session, engine: Option<&Engine>, view: &mut View, console: &mut Console, theme: &Theme) {
    ui.horizontal(|ui| {
        // The controls keep their place; the ports share what is left.
        let ports = ui.available_width() - 620.0;
        let height = ui.spacing().interact_size.y;
        ui.allocate_ui_with_layout(vec2(ports, height), Layout::left_to_right(Align::Center), |ui| {
            ui.set_min_width(ports);
            egui::ScrollArea::horizontal().show(ui, |ui| {
                for (i, src) in s.shown() {
                    ui.push_id(i, |ui| {
                        let (color, text) = state(theme, src.state, engine.is_some());
                        let (r, dot) = ui.allocate_exact_size(vec2(16.0, height), Sense::hover());
                        ui.painter().circle_filled(r.center(), 7.0, color.gamma_multiply(0.18));
                        ui.painter().circle_filled(r.center(), 4.0, color);
                        let why = if src.state == LinkState::Down { format!("{text}. {}", src.detail) } else { text.into() };
                        dot.on_hover_text(&why);
                        ui.label(RichText::new(port_name(&src.name)).font(bold(14.0))).on_hover_text(&why);
                        for st in &src.streams {
                            let StreamData::Uart(u) = &st.data else { continue };
                            let label = RichText::new(format!("{} baud", u.baud)).color(theme.muted);
                            let Some(e) = engine.filter(|_| src.state == LinkState::Up) else {
                                ui.label(label);
                                continue;
                            };
                            egui::ComboBox::from_id_salt(("baud", st.id)).selected_text(label).show_ui(ui, |ui| {
                                for &b in BAUDS {
                                    if ui.selectable_label(b == u.baud, b.to_string()).clicked() && b != u.baud {
                                        e.set_baud(i, st.id, b);
                                    }
                                }
                            });
                        }
                        if let Some(e) = engine.filter(|_| src.state != LinkState::Closed) {
                            let b = egui::Button::new(RichText::new(icon::PLUGS).size(15.0).color(theme.muted)).frame(false);
                            let r = ui.add(b);
                            theme.hover_icon(ui, &r);
                            if r.on_hover_text("Disconnect").clicked() {
                                e.disconnect(i);
                            }
                        }
                        ui.add_space(12.0);
                    });
                }
            });
        });
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            time_box(ui, console, "From selected line");
            level_box(ui, console);
            decode::serial_box(ui, view);
            filter_box(ui, console, 170.0);
        });
    });
}

/// Says why there is nothing to read, and what to try.
fn empty(ui: &mut Ui, s: &Session, live: bool, console: &Console, theme: &Theme) {
    let filtered = !console.filter.trim().is_empty() || console.min_severity != Severity::Info;
    let down = s.shown().map(|x| x.1).find(|x| x.state == LinkState::Down);
    let up = s.shown().any(|(_, x)| x.state == LinkState::Up);
    let silent = s.shown().flat_map(|(_, x)| &x.streams).all(|x| matches!(&x.data, StreamData::Uart(u) if u.data.is_empty()));
    let (glyph, color, title, detail) = if filtered && !silent {
        (icon::FUNNEL, theme.muted, "No line matches this filter".to_owned(), String::new())
    } else if !live {
        (icon::TERMINAL_WINDOW, theme.muted, "This recording has no console text".into(), String::new())
    } else if let Some(d) = down {
        (
            icon::PLUGS,
            theme.error,
            format!("Cannot open {}", port_name(&d.name)),
            format!("{}. Still trying.", d.detail.trim_end_matches('.')),
        )
    } else if up && silent {
        let tip = "Reset the board to see it start. If the text comes out garbled, change the baud rate above.";
        (icon::TERMINAL_WINDOW, theme.gold, "Connected, waiting for the first line".into(), tip.into())
    } else if up {
        (icon::TERMINAL_WINDOW, theme.gold, "Receiving, but nothing readable yet".into(), "Check the baud rate above.".into())
    } else if s.shown().all(|(_, x)| x.state == LinkState::Closed) {
        (icon::PLUGS, theme.muted, "Disconnected".into(), String::new())
    } else {
        (icon::PLUGS_CONNECTED, theme.gold, "Opening the port".into(), String::new())
    };
    ui.vertical_centered(|ui| {
        ui.add_space((ui.available_height() * 0.4 - 50.0).max(8.0));
        ui.label(RichText::new(glyph).size(38.0).color(color));
        ui.add_space(6.0);
        ui.label(RichText::new(title).font(bold(17.0)));
        ui.label(RichText::new(detail).color(theme.muted));
    });
    ui.painter().hline(ui.max_rect().x_range(), ui.max_rect().top(), Stroke::new(1.0, theme.line));
}

#[cfg(test)]
mod tests {
    #[test]
    fn port_names() {
        assert_eq!(super::port_name("uart:///dev/cu.usbserial-1420?baud=9600"), "cu.usbserial-1420");
        assert_eq!(super::port_name("uart://COM5?baud=9600"), "COM5");
        assert_eq!(super::port_name("cu.usbserial-1420"), "cu.usbserial-1420");
    }
}
