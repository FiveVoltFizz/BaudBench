//! One log for the whole bench: lines from every UART in time order, with rail and
//! logic events set between the lines they happened between.

use crate::{
    Theme, View,
    theme::{mono, sans},
    view::clock_text,
};
use bbench_ingest::{
    Ns, Session,
    analyze::{Kind, fmt_ns},
    decode::{Decoder, Decoders, Format, Protocol},
    session::StreamData,
    store::{Line, Severity},
};
use std::collections::HashMap;

use egui::{Align2, Rect, ScrollArea, Sense, Ui, pos2, vec2};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Line {
        source: usize,
        stream: usize,
        index: usize,
    },
    /// A decoded transfer, or a row of raw bytes from a serial port.
    Packet {
        decoder: usize,
        index: usize,
    },
    Finding(usize),
    Marker(usize),
    /// Text after the last newline, such as a prompt.
    Open {
        source: usize,
        stream: usize,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TimeMode {
    Session,
    /// Since the previous row.
    Delta,
    /// Relative to cursor A.
    Cursor,
}

/// Everything that decides which rows there are, apart from the data.
#[derive(Clone, PartialEq)]
struct Query {
    filter: String,
    min_severity: Severity,
    events: bool,
    open: bool,
    show: Show,
    serial: Format,
    decoders: Vec<(usize, u64, Format)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Show {
    Serial,
    SerialAndBuses,
    Buses,
}

pub struct Console {
    pub show: Show,
    pub filter: String,
    pub min_severity: Severity,
    pub events: bool,
    pub time: TimeMode,
    pub tail: bool,
    rows: Vec<(Ns, Item)>,
    built: Option<(u64, u64, Query)>,
    /// Matching packets per decoder and how many were tried, so each is read once.
    hits: HashMap<usize, (usize, Vec<usize>)>,
    built_at: f64,
    /// Full view: text columns that fit, and the first visual row of each item.
    wrap: (usize, Vec<usize>),
    at_bottom: bool,
    /// Whether the view was moving along with new data in the last frame.
    playing: bool,
    /// Scroll position and its maximum, as of the last frame.
    scrolled: (f32, f32),
}

impl Default for Console {
    fn default() -> Self {
        Self {
            show: Show::Serial,
            filter: String::new(),
            min_severity: Severity::Info,
            events: true,
            time: TimeMode::Session,
            tail: true,
            rows: vec![],
            built: None,
            hits: HashMap::new(),
            built_at: 0.0,
            wrap: (0, vec![]),
            at_bottom: false,
            playing: false,
            scrolled: (0.0, 0.0),
        }
    }
}

const ROW: f32 = 20.0;
/// The full view has room to breathe.
const FULL_ROW: f32 = 22.0;
const FULL_PAD: f32 = 10.0;

impl Console {
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// Returns whether the rows changed. `open` adds unfinished lines.
    fn rebuild(&mut self, s: &Session, d: &Decoders, serial: Format, now: f64, open: bool) -> bool {
        let query = Query {
            filter: self.filter.clone(),
            min_severity: self.min_severity,
            events: self.events,
            open,
            show: self.show,
            serial,
            decoders: d.buses.iter().map(|b| (b.id, b.generation, b.format)).collect(),
        };
        let same_query = self.built.as_ref().is_some_and(|b| b.2 == query);
        let current = self.built.as_ref().is_some_and(|b| (b.0, b.1) == (s.revision, d.revision));
        // Live data changes every frame; ten merges a second is plenty.
        if same_query && (current || now - self.built_at < 0.1) {
            return false;
        }
        if !same_query {
            self.hits.clear();
        }
        let needle = self.filter.trim().to_lowercase();
        let min = self.min_severity;
        let hit = |text: &str, sev: Severity| sev >= min && (needle.is_empty() || text.to_lowercase().contains(&needle));
        self.rows.clear();
        let mut packets = |b: &Decoder, f: Format| {
            let clock = &s.sources[b.source].clock;
            let (tried, found) = self.hits.entry(b.id).or_default();
            let matches = |i: usize| {
                b.packet(i).is_some_and(|p| b.severity(p) >= min && (needle.is_empty() || hit(&b.describe(p, f), Severity::Critical)))
            };
            found.extend((*tried..b.len()).filter(|i| matches(*i)));
            *tried = b.len();
            // One that is still arriving shows once it has stalled; bytes from a port show at once.
            let last = Some(b.len()).filter(|i| (b.protocol() == Protocol::Port || b.stalled().is_some()) && matches(*i));
            self.rows.extend(
                found
                    .iter()
                    .copied()
                    .chain(last)
                    .filter_map(|index| Some((clock.to_session(b.packet(index)?.t0), Item::Packet { decoder: b.id, index }))),
            );
        };
        if self.show != Show::Serial {
            d.buses.iter().filter(|b| s.is_shown(b.source)).for_each(|b| packets(b, b.format));
        }
        let ports = s.shown().flat_map(|(i, x)| (0..x.streams.len()).map(move |j| (i, j)));
        if self.show != Show::Buses && serial != Format::Ascii {
            ports.filter_map(|(i, j)| d.port(i, j)).for_each(|b| packets(b, serial));
        } else if self.show != Show::Buses {
            for (source, stream) in ports {
                let src = &s.sources[source];
                let StreamData::Uart(u) = &src.streams[stream].data else { continue };
                self.rows.extend(
                    u.lines
                        .iter()
                        .enumerate()
                        .filter(|(_, l)| hit(&l.text, l.severity))
                        .map(|(index, l)| (src.clock.to_session(l.t0), Item::Line { source, stream, index })),
                );
                if let Some(l) = u.open_line().filter(|l| open && hit(&l.text, l.severity)) {
                    self.rows.push((src.clock.to_session(l.t0), Item::Open { source, stream }));
                }
            }
        }
        if self.events && self.show != Show::Buses {
            let events = s
                .analyzer
                .findings
                .iter()
                .enumerate()
                .filter(|(_, f)| s.is_shown(f.place.source) && matches!(f.kind, Kind::Rail | Kind::Logic) && hit(&f.title, f.severity));
            self.rows.extend(events.map(|(i, f)| (s.finding_span(f).0, Item::Finding(i))));
            self.rows.extend(
                s.markers.iter().enumerate().filter(|(_, m)| hit(&m.text, Severity::Critical)).map(|(i, m)| (m.t, Item::Marker(i))),
            );
        }
        self.rows.sort_by_key(|r| r.0);
        // The same edge seen by a second probe adds nothing to the story.
        self.rows.dedup_by(|b, a| {
            let (Item::Finding(x), Item::Finding(y)) = (a.1, b.1) else { return false };
            let (x, y) = (&s.analyzer.findings[x], &s.analyzer.findings[y]);
            x.place.source != y.place.source && x.title == y.title && b.0 - a.0 <= s.mutual_error(x.place.source, y.place.source)
        });
        (self.built, self.built_at) = (Some((s.revision, d.revision, query)), now);
        true
    }

    fn when(&self, i: usize, view: &View, resolution: f64) -> String {
        let t = self.rows[i].0;
        match self.time {
            TimeMode::Session => clock_text(t, resolution),
            TimeMode::Delta => i.checked_sub(1).map_or("0".into(), |j| format!("+{}", fmt_ns(t - self.rows[j].0))),
            TimeMode::Cursor => fmt_ns(t - view.cursors[0].unwrap_or(0)),
        }
    }

    pub fn show(&mut self, ui: &mut Ui, s: &Session, d: &Decoders, view: &mut View, theme: &Theme) {
        self.rebuild(s, d, view.serial, ui.input(|i| i.time), false);
        if self.rows.is_empty() {
            let text = if s.sources.is_empty()
                || self.built.as_ref().is_some_and(|b| b.2.filter.is_empty() && b.2.min_severity == Severity::Info)
            {
                match self.show {
                    Show::Buses if d.buses.is_empty() => "No bus is being decoded. Add one in the Decode tab.",
                    Show::Buses => "Nothing on the buses yet",
                    _ => "Nothing on the consoles yet",
                }
            } else {
                "No line matches this filter"
            };
            ui.centered_and_justified(|ui| ui.label(egui::RichText::new(text).color(theme.faint)));
            return;
        }
        ui.spacing_mut().item_spacing.y = 0.0;
        let resolution = if view.span() < 5e8 { 1e3 } else { 1e6 };
        let current = view.hover.or(view.cursors[0]).map(|t| self.rows.partition_point(|r| r.0 <= t).saturating_sub(1));
        let mut area = ScrollArea::vertical().auto_shrink(false).stick_to_bottom(self.tail && view.follow);
        if let Some(t) = view.reveal.take() {
            let i = self.rows.partition_point(|r| r.0 <= t).saturating_sub(1);
            area = area.vertical_scroll_offset((i as f32 * ROW - ui.available_height() * 0.4).max(0.0));
        } else if self.tail && view.follow && !self.playing {
            // Playing again catches up, wherever the list was left.
            area = area.vertical_scroll_offset((self.rows.len() as f32 * ROW - ui.available_height()).max(0.0));
        }
        self.playing = view.follow;
        area.show_rows(ui, ROW, self.rows.len(), |ui, range| {
            for i in range {
                let (t, item) = self.rows[i];
                let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
                let p = ui.painter_at(r);
                if resp.hovered() {
                    view.hover = Some(t);
                    p.rect_filled(r, 0.0, theme.raised);
                } else if current == Some(i) {
                    p.rect_filled(r, 0.0, theme.gold.gamma_multiply(0.13));
                }
                let y = r.center().y;
                let when = self.when(i, view, resolution);
                p.text(pos2(r.left() + 108.0, y), Align2::RIGHT_CENTER, when, mono(12.0), theme.faint);
                let x = r.left() + 122.0;
                let text_x = x + 88.0;
                match item {
                    Item::Line { source, stream, index } => {
                        let st = &s.sources[source].streams[stream];
                        let StreamData::Uart(u) = &st.data else { continue };
                        let Some(l) = u.lines.get(index) else { continue };
                        // Second and later consoles are tinted, so they separate at a glance.
                        let nth =
                            s.sources[source].streams[..stream].iter().filter(|x| matches!(x.data, StreamData::Uart(_))).count() + source;
                        let tag = if nth == 0 { theme.muted } else { theme.probe(nth) };
                        p.with_clip_rect(Rect::from_x_y_ranges(x..=text_x - 8.0, r.y_range())).text(
                            pos2(x, y),
                            Align2::LEFT_CENTER,
                            &st.name,
                            sans(12.0),
                            tag,
                        );
                        let color = if l.severity == Severity::Info { theme.text } else { theme.severity(l.severity) };
                        p.text(pos2(text_x, y), Align2::LEFT_CENTER, &l.text, mono(12.5), color);
                    }
                    Item::Finding(f) => {
                        let f = &s.analyzer.findings[f];
                        let color = theme.severity(f.severity);
                        p.rect_filled(r, 0.0, color.gamma_multiply(0.07));
                        let k = 4.0;
                        let c = pos2(x + 6.0, y);
                        p.add(egui::Shape::convex_polygon(
                            [vec2(0.0, -k), vec2(k, 0.0), vec2(0.0, k), vec2(-k, 0.0)].map(|d| c + d).to_vec(),
                            color,
                            egui::Stroke::NONE,
                        ));
                        p.text(
                            pos2(x + 18.0, y),
                            Align2::LEFT_CENTER,
                            match (f.kind, &s.stream(f.place).data) {
                                (Kind::Rail, _) => "rail",
                                (_, StreamData::Can(_)) => "CAN",
                                _ => "logic",
                            },
                            sans(12.0),
                            color,
                        );
                        let title = p.text(pos2(text_x, y), Align2::LEFT_CENTER, &f.title, sans(13.0), color);
                        p.text(pos2(title.right() + 12.0, y), Align2::LEFT_CENTER, &f.detail, sans(12.0), theme.muted);
                    }
                    Item::Packet { decoder, index } => {
                        let Some((b, k)) = d.get(decoder).and_then(|b| Some((b, b.packet(index)?))) else { continue };
                        let port = b.protocol() == Protocol::Port;
                        let name = if port { &s.sources[b.source].streams[b.stream].name } else { b.protocol().name() };
                        let tag = if port { theme.muted } else { theme.probe(b.source) };
                        p.with_clip_rect(Rect::from_x_y_ranges(x..=text_x - 8.0, r.y_range())).text(
                            pos2(x, y),
                            Align2::LEFT_CENTER,
                            name,
                            sans(12.0),
                            tag,
                        );
                        let color = match b.severity(k) {
                            Severity::Info => theme.text,
                            bad => theme.severity(bad),
                        };
                        let text = b.describe(k, if port { view.serial } else { b.format });
                        p.text(pos2(text_x, y), Align2::LEFT_CENTER, text, mono(12.5), color);
                        if resp.double_clicked() {
                            // Close enough to read the bytes on the timeline.
                            let clock = &s.sources[b.source].clock;
                            let (a, z) = (clock.to_session(k.t0) as f64, clock.to_session(k.t1) as f64);
                            let pad = ((z - a) * 0.08).max(1_000.0);
                            view.go(a - pad, z + pad);
                            view.show_lane = (!port).then(|| crate::timeline::bus_place(b, 0));
                        }
                    }
                    Item::Open { .. } => {}
                    Item::Marker(m) => {
                        p.text(pos2(x, y), Align2::LEFT_CENTER, "marker", sans(12.0), theme.ok);
                        p.text(pos2(text_x, y), Align2::LEFT_CENTER, &s.markers[m].text, sans(13.0), theme.ok);
                    }
                }
                if resp.clicked() && !resp.double_clicked() {
                    view.cursors[0] = Some(t);
                    view.show_time(t);
                }
                if matches!(item, Item::Line { .. } | Item::Packet { .. }) {
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.copy_text(line_of(s, d, item, view.serial).map_or(String::new(), |l| l.text));
                            ui.close();
                        }
                    });
                }
            }
        });
    }

    /// The console as the whole view: long lines wrap, unfinished ones show, and the
    /// newest line stays in sight until the user scrolls away from it.
    /// Returns false, drawing nothing, when there are no rows.
    pub fn show_full(&mut self, ui: &mut Ui, s: &Session, d: &Decoders, view: &mut View, theme: &Theme, live: bool) -> bool {
        let rebuilt = self.rebuild(s, d, view.serial, ui.input(|i| i.time), true);
        if self.rows.is_empty() {
            return false;
        }
        let font = mono(13.5);
        let glyph = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        // With one port on screen, naming it on every line says nothing.
        let tags = s.shown().flat_map(|(_, x)| &x.streams).filter(|x| matches!(x.data, StreamData::Uart(_))).count() > 1;
        let gutter = 122.0;
        let text_x = gutter + 16.0 + if tags { 136.0 } else { 0.0 };
        let columns = (((ui.available_width() - text_x - 20.0) / glyph) as usize).max(20);
        if rebuilt || self.wrap.0 != columns {
            let mut at = 0;
            let mut starts = Vec::with_capacity(self.rows.len() + 1);
            for (_, item) in &self.rows {
                starts.push(at);
                at += match *item {
                    // A row of bytes has a known longest length.
                    Item::Packet { .. } if columns >= [66, 82, 162, 66][view.serial as usize] => 1,
                    Item::Line { source, stream, index } => match &s.sources[source].streams[stream].data {
                        StreamData::Uart(u) => u.lines.get(index).map_or(1, |l| wrapped_rows(&l.text, columns)),
                        _ => 1,
                    },
                    _ => line_of(s, d, *item, view.serial).map_or(1, |l| wrapped_rows(&l.text, columns)),
                };
            }
            starts.push(at);
            self.wrap = (columns, starts);
        }
        let starts = &self.wrap.1;
        let height = starts[self.rows.len()] as f32 * FULL_ROW + 2.0 * FULL_PAD;
        let area_rect = ui.available_rect_before_wrap();
        let bottom = (height - area_rect.height()).max(0.0);
        ui.painter().vline(area_rect.left() + gutter, area_rect.y_range(), egui::Stroke::new(1.0, theme.grid));

        let mut area = ScrollArea::vertical().id_salt("full-console").auto_shrink(false);
        if let Some(t) = view.reveal.take() {
            let i = self.rows.partition_point(|r| r.0 <= t).saturating_sub(1);
            area = area.vertical_scroll_offset((starts[i] as f32 * FULL_ROW - area_rect.height() * 0.4).clamp(0.0, bottom));
        } else if live && view.follow {
            // egui springs back from anything past the end it knew last frame, so new
            // lines come into view one frame later.
            area = area.vertical_scroll_offset(bottom.min(self.scrolled.1));
        }
        let out = area.show_viewport(ui, |ui, visible| {
            ui.set_height(height);
            let origin = ui.max_rect().min;
            let first = ((visible.top() - FULL_PAD) / FULL_ROW).max(0.0) as usize;
            let last = ((visible.bottom() - FULL_PAD) / FULL_ROW).max(0.0) as usize + 1;
            let from = starts.partition_point(|&x| x <= first).saturating_sub(1);
            for i in from..self.rows.len() {
                if starts[i] > last {
                    break;
                }
                let (t, item) = self.rows[i];
                let r = Rect::from_min_size(
                    pos2(origin.x, origin.y + FULL_PAD + starts[i] as f32 * FULL_ROW),
                    vec2(ui.available_width(), (starts[i + 1] - starts[i]) as f32 * FULL_ROW),
                );
                let resp = ui.interact(r, ui.scope_id().with(("row", i)), Sense::click());
                let p = ui.painter_at(r);
                let line = line_of(s, d, item, view.serial);
                let severity = line.as_ref().map_or(Severity::Info, |l| l.severity);
                let selected = view.cursors[0] == Some(t);
                if severity > Severity::Info {
                    p.rect_filled(r, 0.0, theme.severity(severity).gamma_multiply(0.08));
                }
                if selected {
                    p.rect_filled(r, 0.0, theme.gold.gamma_multiply(0.13));
                } else if resp.hovered() {
                    p.rect_filled(r, 0.0, theme.raised.gamma_multiply(0.55));
                }
                if selected || severity > Severity::Info {
                    let edge = if selected { theme.gold } else { theme.severity(severity) };
                    p.rect_filled(Rect::from_min_size(r.min, vec2(3.0, r.height())), 0.0, edge);
                }
                let y = r.top() + FULL_ROW / 2.0;
                let when_color = if selected { theme.gold } else { theme.faint };
                p.text(pos2(r.left() + gutter - 14.0, y), Align2::RIGHT_CENTER, self.when(i, view, 1e6), mono(12.0), when_color);
                let x = r.left() + text_x;
                let port = match item {
                    Item::Line { source, stream, .. } | Item::Open { source, stream } => Some((source, stream)),
                    Item::Packet { decoder, .. } => d.get(decoder).map(|b| (b.source, b.stream)),
                    _ => None,
                };
                if let (true, Some((source, stream))) = (tags, port) {
                    let src = &s.sources[source];
                    // Plain adapters all call their stream "console"; the port tells them apart.
                    let name = if src.streams.len() > 1 { &src.streams[stream].name } else { &src.name };
                    let clip = Rect::from_x_y_ranges(r.left() + gutter + 16.0..=x - 12.0, r.y_range());
                    p.with_clip_rect(clip).text(pos2(clip.left(), y), Align2::LEFT_CENTER, name, sans(12.5), theme.probe(source));
                }
                match (&line, item) {
                    (Some(l), _) => {
                        let color = if severity == Severity::Info { theme.text } else { theme.severity(severity) };
                        let mut end = pos2(x, y);
                        for (n, part) in wrapped(&l.text, columns).enumerate() {
                            let at = pos2(x, y + n as f32 * FULL_ROW);
                            end = p.text(at, Align2::LEFT_CENTER, part, font.clone(), color).right_center();
                        }
                        if live && matches!(item, Item::Open { .. }) {
                            let caret = Rect::from_min_size(pos2(end.x + glyph * 0.5, end.y - 8.0), vec2(glyph, 16.0));
                            p.rect_filled(caret, 1.0, theme.gold);
                        }
                    }
                    (None, Item::Marker(m)) => {
                        let label = format!("{}  {}", egui_phosphor::regular::FLAG, s.markers[m].text);
                        p.text(pos2(x, y), Align2::LEFT_CENTER, label, sans(13.5), theme.ok);
                    }
                    _ => {}
                }
                if resp.clicked() {
                    // A second click lets go again.
                    view.cursors[0] = (!selected).then_some(t);
                }
                if let Some(l) = line {
                    resp.context_menu(|ui| {
                        if ui.button("Copy line").clicked() {
                            ui.copy_text(l.text);
                            ui.close();
                        }
                    });
                }
            }
        });
        // Scrolling up pauses, reaching the end again resumes.
        let offset = out.state.clamped_offset().y;
        let at_bottom = offset >= bottom - 1.0;
        // New lines move the end away; only moving back is the user's doing.
        let moved_back = offset < self.scrolled.0.min(bottom) - 0.5;
        self.scrolled = (offset, bottom);
        if live && view.follow && moved_back {
            view.follow = false;
        } else if live && at_bottom && !self.at_bottom {
            view.follow = true;
        }
        self.at_bottom = at_bottom;
        if live && !view.follow && !at_bottom {
            let r = Rect::from_center_size(area_rect.center_bottom() - vec2(0.0, 30.0), vec2(160.0, 30.0));
            let text = egui::RichText::new(format!("{}  Jump to latest", egui_phosphor::regular::ARROW_DOWN)).color(theme.text);
            let button = egui::Button::new(text).fill(theme.raised).stroke(egui::Stroke::new(1.0, theme.faint)).corner_radius(15);
            let r = ui.put(r, button);
            theme.hover(ui, &r, theme.text, 15);
            view.follow = r.clicked();
        }
        ui.painter().hline(area_rect.x_range(), area_rect.top(), egui::Stroke::new(1.0, theme.line));
        true
    }
}

/// The text behind a row, for those that are one line of text.
fn line_of(s: &Session, d: &Decoders, item: Item, serial: Format) -> Option<Line> {
    let uart = |source: usize, stream: usize| match &s.sources[source].streams[stream].data {
        StreamData::Uart(u) => Some(u),
        _ => None,
    };
    match item {
        Item::Line { source, stream, index } => uart(source, stream)?.lines.get(index).cloned(),
        Item::Open { source, stream } => uart(source, stream)?.open_line(),
        Item::Packet { decoder, index } => {
            let b = d.get(decoder)?;
            let k = b.packet(index)?;
            let f = if b.protocol() == Protocol::Port { serial } else { b.format };
            Some(Line { t0: k.t0, t1: k.t1, text: b.describe(k, f), severity: b.severity(k) })
        }
        _ => None,
    }
}

fn wrapped_rows(text: &str, columns: usize) -> usize {
    // Bytes bound characters from above, which settles nearly every line.
    if text.len() <= columns { 1 } else { text.chars().count().div_ceil(columns).max(1) }
}

/// Cut like a terminal does, at the column rather than between words.
fn wrapped(text: &str, columns: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let cut = rest.char_indices().nth(columns).map_or(rest.len(), |c| c.0);
        let (part, tail) = rest.split_at(cut);
        rest = tail;
        Some(part)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapping_counts_what_it_draws() {
        for text in ["short", "exactly ten", "0123456789", "0123456789a", "±±±±±±±±±±±±±±±±±±±±±", "é"] {
            let parts: Vec<_> = wrapped(text, 10).collect();
            assert_eq!(parts.concat(), text);
            assert_eq!(parts.len(), wrapped_rows(text, 10));
            assert!(parts.iter().all(|p| p.chars().count() <= 10));
        }
    }
}
