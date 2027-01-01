//! Probes, incidents and measurements.

use bbench_ingest::{
    Engine, Ns, Session,
    analyze::{Kind, Place, fmt_ns},
    clock::Quality,
    record::LinkState,
    session::{Incident, StreamData},
};
use bbench_timeline::{Theme, View, can, theme::*, timeline, view::clock_text};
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

/// What a panel cannot do by itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    /// Open the network settings of this source.
    Network(usize),
    /// Move the source to this place in the list, or take it off.
    Arrange { source: usize, at: Option<usize> },
}

/// Drag a probe to move it, right-click it for more.
pub fn probes(ui: &mut Ui, s: &Session, engine: Option<&Engine>, view: &mut View, theme: &Theme) -> Option<Action> {
    let mut action = None;
    ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
        let mut blocks: Vec<(usize, Rect)> = vec![];
        let mut held = None;
        for (si, src) in s.shown() {
            let block = egui::UiBuilder::new().id_salt(("probe", si)).sense(Sense::click_and_drag());
            let r = ui.scope_builder(block, |ui| {
                ui.set_width(ui.available_width());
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
                            ui.add(
                                egui::Label::new(RichText::new(&src.name).font(bold(13.5)).color(theme.text)).truncate().selectable(false),
                            );
                            if s.order.len() > 1 && ui.rect_contains_pointer(ui.max_rect()) {
                                ui.set_cursor_icon(egui::CursorIcon::Grab);
                            }
                        },
                    );
                    if let (Some(e), true) = (engine, close > 0.0) {
                        let r = ui.add(egui::Button::new(RichText::new(icon::PLUGS).size(14.0).color(theme.muted)).frame(false));
                        theme.hover_icon(ui, &r);
                        if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text("Disconnect").clicked() {
                            e.disconnect(si);
                        }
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
                            action = Some(Action::Network(si));
                        }
                    } else if let (true, Some(net)) = (src.state == LinkState::Up, src.net) {
                        // A probe on Ethernet needs no settings, only somewhere to read its address.
                        row(ui, theme, "LAN", &wifi::status(net))
                            .on_hover_text(src.network_uri().map_or("No network cable".into(), |u| format!("Also reachable at {u}")));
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
                                lane_row(ui, theme, view, Place { line, ..place }, n, theme.probe(si), "")
                                    .context_menu(|ui| menu(ui, s, engine, si, &mut action));
                            }
                        }
                        StreamData::Adc(_) => {
                            lane_row(ui, theme, view, place, &st.name, lane_color(s, theme, place), "")
                                .context_menu(|ui| menu(ui, s, engine, si, &mut action));
                        }
                        StreamData::Can(c) => {
                            let note = format!("{}bit/s", can::bitrate(c));
                            lane_row(ui, theme, view, place, &st.name, theme.probe(si), &note).context_menu(|ui| {
                                if let Some(e) = engine {
                                    ui.label("Bit rate");
                                    for (b, text) in [
                                        (125_000u32, "125 kbit/s"),
                                        (250_000, "250 kbit/s"),
                                        (500_000, "500 kbit/s"),
                                        (1_000_000, "1 Mbit/s"),
                                    ] {
                                        if ui.selectable_label(b == c.bitrate, text).clicked() {
                                            e.set_baud(si, st.id, b);
                                            ui.close();
                                        }
                                    }
                                    ui.separator();
                                }
                                menu(ui, s, engine, si, &mut action);
                            });
                        }
                        StreamData::Uart(u) => {
                            let r = lane_row(ui, theme, view, place, &st.name, theme.text, &format!("{} baud", u.baud));
                            r.context_menu(|ui| {
                                if let Some(e) = engine {
                                    baud_menu(ui, e, si, st.id, u.baud);
                                    ui.separator();
                                }
                                menu(ui, s, engine, si, &mut action);
                            });
                        }
                    }
                }
            });
            let r = r.response;
            r.context_menu(|ui| menu(ui, s, engine, si, &mut action));
            blocks.push((si, r.rect));
            if s.order.len() > 1 && (r.dragged_by(egui::PointerButton::Primary) || r.drag_stopped_by(egui::PointerButton::Primary)) {
                held = Some((si, r.drag_stopped()));
            }
            ui.add_space(14.0);
        }
        if let Some((si, dropped)) = held
            && let Some(at) = drag(ui, theme, si, &s.sources[si].name, &blocks)
            && dropped
        {
            action = Some(Action::Arrange { source: si, at: Some(at) });
        }
        for (si, src) in s.sources.iter().enumerate().filter(|(i, _)| !s.is_shown(*i)) {
            let text = RichText::new(format!("{}  Bring back {}", icon::ARROW_COUNTER_CLOCKWISE, src.name));
            let b = egui::Button::new(text.font(sans(12.5)).color(theme.muted)).truncate();
            if ui.add(b).on_hover_text("Shows what this probe recorded until it was removed").clicked() {
                action = Some(Action::Arrange { source: si, at: Some(s.order.len()) });
            }
        }
    });
    action
}

/// Shows where the held probe would land. Returns the place, unless it is the one it has.
fn drag(ui: &mut Ui, theme: &Theme, held: usize, name: &str, blocks: &[(usize, Rect)]) -> Option<usize> {
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        ui.ctx().stop_dragging();
        return None;
    }
    let at = ui.input(|i| i.pointer.latest_pos())?;
    ui.set_cursor_icon(egui::CursorIcon::Grabbing);
    let from = blocks.iter().position(|b| b.0 == held)?;
    ui.painter().rect_filled(blocks[from].1, 6.0, theme.panel.gamma_multiply(0.65));

    // A list taller than the panel moves along.
    let clip = ui.clip_rect();
    let speed = if at.y < clip.top() + 28.0 {
        10.0
    } else if at.y > clip.bottom() - 28.0 {
        -10.0
    } else {
        0.0
    };
    if speed != 0.0 {
        ui.scroll_with_delta_animation(vec2(0.0, speed), egui::style::ScrollAnimation::none());
        ui.ctx().request_repaint();
    }

    let others: Vec<Rect> = blocks.iter().filter(|b| b.0 != held).map(|b| b.1).collect();
    let to = others.iter().filter(|r| at.y > r.center().y).count();
    if to != from {
        let y = others.get(to).map_or_else(|| others[to - 1].bottom() + 7.0, |r| r.top() - 7.0);
        // Not cut off above the first.
        ui.painter().hline(clip.x_range(), y.max(clip.top() + 1.0), Stroke::new(2.0, theme.text));
    }
    let p = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::unique("held probe")));
    let g = p.layout_no_wrap(name.to_owned(), bold(13.5), theme.text);
    let r = Rect::from_min_size(at + vec2(12.0, 8.0), g.size() + vec2(20.0, 12.0));
    p.rect(r, 6.0, theme.raised, Stroke::new(1.0, theme.line), egui::StrokeKind::Inside);
    p.galley(r.min + vec2(10.0, 6.0), g, theme.text);
    (to != from).then_some(to)
}

fn menu(ui: &mut Ui, s: &Session, engine: Option<&Engine>, source: usize, action: &mut Option<Action>) {
    let Some(at) = s.order.iter().position(|i| *i == source) else { return };
    let mut item = |ui: &mut Ui, enabled: bool, glyph: &str, text: &str, to: Option<usize>| {
        if ui.add_enabled(enabled, egui::Button::new(format!("{glyph}  {text}"))).clicked() {
            *action = Some(Action::Arrange { source, at: to });
            ui.close();
        }
    };
    item(ui, at > 0, icon::ARROW_UP, "Move up", Some(at.saturating_sub(1)));
    item(ui, at + 1 < s.order.len(), icon::ARROW_DOWN, "Move down", Some(at + 1));
    ui.separator();
    if let Some(e) = engine.filter(|_| s.sources[source].state != LinkState::Closed)
        && ui.button(format!("{}  Disconnect", icon::PLUGS)).clicked()
    {
        e.disconnect(source);
        ui.close();
    }
    item(ui, true, icon::TRASH, "Remove", None);
}

fn baud_menu(ui: &mut Ui, e: &Engine, source: usize, channel: u8, now: u32) {
    ui.label("Baud rate");
    for b in [9_600u32, 57_600, 115_200, 460_800, 921_600, 1_500_000, 3_000_000] {
        if ui.selectable_label(b == now, b.to_string()).clicked() {
            e.set_baud(source, channel, b);
            ui.close();
        }
    }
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
        if can::buses(s).next().is_some() {
            egui::Grid::new("can").num_columns(4).min_col_width(col).max_col_width(col).show(ui, |ui| {
                head(ui, ["CAN bus", "Messages", "Errors", "Load"]);
                for (place, name, c) in can::buses(s) {
                    let r = range(place);
                    let all = c.messages.partition_point(|m| m.t0 < r.end) - c.messages.partition_point(|m| m.t0 < r.start);
                    let at = |t| c.errors.partition_point(|&i| c.messages[i].t0 < t);
                    let bad = at(r.end) - at(r.start);
                    ui.add(egui::Label::new(RichText::new(name).color(theme.probe(place.source))).truncate());
                    cell(ui, (all - bad).to_string());
                    cell(ui, bad.to_string());
                    cell(ui, format!("{:.1} %", c.load(r.start, r.end) * 100.0));
                    ui.end_row();
                }
            });
            ui.add_space(12.0);
        }
        if lanes.iter().any(|l| l.section == 1 && matches!(s.stream(l.place).data, StreamData::Gpio(_))) {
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

#[cfg(test)]
mod tests {
    use super::*;
    use bbench_ingest::record::{self, Record};
    use eframe::egui::{Event, PointerButton, Pos2, RawInput};

    struct Bench {
        ctx: egui::Context,
        s: Session,
        view: View,
        time: f64,
    }
    impl Bench {
        fn new() -> Self {
            let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/brownout-bootloop.bbench");
            let ctx = egui::Context::default();
            install_fonts(&ctx);
            Theme::dark().apply(&ctx);
            let s = Session::from_records(&record::read(file.as_ref()).unwrap().records);
            let mut b = Self { ctx, s, view: View::default(), time: 0.0 };
            (0..3).for_each(|_| drop(b.frame(vec![])));
            b
        }
        /// Draws once, and returns what was asked for and where each text is.
        fn frame(&mut self, events: Vec<Event>) -> (Option<Action>, Vec<(String, Pos2)>) {
            self.time += 0.05;
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(260.0, 900.0)));
            let input = RawInput { screen_rect, time: Some(self.time), events, ..Default::default() };
            let (mut action, view, s) = (None, &mut self.view, &self.s);
            let mut out = self.ctx.run_ui(input, |ui| action = action.or(probes(ui, s, None, view, &Theme::dark())));
            out.textures_delta.clear();
            let mut texts = vec![];
            for c in &out.shapes {
                if let egui::Shape::Text(t) = &c.shape {
                    texts.push((t.galley.text().to_owned(), t.pos + t.galley.size() / 2.0));
                }
            }
            (action, texts)
        }
        fn find(&mut self, text: &str) -> Pos2 {
            let (_, all) = self.frame(vec![]);
            all.iter().find(|t| t.0.contains(text)).unwrap_or_else(|| panic!("no {text:?} in {all:?}")).1
        }
        fn button(&mut self, pos: Pos2, button: PointerButton, pressed: bool) -> Option<Action> {
            self.frame(vec![Event::PointerMoved(pos), Event::PointerButton { pos, button, pressed, modifiers: Default::default() }]).0
        }
        fn click(&mut self, at: Pos2, b: PointerButton) -> Option<Action> {
            self.frame(vec![Event::PointerMoved(at)]);
            self.button(at, b, true).or(self.button(at, b, false))
        }
        fn drag(&mut self, from: Pos2, to: Pos2) -> Option<Action> {
            self.frame(vec![Event::PointerMoved(from)]);
            self.button(from, PointerButton::Primary, true);
            for i in 1..=5 {
                assert_eq!(self.frame(vec![Event::PointerMoved(from + (to - from) * (i as f32 / 5.0))]).0, None);
            }
            self.button(to, PointerButton::Primary, false)
        }
        fn does(&mut self, a: Option<Action>) {
            let Some(Action::Arrange { source, at }) = a else { panic!("{a:?}") };
            self.s.apply(&Record::Arrange { src: source as u8, at: at.map(|x| x as u8) });
        }
    }

    #[test]
    fn a_probe_is_moved_by_dragging_it_past_another() {
        let mut b = Bench::new();
        let names = [0, 1].map(|i| b.s.sources[i].name.clone());
        let [first, second] = names.clone().map(|n| b.find(&n));
        assert!(first.y < second.y);
        // Not far enough to pass the middle of the other one.
        assert_eq!(b.drag(second, second - vec2(0.0, 20.0)), None);
        let a = b.drag(second, first);
        assert_eq!(a, Some(Action::Arrange { source: 1, at: Some(0) }));
        b.does(a);
        let [first, second] = names.map(|n| b.find(&n));
        assert!(second.y < first.y);
    }

    #[test]
    fn dragging_a_lane_moves_its_probe_and_does_not_hide_the_lane() {
        let mut b = Bench::new();
        let lane = b.find("VDD_3V3");
        let a = b.drag(lane, pos2(lane.x, 890.0));
        assert_eq!(a, Some(Action::Arrange { source: 0, at: Some(1) }));
        assert!(b.view.hidden.is_empty());
        b.click(lane, PointerButton::Primary);
        assert_eq!(b.view.hidden.len(), 1, "a click still does");
    }

    #[test]
    fn right_click_removes_and_a_removed_probe_can_come_back() {
        for on_lane in [false, true] {
            let mut b = Bench::new();
            let name = b.s.sources[0].name.clone();
            let at = b.find(if on_lane { "VDD_3V3" } else { &name });
            assert_eq!(b.click(at, PointerButton::Secondary), None);
            let remove = b.find("Remove");
            let a = b.click(remove, PointerButton::Primary);
            assert_eq!(a, Some(Action::Arrange { source: 0, at: None }));
            b.does(a);
            assert_eq!(b.s.order, [1]);
            let back = b.find("Bring back");
            let a = b.click(back, PointerButton::Primary);
            b.does(a);
            assert_eq!(b.s.order, [1, 0]);
        }
    }
}
