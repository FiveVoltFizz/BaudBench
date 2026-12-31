//! The Decode tab: which lines form a bus, and how to read it.

use crate::start::BAUDS;
use bbench_ingest::{
    Engine, Session,
    decode::{self, Decoder, Decoders, Format, Parity, Protocol, Spi, Uart},
    session::StreamData,
    store::Severity,
};
use bbench_timeline::{Theme, View, theme::*, timeline::bus_place};
use eframe::egui::{self, ComboBox, DragValue, RichText, ScrollArea, Sense, Ui, vec2};
use egui_phosphor::regular as icon;

const KINDS: [&str; 5] = ["I²C", "SPI", "UART", "Ethernet MDIO", "Ethernet MII"];

fn kind(p: &Protocol) -> usize {
    match p {
        Protocol::I2c { .. } => 0,
        Protocol::Spi(_) => 1,
        Protocol::Uart(_) => 2,
        Protocol::Mdio { .. } => 3,
        Protocol::Mii { .. } | Protocol::Port => 4,
    }
}

/// A decoder of this kind on the lines whose names fit, else on the first ones.
fn preset(k: usize, names: &[String], taken: &[Protocol]) -> Protocol {
    let fits = decode::suggest(names).into_iter().filter(|p| kind(p) == k).find(|p| !taken.iter().any(|t| t.lines() == p.lines()));
    let line = |i: usize| i.min(names.len().saturating_sub(1));
    fits.unwrap_or(match k {
        0 => Protocol::I2c { scl: line(0), sda: line(1) },
        1 => Protocol::Spi(Spi {
            clk: line(0),
            mosi: Some(line(1)),
            miso: (names.len() > 2).then_some(2),
            cs: (names.len() > 3).then_some(3),
            mode: None,
            bits: 8,
            lsb_first: false,
            cs_high: false,
        }),
        2 => Protocol::Uart(Uart::new(line(0))),
        3 => Protocol::Mdio { mdc: line(0), mdio: line(1) },
        _ => Protocol::Mii { clk: line(0), dv: line(1), data: [2, 3, 4, 5].map(line) },
    })
}

fn row(ui: &mut Ui, theme: &Theme, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.horizontal(|ui| {
        let (r, _) = ui.allocate_exact_size(vec2(82.0, 24.0), Sense::hover());
        ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, label, sans(12.5), theme.muted);
        add(ui);
    });
}

fn choose<T: PartialEq + Copy>(ui: &mut Ui, id: &str, now: &mut T, list: &[(T, String)]) {
    let text = list.iter().find(|x| x.0 == *now).map_or(String::new(), |x| x.1.clone());
    ComboBox::from_id_salt(id).width((ui.available_width() - 8.0).clamp(60.0, 150.0)).selected_text(text).show_ui(ui, |ui| {
        list.iter().for_each(|(v, t)| _ = ui.selectable_value(now, *v, t));
    });
}

/// Hex, decimal, binary or ASCII, side by side.
/// `now` is `None` while several buses differ. Returns the format that was clicked.
pub fn format_buttons(ui: &mut Ui, theme: &Theme, now: Option<Format>) -> Option<Format> {
    let mut picked = None;
    ui.spacing_mut().item_spacing.x = 3.0;
    ui.spacing_mut().button_padding.x = 7.0;
    for (v, short) in Format::ALL.into_iter().zip(["Hex", "Dec", "Bin", "ASCII"]) {
        let on = now == Some(v);
        let text = RichText::new(short).font(sans(12.5)).color(if on { theme.gold } else { theme.muted });
        let fill = if on { theme.gold.gamma_multiply(0.16) } else { theme.raised };
        let r = ui.add(egui::Button::new(text).fill(fill));
        theme.hover(ui, &r, theme.text, 6);
        if r.clicked() {
            picked = Some(v);
        }
    }
    picked
}

/// How the bytes of serial ports are shown.
pub fn serial_box(ui: &mut Ui, view: &mut View) {
    let name = |f: Format| if f == Format::Ascii { "Text" } else { f.name() };
    let r = ComboBox::from_id_salt("serial-format").width(76.0).selected_text(name(view.serial)).show_ui(ui, |ui| {
        for f in [Format::Ascii, Format::Hex, Format::Dec, Format::Bin] {
            ui.selectable_value(&mut view.serial, f, name(f));
        }
    });
    r.response.on_hover_text("Show serial data as text, or every byte as a number");
}

pub fn show(ui: &mut Ui, s: &Session, engine: Option<&Engine>, d: &mut Decoders, view: &mut View, theme: &Theme) {
    let ports: Vec<(usize, usize, String)> = s
        .shown()
        .flat_map(|(i, x)| x.streams.iter().enumerate().map(move |(j, st)| (i, j, x, st)))
        .filter(|x| matches!(x.3.data, StreamData::Gpio(_)))
        .map(|(i, j, x, _)| (i, j, x.name.clone()))
        .collect();
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.add_space(2.0);
        if let Some(&(source, stream, _)) = ports.first() {
            let add = RichText::new(format!("{}  Add a decoder", icon::PLUS));
            ui.menu_button(add, |ui| {
                for (k, name) in KINDS.iter().enumerate() {
                    if ui.button(*name).clicked() {
                        let StreamData::Gpio(g) = &s.sources[source].streams[stream].data else { continue };
                        let taken: Vec<_> =
                            d.buses.iter().filter(|b| (b.source, b.stream) == (source, stream)).map(Decoder::protocol).collect();
                        let id = d.add(source, stream, preset(k, &g.names, &taken));
                        ui.data_mut(|d| d.insert_temp(fold_id(id), true));
                        ui.close();
                    }
                }
            });
        } else {
            let text = "Buses are decoded from logic lines. Connect a probe or logic analyzer to read SPI, I²C, UART or Ethernet management traffic.";
            ui.label(RichText::new(text).color(theme.muted));
        }
        ui.add_space(6.0);
        let shown = |b: &Decoder| s.is_shown(b.source);
        let (mut remove, mut changed, several) = (None, false, d.buses.iter().filter(|b| shown(b)).count() > 1);
        for b in d.buses.iter_mut().filter(|b| shown(b)) {
            ui.push_id(b.id, |ui| {
                let before = (b.protocol(), b.format, b.source, b.stream);
                egui::Frame::new().fill(theme.grid).corner_radius(8).inner_margin(egui::Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 4.0;
                    if card(ui, s, b, &ports, several, view, theme) {
                        remove = Some(b.id);
                    }
                });
                changed |= before != (b.protocol(), b.format, b.source, b.stream);
            });
            ui.add_space(8.0);
        }
        if let Some(id) = remove {
            d.remove(id);
        } else if changed {
            d.touch();
        }
        let serial = |x: &bbench_ingest::session::Stream| matches!(x.data, StreamData::Uart(_));
        if s.shown().flat_map(|(_, x)| &x.streams).any(serial) {
            ui.add_space(4.0);
            ui.label(RichText::new("Serial ports").font(bold(13.5)));
            row(ui, theme, "Show as", |ui| serial_box(ui, view));
            for (i, src) in s.shown() {
                for st in &src.streams {
                    let StreamData::Uart(u) = &st.data else { continue };
                    row(ui, theme, &st.name, |ui| {
                        let mut baud = u.baud;
                        let Some(e) = engine else {
                            ui.label(format!("{baud} baud"));
                            return;
                        };
                        let mut list: Vec<_> = BAUDS.iter().map(|b| (*b, format!("{b} baud"))).collect();
                        if !BAUDS.contains(&baud) {
                            list.push((baud, format!("{baud} baud")));
                        }
                        choose(ui, &format!("baud{i}-{}", st.id), &mut baud, &list);
                        if baud != u.baud {
                            e.set_baud(i, st.id, baud);
                        }
                    });
                }
            }
        }
    });
}

fn fold_id(decoder: usize) -> egui::Id {
    egui::Id::unique(("decoder-open", decoder))
}

/// Returns whether to remove the decoder.
fn card(
    ui: &mut Ui,
    s: &Session,
    b: &mut Decoder,
    ports: &[(usize, usize, String)],
    several: bool,
    view: &mut View,
    theme: &Theme,
) -> bool {
    let mut remove = false;
    let Some(StreamData::Gpio(g)) = s.sources.get(b.source).and_then(|x| x.streams.get(b.stream)).map(|x| &x.data) else { return true };
    let places: Vec<_> = (0..b.rows()).map(|r| bus_place(b, r)).collect();
    let mut p = b.protocol();
    // With many buses, each folds to its name, format and state until it is opened.
    let fold = fold_id(b.id);
    let mut open = ui.data(|d| d.get_temp(fold)).unwrap_or(!several);
    ui.horizontal(|ui| {
        let mut k = kind(&p);
        let title = RichText::new(KINDS[k]).font(bold(13.5)).color(theme.probe(b.source));
        ComboBox::from_id_salt("kind").width(136.0).selected_text(title).show_ui(ui, |ui| {
            KINDS.iter().enumerate().for_each(|(i, n)| _ = ui.selectable_value(&mut k, i, *n));
        });
        if k != kind(&p) {
            p = preset(k, &g.names, &[]);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let tool = |ui: &mut Ui, glyph: &str, hint: &str| {
                let r = ui.add(egui::Button::new(RichText::new(glyph).size(15.0).color(theme.muted)).frame(false));
                theme.hover_icon(ui, &r);
                r.on_hover_text(hint).clicked()
            };
            remove = tool(ui, icon::TRASH, "Remove this decoder");
            let caret = if open { icon::CARET_UP } else { icon::CARET_DOWN };
            if tool(ui, caret, "Show or hide the settings") {
                open = !open;
            }
            ui.data_mut(|d| d.insert_temp(fold, open));
            let hidden = places.iter().all(|x| view.hidden.contains(x));
            if tool(ui, if hidden { icon::EYE_SLASH } else { icon::EYE }, "Show or hide its lane") {
                for x in &places {
                    if hidden {
                        view.hidden.remove(x)
                    } else {
                        view.hidden.insert(*x)
                    };
                }
            }
        });
    });
    if !open {
        format_row(ui, theme, b);
        status(ui, b, theme);
        return remove;
    }
    if ports.len() > 1 {
        row(ui, theme, "Probe", |ui| {
            let mut at = (b.source, b.stream);
            choose(ui, "probe", &mut at, &ports.iter().map(|x| ((x.0, x.1), x.2.clone())).collect::<Vec<_>>());
            if at != (b.source, b.stream) {
                (b.source, b.stream) = at;
                if let StreamData::Gpio(g) = &s.sources[at.0].streams[at.1].data {
                    p = preset(kind(&p), &g.names, &[]);
                }
                b.restart();
            }
        });
    }
    let names: Vec<(usize, String)> = g.names.iter().cloned().enumerate().collect();
    let maybe: Vec<(Option<usize>, String)> =
        [(None, "Not connected".to_owned())].into_iter().chain(names.iter().map(|x| (Some(x.0), x.1.clone()))).collect();
    let line = |ui: &mut Ui, label: &str, v: &mut usize| row(ui, theme, label, |ui| choose(ui, label, v, &names));
    let opt = |ui: &mut Ui, label: &str, v: &mut Option<usize>| row(ui, theme, label, |ui| choose(ui, label, v, &maybe));
    let order = [(false, "LSB first".to_owned()), (true, "MSB first".to_owned())];
    let measured = b.measured().filter(|_| p == b.protocol());
    match &mut p {
        Protocol::I2c { scl, sda } => {
            line(ui, "SCL", scl);
            line(ui, "SDA", sda);
        }
        Protocol::Mdio { mdc, mdio } => {
            line(ui, "MDC", mdc);
            line(ui, "MDIO", mdio);
        }
        Protocol::Mii { clk, dv, data } => {
            line(ui, "Clock", clk);
            line(ui, "Data valid", dv);
            data.iter_mut().enumerate().for_each(|(i, v)| line(ui, &format!("Data {i}"), v));
        }
        Protocol::Uart(u) => {
            line(ui, "Line", &mut u.rx);
            row(ui, theme, "Baud rate", |ui| {
                let auto = measured.map_or("Auto".into(), |m| format!("Auto, {m}"));
                let now = u.baud.map_or(auto.clone(), |b| b.to_string());
                ComboBox::from_id_salt("baud").width(104.0).selected_text(now).show_ui(ui, |ui| {
                    ui.selectable_value(&mut u.baud, None, auto);
                    decode::BAUDS.iter().for_each(|b| _ = ui.selectable_value(&mut u.baud, Some(*b), b.to_string()));
                });
                if let Some(b) = &mut u.baud {
                    ui.add(DragValue::new(b).range(50..=20_000_000).speed(10.0)).on_hover_text("Any rate: click to type it");
                }
            });
            row(ui, theme, "Data bits", |ui| choose(ui, "bits", &mut u.bits, &[5, 6, 7, 8, 9].map(|n| (n, n.to_string()))));
            row(ui, theme, "Parity", |ui| {
                choose(ui, "parity", &mut u.parity, &[Parity::None, Parity::Even, Parity::Odd].map(|x| (x, format!("{x:?}"))));
            });
            row(ui, theme, "Stop bits", |ui| choose(ui, "stop", &mut u.stop, &[1, 2].map(|n| (n, n.to_string()))));
            row(ui, theme, "Bit order", |ui| choose(ui, "order", &mut u.msb_first, &order));
            row(ui, theme, "Idle level", |ui| {
                choose(ui, "idle", &mut u.inverted, &[(false, "High (normal)".into()), (true, "Low (inverted)".into())]);
            });
        }
        Protocol::Spi(x) => {
            line(ui, "Clock", &mut x.clk);
            opt(ui, "MOSI", &mut x.mosi);
            opt(ui, "MISO", &mut x.miso);
            opt(ui, "Chip select", &mut x.cs);
            row(ui, theme, "Mode", |ui| {
                let auto = measured.map_or("Auto".into(), |m| format!("Auto, mode {m}"));
                let mode = |m: u8| format!("Mode {m}  (CPOL {}, CPHA {})", m >> 1, m & 1);
                let list: Vec<_> = [(None, auto)].into_iter().chain((0..4).map(|m| (Some(m), mode(m)))).collect();
                choose(ui, "mode", &mut x.mode, &list);
            });
            row(ui, theme, "Word", |ui| {
                ui.add(DragValue::new(&mut x.bits).range(4..=32).speed(0.1).suffix(" bits")).on_hover_text("Drag, or click to type");
            });
            row(ui, theme, "Bit order", |ui| {
                choose(ui, "order", &mut x.lsb_first, &[(false, order[1].1.clone()), (true, order[0].1.clone())])
            });
            if x.cs.is_some() {
                row(ui, theme, "Selected", |ui| {
                    choose(ui, "cs", &mut x.cs_high, &[(false, "When low".into()), (true, "When high".into())]);
                });
            }
        }
        Protocol::Port => {}
    }
    format_row(ui, theme, b);
    b.set(p);
    status(ui, b, theme);
    remove
}

fn format_row(ui: &mut Ui, theme: &Theme, b: &mut Decoder) {
    row(ui, theme, "Values", |ui| b.format = format_buttons(ui, theme, Some(b.format)).unwrap_or(b.format));
}

fn status(ui: &mut Ui, b: &Decoder, theme: &Theme) {
    let p = b.protocol();
    let lines = p.lines();
    let twice = lines.iter().enumerate().any(|(i, l)| lines[..i].contains(l));
    let unmeasured = matches!(p, Protocol::Uart(Uart { baud: None, .. })) && b.measured().is_none();
    let (text, color) = if twice {
        ("The same line is used twice".to_owned(), theme.warning)
    } else if unmeasured {
        ("Waiting for enough traffic to measure the baud rate".into(), theme.muted)
    } else if b.is_empty() {
        ("Nothing decoded yet".into(), theme.muted)
    } else {
        let n = b.len();
        let word = match (&p, n) {
            (Protocol::Uart(_), 1) => "burst",
            (Protocol::Uart(_), _) => "bursts",
            (Protocol::Mii { .. } | Protocol::Mdio { .. }, 1) => "frame",
            (Protocol::Mii { .. } | Protocol::Mdio { .. }, _) => "frames",
            (_, 1) => "transfer",
            _ => "transfers",
        };
        let clock = b.clock_hz().map_or(String::new(), |hz| format!(" at {}", rate(hz)));
        let hung = b.packet(n).is_some_and(|k| b.severity(k) > Severity::Info);
        match b.problems() {
            _ if hung => (format!("{n} {word}{clock}, then one that never finished"), theme.error),
            0 => (format!("{n} {word}{clock}"), theme.muted),
            bad => (format!("{n} {word}{clock}, {bad} with problems"), theme.warning),
        }
    };
    ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(color)).wrap());
}

/// A clock seen through a sampling probe has two honest digits.
fn rate(hz: f64) -> String {
    match hz {
        h if h >= 1e6 => format!("{:.1} MHz", h / 1e6),
        h if h >= 1e3 => format!("{:.0} kHz", h / 1e3),
        h => format!("{h:.0} Hz"),
    }
}
