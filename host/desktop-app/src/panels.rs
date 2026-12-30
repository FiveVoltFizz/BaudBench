//! Probes, incidents and measurements.

use bbench_ingest::{
    Engine, Ns, Session,
    analyze::{Kind, Place, fmt_ns},
    clock::Quality,
    record::LinkState,
    session::{Incident, StreamData},
};
use bbench_timeline::{Theme, View, theme::*, timeline, view::clock_text};
use eframe::egui::{self, Align2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, pos2, vec2};
use egui_phosphor::regular as icon;

use crate::wifi;

pub fn quality_text(q: Quality) -> (String, &'static str) {
    match q {
        Quality::Synced { error_ns, skew_ppm } => (
            format!("±{}, {:+.0} ppm", fmt_ns(error_ns as Ns), skew_ppm).replace('-', "−"),
            "Clock aligned by round-trip exchange. The first figure is the worst-case error against this computer, the second is how fast the probe's crystal runs.",
        ),
        Quality::HostStamped => {
            ("host timestamps".into(), "This adapter has no clock. Times are when the data reached this computer, typically a few ms late.")
        }
        Quality::Unsynced => (
            "arrival times only".into(),
            "This probe does not answer clock requests, so its events may appear late by the link delay. Align it on a net another probe also sees.",
        ),
    }
}

/// Returns the source whose network settings were asked for.
pub fn probes(ui: &mut Ui, s: &Session, engine: Option<&Engine>, view: &mut View, theme: &Theme) -> Option<usize> {
    let mut action = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        for (si, src) in s.sources.iter().enumerate() {
            ui.push_id(si, |ui| {
                let (dot, state) = match src.state {
                    LinkState::Up if engine.is_none() => (theme.muted, "Recorded"),
                    LinkState::Up => (theme.ok, "Connected"),
                    LinkState::Connecting => (theme.warning, "Connecting"),
                    LinkState::Down => (theme.error, "Not connected, retrying"),
                    LinkState::Closed => (theme.muted, if engine.is_none() { "Recorded" } else { "Disconnected" }),
                };
                ui.horizontal(|ui| {
                    let (r, resp) = ui.allocate_exact_size(vec2(10.0, 20.0), Sense::hover());
                    ui.painter().circle_filled(r.center(), 4.0, dot);
                    resp.on_hover_text(state);
                    let close = if engine.is_some() && src.state != LinkState::Closed { 46.0 } else { 0.0 };
                    ui.allocate_ui_with_layout(
                        vec2(ui.available_width() - close, 20.0),
                        egui::Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.set_min_width(ui.available_width());
                            ui.add(egui::Label::new(RichText::new(&src.name).font(bold(13.5)).color(theme.text)).truncate());
                        },
                    );
                    if let (Some(e), true) = (engine, close > 0.0)
                        && ui
                            .add(egui::Button::new(RichText::new(icon::PLUGS).size(14.0).color(theme.muted)).frame(false))
                            .on_hover_cursor(egui::CursorIcon::PointingHand)
                            .on_hover_text("Disconnect")
                            .clicked()
                    {
                        e.disconnect(si);
                    }
                });
                if src.state == LinkState::Down {
                    ui.label(RichText::new(format!("{state}. {}", src.detail)).font(sans(12.0)).color(theme.error));
                }
                if src.frames > 0 {
                    let (q, help) = quality_text(src.clock.quality());
                    row(ui, theme, "Clock", &q).on_hover_text(help);
                    let gaps: usize = src.streams.iter().map(|s| s.gaps.len()).sum();
                    let health = match (src.lost_frames, gaps) {
                        (0, 0) => "nothing lost".to_owned(),
                        (0, g) => format!("{g} gaps marked"),
                        (l, g) => format!("{l} frames lost, {g} gaps marked"),
                    };
                    row(ui, theme, "Link", &health);
                    if src.reboots > 0 {
                        row(ui, theme, "Probe", &format!("rebooted ×{}", src.reboots)).on_hover_text(&src.note);
                    }
                    if !src.note.is_empty() && src.reboots == 0 {
                        let color = if src.state == LinkState::Up { theme.warning } else { theme.muted };
                        ui.horizontal(|ui| {
                            ui.add_space(18.0);
                            ui.add(egui::Label::new(RichText::new(&src.note).font(sans(12.0)).color(color)).wrap());
                        });
                    }
                    if engine.is_some() && src.takes_network() && src.state == LinkState::Up {
                        let text = src.net.map_or("asking…".into(), wifi::status);
                        let r = row(ui, theme, "Wi-Fi", &text).interact(Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
                        if r.on_hover_text("Network settings").clicked() {
                            action = Some(si);
                        }
                    }
                }
                if let Some(e) = engine
                    && matches!(src.clock.quality(), Quality::Unsynced | Quality::HostStamped)
                    && let Some((net, by)) = s.suggest_alignment(si)
                    && ui.button(format!("{}  Align on {net} ({})", icon::LINK, fmt_ns(by))).clicked()
                {
                    e.align(si, by);
                }
                ui.add_space(4.0);
                for (i, st) in src.streams.iter().enumerate() {
                    let place = Place { source: si, stream: i, line: 0 };
                    match &st.data {
                        StreamData::Gpio(g) => {
                            for (line, n) in g.names.iter().enumerate() {
                                lane_row(ui, theme, view, Place { line, ..place }, n, theme.probe(si), "");
                            }
                        }
                        StreamData::Adc(_) => {
                            lane_row(ui, theme, view, place, &st.name, lane_color(s, theme, place), "");
                        }
                        StreamData::Uart(u) => {
                            let r = lane_row(ui, theme, view, place, &st.name, theme.text, &format!("{} baud", u.baud));
                            if let Some(e) = engine {
                                baud_menu(&r, e, si, st.id, u.baud);
                            }
                        }
                    }
                }
            });
            ui.add_space(14.0);
        }
    });
    action
}

fn baud_menu(r: &egui::Response, e: &Engine, source: usize, channel: u8, now: u32) {
    r.context_menu(|ui| {
        ui.label("Baud rate");
        for b in [9_600u32, 57_600, 115_200, 460_800, 921_600, 1_500_000, 3_000_000] {
            if ui.selectable_label(b == now, b.to_string()).clicked() {
                e.set_baud(source, channel, b);
                ui.close();
            }
        }
    });
}

fn lane_color(s: &Session, theme: &Theme, place: Place) -> egui::Color32 {
    timeline::lanes(s, theme).into_iter().find(|l| l.place == place).map_or(theme.text, |l| l.color)
}

fn row(ui: &mut Ui, theme: &Theme, label: &str, value: &str) -> egui::Response {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
    let p = ui.painter_at(r);
    p.text(r.left_center() + vec2(18.0, 0.0), Align2::LEFT_CENTER, label, sans(12.0), theme.muted);
    p.text(r.left_center() + vec2(62.0, 0.0), Align2::LEFT_CENTER, value, sans(12.0), theme.text);
    resp
}

/// Click to show or hide the lane.
fn lane_row(ui: &mut Ui, theme: &Theme, view: &mut View, place: Place, name: &str, color: egui::Color32, note: &str) -> egui::Response {
    ui.spacing_mut().item_spacing.y = 0.0;
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
    let hidden = view.hidden.contains(&place);
    let p = ui.painter_at(r);
    if resp.hovered() || resp.has_focus() {
        p.rect_filled(r, 4.0, theme.raised);
    }
    let c = if hidden { theme.faint } else { color };
    p.line_segment(
        [pos2(r.left() + 18.0, r.center().y), pos2(r.left() + 30.0, r.center().y)],
        Stroke::new(2.0, if hidden { theme.line } else { c }),
    );
    let named =
        p.text(pos2(r.left() + 38.0, r.center().y), Align2::LEFT_CENTER, name, sans(13.0), if hidden { theme.faint } else { theme.text });
    if hidden || resp.hovered() {
        p.text(
            pos2(r.right() - 12.0, r.center().y),
            Align2::CENTER_CENTER,
            if hidden { icon::EYE_SLASH } else { icon::EYE },
            sans(14.0),
            theme.muted,
        );
    } else {
        let note = p.layout_no_wrap(note.to_owned(), sans(11.5), theme.faint);
        let at = pos2(r.right() - 6.0 - note.size().x, r.center().y - note.size().y / 2.0);
        if at.x > named.right() + 8.0 {
            p.galley(at, note, theme.faint);
        }
    }
    if resp.clicked() && !view.hidden.remove(&place) {
        view.hidden.insert(place);
    }
    resp
}

pub fn incidents(ui: &mut Ui, s: &Session, list: &[Incident], view: &mut View, theme: &Theme) {
    if list.is_empty() {
        ui.add_space(12.0);
        ui.label(RichText::new(if s.sources.is_empty() { "Nothing to analyze yet" } else { "No faults found" }).font(bold(14.0)));
        ui.label(
            RichText::new("Rail sags, resets, stuck buses, boot loops and console errors are listed here as they happen.")
                .color(theme.muted),
        );
        let holes = s.sources.iter().flat_map(|x| &x.streams).any(|x| !x.gaps.is_empty());
        if holes {
            ui.add_space(6.0);
            ui.label(RichText::new("Some data was lost. A fault inside a hatched area would not show up here.").color(theme.warning));
        }
        return;
    }
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        for inc in list {
            let root = inc.members[0];
            let picked = view.selected == Some(root);
            let start = s.finding_span(&s.analyzer.findings[root]).0;
            let top = ui.cursor().top();
            let bg = ui.painter().add(egui::Shape::Noop);
            ui.add_space(9.0);
            let left = ui.cursor().left() + 14.0;
            let mut nodes: Vec<(f32, egui::Color32)> = vec![];
            for (k, &m) in inc.members.iter().enumerate() {
                let f = &s.analyzer.findings[m];
                let t = s.finding_span(f).0;
                // A second probe seeing the same edge is confirmation, not news.
                let echo = k > 0 && {
                    let q = &s.analyzer.findings[inc.members[k - 1]];
                    q.title == f.title && q.kind == Kind::Logic && q.place.source != f.place.source
                };
                ui.horizontal(|ui| {
                    ui.add_space(30.0);
                    ui.vertical(|ui| {
                        ui.set_width(ui.available_width() - 4.0);
                        ui.spacing_mut().item_spacing.y = 2.0;
                        if echo {
                            let prev = s.finding_span(&s.analyzer.findings[inc.members[k - 1]]).0;
                            ui.label(
                                RichText::new(format!(
                                    "Confirmed by {}, {} apart",
                                    s.sources[f.place.source].name,
                                    fmt_ns((t - prev).abs())
                                ))
                                .font(sans(12.0))
                                .color(theme.muted),
                            );
                            ui.add_space(6.0);
                            return;
                        }
                        let y = ui.cursor().top() + 9.0;
                        nodes.push((y, theme.severity(f.severity)));
                        let when = if k == 0 { format!("{} s", clock_text(t, 1e6)) } else { format!("+{}", fmt_ns(t - start)) };
                        ui.horizontal_top(|ui| {
                            let times = if f.count > 1 && f.kind == Kind::Console { format!("  ×{}", f.count) } else { String::new() };
                            let w = ui.available_width() - 74.0;
                            ui.vertical(|ui| {
                                ui.set_width(w);
                                let font = if f.kind == Kind::Console {
                                    mono(12.0)
                                } else if k == 0 {
                                    bold(13.5)
                                } else {
                                    sans(13.0)
                                };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{}{times}", f.title.replace(" V", "\u{a0}V"))).font(font).color(theme.text),
                                    )
                                    .wrap()
                                    .selectable(false),
                                );
                            });
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::TOP), |ui| {
                                ui.add(
                                    egui::Label::new(RichText::new(when).font(mono(11.5)).color(if k == 0 {
                                        theme.muted
                                    } else {
                                        theme.gold
                                    }))
                                    .selectable(false),
                                );
                            });
                        });
                        if !f.detail.is_empty() {
                            ui.add(egui::Label::new(RichText::new(&f.detail).font(sans(12.0)).color(theme.muted)).wrap().selectable(false));
                        }
                        ui.add_space(6.0);
                    });
                });
            }
            ui.add_space(3.0);
            let r = Rect::from_min_max(pos2(ui.max_rect().left(), top), pos2(ui.max_rect().right(), ui.cursor().top()));
            let resp =
                ui.interact(r, ui.scope_id().with(("incident", root)), Sense::click()).on_hover_cursor(egui::CursorIcon::PointingHand);
            if picked || resp.hovered() {
                ui.painter().set(
                    bg,
                    egui::Shape::rect_filled(
                        r.shrink2(vec2(0.0, 1.0)),
                        6.0,
                        if picked { theme.raised } else { theme.raised.gamma_multiply(0.5) },
                    ),
                );
            }
            let p = ui.painter();
            if let (Some(a), Some(b)) = (nodes.first(), nodes.last()) {
                p.vline(left, a.0..=b.0, Stroke::new(1.5, if picked { theme.gold } else { theme.faint }));
            }
            nodes.iter().for_each(|n| {
                p.circle(pos2(left, n.0), 4.5, n.1, Stroke::new(2.0, if picked { theme.raised } else { theme.panel }));
            });
            if resp.clicked() {
                view.focus_incident(s, &inc.members);
            }
        }
    });
}

/// Figures between the cursors, or over the visible range without them.
pub fn measure(ui: &mut Ui, s: &Session, view: &View, theme: &Theme) {
    let (a, b, scope) = match view.cursors {
        [Some(a), Some(b)] if a != b => (a.min(b), a.max(b), "Between A and B"),
        _ => (view.t0 as Ns, view.t1 as Ns, "Visible range"),
    };
    let dt = b - a;
    ui.add_space(4.0);
    ui.label(RichText::new(scope).color(theme.muted));
    ui.horizontal(|ui| {
        ui.label(RichText::new(fmt_ns(dt)).font(mono_medium(24.0)).color(theme.gold));
        ui.label(RichText::new(rate(1e9 / dt.max(1) as f64)).font(mono(14.0)).color(theme.muted));
    });
    if scope == "Visible range" {
        ui.label(
            RichText::new("Click for A, Shift-click for B, or double-click a pulse to measure it.").font(sans(12.0)).color(theme.muted),
        );
    }
    ui.add_space(8.0);
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let lanes: Vec<_> = timeline::lanes(s, theme).into_iter().filter(|l| !view.hidden.contains(&l.place)).collect();
        let cell = |ui: &mut Ui, t: String| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(RichText::new(t).font(mono(12.0))));
        };
        let head = |ui: &mut Ui, names: [&str; 4]| {
            for (i, n) in names.iter().enumerate() {
                let t = RichText::new(*n).font(sans(12.0)).color(theme.muted);
                if i == 0 {
                    ui.label(t);
                } else {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| ui.label(t));
                }
            }
            ui.end_row();
        };
        let range = |p: Place| {
            let c = &s.sources[p.source].clock;
            c.to_device(a)..c.to_device(b)
        };
        let col = ((ui.available_width() - 24.0) / 4.0).clamp(48.0, 92.0);
        if lanes.iter().any(|l| l.section == 0) {
            egui::Grid::new("rails").num_columns(4).min_col_width(col).max_col_width(col).show(ui, |ui| {
                head(ui, ["Rail", "Min", "Mean", "Max"]);
                for l in lanes.iter().filter(|l| l.section == 0) {
                    let StreamData::Adc(x) = &s.stream(l.place).data else { continue };
                    ui.add(egui::Label::new(RichText::new(&l.name).color(l.color)).truncate());
                    let f = |v: Option<f64>| v.map_or("–".into(), |v| format!("{v:.3}"));
                    let mm = x.min_max(range(l.place));
                    // The mean walks every sample, so it is skipped for very long ranges.
                    let mean = (dt < 60_000_000_000).then(|| x.mean(range(l.place))).flatten();
                    cell(ui, f(mm.map(|m| m.0)));
                    cell(ui, f(mean));
                    cell(ui, f(mm.map(|m| m.1)));
                    ui.end_row();
                }
            });
            ui.add_space(12.0);
        }
        if lanes.iter().any(|l| l.section == 1) {
            egui::Grid::new("logic").num_columns(4).min_col_width(col).max_col_width(col).show(ui, |ui| {
                head(ui, ["Net", "Edges", "Rate", "High"]);
                for l in lanes.iter().filter(|l| l.section == 1) {
                    let StreamData::Gpio(g) = &s.stream(l.place).data else { continue };
                    ui.add(egui::Label::new(RichText::new(&l.name).color(l.color)).truncate());
                    let r = range(l.place);
                    if g.range(r.clone()).len() > 200_000 {
                        (0..3).for_each(|_| cell(ui, "–".into()));
                        ui.end_row();
                        continue;
                    }
                    let (mut n, mut rises, mut high) = (0u32, vec![], 0i64);
                    let mut at = (r.start, g.state_at(r.start).map(|s| s >> l.place.line & 1 == 1));
                    for (t, up) in g.transitions(l.place.line, r.clone()) {
                        n += 1;
                        if at.1 == Some(true) {
                            high += t - at.0;
                        }
                        if up {
                            rises.push(t);
                        }
                        at = (t, Some(up));
                    }
                    if at.1 == Some(true) {
                        high += r.end - at.0;
                    }
                    let hz = (rises.len() > 1).then(|| (rises.len() - 1) as f64 * 1e9 / (rises[rises.len() - 1] - rises[0]) as f64);
                    cell(ui, n.to_string());
                    cell(ui, hz.map_or("–".into(), rate));
                    cell(ui, at.1.map_or("–".into(), |_| format!("{:.0} %", high as f64 * 100.0 / (r.end - r.start).max(1) as f64)));
                    ui.end_row();
                }
            });
        }
    });
}

fn rate(hz: f64) -> String {
    match hz {
        h if h >= 1e6 => format!("{:.2} MHz", h / 1e6),
        h if h >= 1e3 => format!("{:.1} kHz", h / 1e3),
        h if h >= 1.0 => format!("{h:.1} Hz"),
        h => format!("{:.0} mHz", h * 1e3),
    }
}
