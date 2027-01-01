//! CAN traffic: the lane on the timeline, and the table of messages.

use crate::{
    Theme, View,
    console::TimeMode,
    theme::{mono, mono_medium, sans},
    view::clock_text,
};
use bbench_ingest::{
    Ns, Session,
    analyze::{Place, fmt_ns},
    can::{CanId, CanStore, Filter, error_text},
    protocol::can_flags,
    session::StreamData,
};
use egui::{Align2, Color32, Rect, ScrollArea, Sense, Stroke, Ui, pos2, vec2};

/// Every CAN bus on screen.
pub fn buses(s: &Session) -> impl Iterator<Item = (Place, &str, &CanStore)> {
    s.shown().flat_map(|(source, x)| {
        x.streams.iter().enumerate().filter_map(move |(stream, st)| match &st.data {
            StreamData::Can(c) => Some((Place { source, stream, line: 0 }, st.name.as_str(), c)),
            _ => None,
        })
    })
}

/// `500k`, `1M`, `83.3k`.
pub fn bitrate(c: &CanStore) -> String {
    let short = |r: u32| match r {
        r if r >= 1_000_000 => format!("{}M", r as f64 / 1e6),
        r => format!("{}k", (r as f64 / 100.0).round() / 10.0),
    };
    if c.data_bitrate > 0 { format!("{}/{}", short(c.bitrate), short(c.data_bitrate)) } else { short(c.bitrate) }
}

/// The lane: one box per message, or how busy the bus was when they get too small.
pub(crate) fn lane(
    p: &egui::Painter,
    c: &CanStore,
    x: impl Fn(Ns) -> f32,
    t: impl Fn(f32) -> Ns,
    r: Rect,
    filter: &Filter,
    color: Color32,
    theme: &Theme,
) {
    let clip = p.clip_rect().intersect(r);
    let (from, to) = (t(clip.left()), t(clip.right()));
    let band = r.y_range().shrink(3.0);
    let (first, last) = (c.first_after(from), c.messages.partition_point(|m| m.t0 < to));
    // Half a point per message is a texture, not information.
    let crowded = last.saturating_sub(first) as f32 > clip.width() / 5.0;
    if crowded {
        let mut left = clip.left();
        while left < clip.right() {
            let load = c.load(t(left), t(left + 2.0)) as f32;
            let top = band.max - band.span() * load;
            p.rect_filled(Rect::from_x_y_ranges(left..=left + 2.0, top..=band.max), 0.0, color.gamma_multiply(0.75));
            left += 2.0;
        }
    } else {
        for i in first..last {
            let m = &c.messages[i];
            let Some(k) = m.key() else { continue };
            let wanted = filter.matches(Some(k));
            let tone = if wanted { theme.can_id(k.id) } else { theme.faint.gamma_multiply(0.45) };
            let (x0, x1) = (x(m.t0), x(m.t1));
            let cell = Rect::from_x_y_ranges(x0..=x1.max(x0 + 2.0), band);
            if cell.width() < 6.0 {
                p.rect_filled(cell, 1.0, tone.gamma_multiply(0.8));
            } else {
                p.rect(cell, 4.0, tone.gamma_multiply(0.16), Stroke::new(1.0, tone.gamma_multiply(0.75)), egui::StrokeKind::Inside);
            }
            if !wanted {
                continue;
            }
            let id = k.to_string();
            let text = if m.is(can_flags::REMOTE) { "requested".into() } else { bbench_ingest::can::hex(c.data(i)) };
            let need = |chars: usize| chars as f32 * 7.0 + 10.0;
            let inside = cell.intersect(clip);
            // What does not fit into the box goes into the quiet after it, if there is enough of that.
            let quiet = c.messages.get(i + 1).map_or(f32::MAX, |n| x(n.t0)).min(clip.right()) - cell.right();
            let area = if inside.width() >= need(id.len() + 1 + text.len()) || quiet < need(id.len()) || quiet < inside.width() {
                inside
            } else {
                Rect::from_x_y_ranges(cell.right()..=cell.right() + quiet, band)
            };
            if area.width() < need(id.len()) - 4.0 || area.left() < clip.left() {
                continue;
            }
            let inner = p.with_clip_rect(area.with_max_x(area.right() - 2.0).intersect(clip));
            let g = inner.text(pos2(area.left() + 5.0, r.center().y), Align2::LEFT_CENTER, &id, mono_medium(11.5), tone);
            if area.width() > need(id.len() + 4) {
                inner.text(pos2(g.right() + 7.0, r.center().y), Align2::LEFT_CENTER, text, mono(11.5), theme.text);
            }
        }
    }
    // Errors stand out at every zoom.
    if filter.matches(None) {
        let first = c.errors.partition_point(|&i| c.messages[i].t1 < from);
        let mut drawn = f32::MIN;
        for m in c.errors[first..].iter().map(|&i| &c.messages[i]).take_while(|m| m.t0 < to) {
            let (x0, x1) = (x(m.t0), x(m.t1));
            if x0 - drawn < 1.0 {
                continue;
            }
            drawn = x0;
            p.rect_filled(Rect::from_x_y_ranges(x0..=x1.max(x0 + 2.0), band), 1.0, theme.error);
            if x1 - x0 > 44.0 {
                p.text(pos2(x0 + 5.0, r.center().y), Align2::LEFT_CENTER, "error", sans(11.5), theme.mask);
            }
        }
    }
}

const ROW: f32 = 20.0;

pub struct CanTable {
    pub filter: String,
    /// One row for each identifier instead of every message.
    pub by_id: bool,
    pub time: TimeMode,
    problem: Option<String>,
    rows: Vec<(Place, usize)>,
    /// What `rows` was built from, and how much of each bus is in it.
    built: (Option<(Filter, Vec<Place>)>, Vec<usize>, u64),
    built_at: f64,
    playing: bool,
}
impl Default for CanTable {
    fn default() -> Self {
        Self {
            filter: String::new(),
            by_id: false,
            time: TimeMode::Session,
            problem: None,
            rows: vec![],
            built: (None, vec![], 0),
            built_at: 0.0,
            playing: false,
        }
    }
}

/// Left edge of each column, and its title.
struct Columns(Vec<(f32, &'static str)>);
impl Columns {
    fn x(&self, name: &str) -> f32 {
        self.0.iter().find(|c| c.1 == name).map_or(0.0, |c| c.0)
    }
}

impl CanTable {
    /// Rows, and identifiers or messages they stand for.
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }
    /// Why the filter cannot be used. The last one that could stays in force.
    pub fn problem(&self) -> Option<&str> {
        self.problem.as_deref()
    }

    /// Read the filter as typed, so that the timeline follows it as well.
    pub fn apply_filter(&mut self, view: &mut View) {
        match Filter::parse(&self.filter) {
            Ok(f) => (view.can, self.problem) = (f, None),
            Err(e) => self.problem = Some(e),
        }
    }

    fn rebuild(&mut self, s: &Session, view: &View, now: f64) {
        let places: Vec<Place> = buses(s).map(|b| b.0).collect();
        let key = (view.can.clone(), places);
        let same = self.built.0.as_ref() == Some(&key);
        if same && (s.revision == self.built.2 || now - self.built_at < 0.1) {
            return;
        }
        if !same {
            self.rows.clear();
            self.built.1 = vec![0; key.1.len()];
        }
        // Each message is tried once, however long the recording grows.
        for ((place, _, c), tried) in buses(s).zip(&mut self.built.1) {
            self.rows.extend((*tried..c.messages.len()).filter(|i| view.can.matches(c.messages[*i].key())).map(|i| (place, i)));
            *tried = c.messages.len();
        }
        if key.1.len() > 1 {
            self.rows.sort_by_cached_key(|r| time_of(s, *r));
        }
        (self.built.0, self.built.2, self.built_at) = (Some(key), s.revision, now);
    }

    pub fn show(&mut self, ui: &mut Ui, s: &Session, view: &mut View, theme: &Theme) {
        self.rebuild(s, view, ui.input(|i| i.time));
        let several = self.built.1.len() > 1;
        if buses(s).all(|b| b.2.messages.is_empty()) {
            return empty(ui, "Nothing on the bus yet. If it stays silent, check the wiring and the bit rate.", theme);
        }
        if self.by_id { self.ids(ui, s, view, theme, several) } else { self.messages(ui, s, view, theme, several) }
    }

    fn messages(&mut self, ui: &mut Ui, s: &Session, view: &mut View, theme: &Theme, several: bool) {
        if self.rows.is_empty() {
            return empty(ui, "No message matches this filter", theme);
        }
        let mut at = vec![(108.0, "Time"), (122.0, "Bus")];
        let x = if several { 200.0 } else { 122.0 };
        at.extend([(x, "ID"), (x + 84.0, "Type"), (x + 148.0, "Len"), (x + 184.0, "Since last"), (x + 270.0, "Data")]);
        at.retain(|c| several || c.1 != "Bus");
        let col = Columns(at);
        header(ui, theme, &col);
        ui.spacing_mut().item_spacing.y = 0.0;
        let resolution = if view.span() < 5e8 { 1e3 } else { 1e6 };
        let before = |t: Ns| self.rows.partition_point(|r| time_of(s, *r) <= t).saturating_sub(1);
        let current = view.hover.or(view.cursors[0]).map(before);
        let mut area = ScrollArea::vertical().id_salt("can-messages").auto_shrink(false).stick_to_bottom(view.follow);
        if let Some(t) = view.reveal_can.take() {
            area = area.vertical_scroll_offset((before(t) as f32 * ROW - ui.available_height() * 0.4).max(0.0));
        } else if view.follow && !self.playing {
            area = area.vertical_scroll_offset((self.rows.len() as f32 * ROW - ui.available_height()).max(0.0));
        }
        self.playing = view.follow;
        area.show_rows(ui, ROW, self.rows.len(), |ui, range| {
            for n in range {
                let (place, i) = self.rows[n];
                let (StreamData::Can(c), t) = (&s.stream(place).data, time_of(s, self.rows[n])) else { continue };
                let m = &c.messages[i];
                let (r, resp, p) = row(ui, theme, current == Some(n));
                let y = r.center().y;
                if resp.hovered() {
                    view.hover = Some(t);
                }
                let when = match self.time {
                    TimeMode::Session => clock_text(t, resolution),
                    TimeMode::Delta => n.checked_sub(1).map_or("0".into(), |k| format!("+{}", fmt_ns(t - time_of(s, self.rows[k])))),
                    TimeMode::Cursor => fmt_ns(t - view.cursors[0].unwrap_or(0)),
                };
                p.text(pos2(r.left() + 108.0, y), Align2::RIGHT_CENTER, when, mono(12.0), theme.faint);
                let put = |name: &str, text: &str, color| {
                    p.text(pos2(r.left() + col.x(name), y), Align2::LEFT_CENTER, text, mono(12.5), color);
                };
                if several {
                    let clip = Rect::from_x_y_ranges(r.left() + 122.0..=r.left() + 192.0, r.y_range());
                    let name = &s.stream(place).name;
                    p.with_clip_rect(clip).text(pos2(clip.left(), y), Align2::LEFT_CENTER, name, sans(12.0), theme.probe(place.source));
                }
                match m.key() {
                    None => {
                        p.rect_filled(r, 0.0, theme.error.gamma_multiply(0.07));
                        put("ID", "error", theme.error);
                        put("Type", error_text(m.id), theme.error);
                    }
                    Some(k) => {
                        put("ID", &k.to_string(), theme.can_id(k.id));
                        put("Type", m.kind(), theme.muted);
                        put("Len", &m.len.to_string(), theme.muted);
                        let last = c.previous(i).map_or(String::new(), |b| fmt_ns(m.t0 - c.messages[b].t0));
                        put("Since last", &last, theme.faint);
                        if m.is(can_flags::REMOTE) {
                            put("Data", "requested", theme.muted);
                        }
                        data(&p, pos2(r.left() + col.x("Data"), y), c.data(i), c.previous(i).map(|b| c.data(b)), theme);
                    }
                }
                if resp.double_clicked() {
                    let clock = &s.sources[place.source].clock;
                    let (a, b) = (clock.to_session(m.t0) as f64, clock.to_session(m.t1) as f64);
                    view.go(a - (b - a), b + (b - a) * 3.0);
                    view.show_lane = Some(place);
                } else if resp.clicked() {
                    view.cursors[0] = Some(t);
                    view.show_time(t);
                }
                resp.context_menu(|ui| {
                    if ui.button("Copy message").clicked() {
                        ui.copy_text(c.describe(i));
                        ui.close();
                    }
                    self.choices(ui, m.key());
                });
            }
        });
        self.take_choice(ui, view);
    }

    fn ids(&mut self, ui: &mut Ui, s: &Session, view: &mut View, theme: &Theme, several: bool) {
        let x = if several { 88.0 } else { 14.0 };
        let mut at = vec![(14.0, "Bus"), (x, "ID"), (x + 84.0, "Type"), (x + 148.0, "Len"), (x + 184.0, "Count"), (x + 246.0, "Every")];
        at.extend([(x + 318.0, "Shortest to longest"), (x + 478.0, "Data")]);
        at.retain(|c| several || c.1 != "Bus");
        let col = Columns(at);
        header(ui, theme, &col);
        ui.spacing_mut().item_spacing.y = 0.0;
        let all: Vec<(Place, &str, &CanStore, CanId)> =
            buses(s).flat_map(|(p, n, c)| c.ids.keys().map(move |k| (p, n, c, *k))).filter(|x| view.can.matches(Some(x.3))).collect();
        if all.is_empty() {
            return empty(ui, "No identifier matches this filter", theme);
        }
        // While looking back, the table shows the bus as it was under the pointer or cursor.
        let moment = view.hover.or(view.cursors[0]).filter(|_| !view.follow);
        ScrollArea::vertical().id_salt("can-ids").auto_shrink(false).show_rows(ui, ROW, all.len(), |ui, range| {
            for &(place, name, c, k) in &all[range] {
                let (stats, clock) = (&c.ids[&k], &s.sources[place.source].clock);
                let i = moment.map_or(Some(stats.last), |t| c.latest(k, clock.to_device(t)));
                let (r, resp, p) = row(ui, theme, false);
                let y = r.center().y;
                let put = |name: &str, text: &str, color| {
                    p.text(pos2(r.left() + col.x(name), y), Align2::LEFT_CENTER, text, mono(12.5), color);
                };
                if several {
                    let clip = Rect::from_x_y_ranges(r.left() + 14.0..=r.left() + 80.0, r.y_range());
                    p.with_clip_rect(clip).text(pos2(clip.left(), y), Align2::LEFT_CENTER, name, sans(12.0), theme.probe(place.source));
                }
                put("ID", &k.to_string(), theme.can_id(k.id));
                put("Count", &stats.count.to_string(), theme.muted);
                put("Every", &stats.cycle().map_or("–".into(), fmt_ns), theme.text);
                put("Shortest to longest", &stats.gaps.map_or("–".into(), |(a, b)| format!("{} to {}", fmt_ns(a), fmt_ns(b))), theme.faint);
                if let Some(i) = i {
                    let m = &c.messages[i];
                    put("Type", m.kind(), theme.muted);
                    put("Len", &m.len.to_string(), theme.muted);
                    data(&p, pos2(r.left() + col.x("Data"), y), c.data(i), c.previous(i).map(|b| c.data(b)), theme);
                    if resp.clicked() {
                        let t = clock.to_session(m.t0);
                        view.cursors[0] = Some(t);
                        view.show_time(t);
                    }
                } else {
                    put("Data", "not seen yet", theme.faint);
                }
                resp.context_menu(|ui| self.choices(ui, Some(k)));
            }
        });
        self.take_choice(ui, view);
    }

    fn choices(&self, ui: &mut Ui, k: Option<CanId>) {
        let word = k.map_or("err".to_owned(), |k| k.to_string());
        let set = |ui: &mut Ui, text: String| {
            ui.ctx().data_mut(|d| d.insert_temp(choice_id(), text));
            ui.close();
        };
        if ui.button(format!("Show only {word}")).clicked() {
            set(ui, word.clone());
        }
        if ui.button(format!("Leave out {word}")).clicked() {
            set(ui, format!("{} !{word}", self.filter.trim()).trim().to_owned());
        }
        if !self.filter.is_empty() && ui.button("Show everything").clicked() {
            set(ui, String::new());
        }
    }
    fn take_choice(&mut self, ui: &Ui, view: &mut View) {
        if let Some(t) = ui.ctx().data_mut(|d| d.remove_temp::<String>(choice_id())) {
            self.filter = t;
            self.apply_filter(view);
        }
    }
}

fn empty(ui: &mut Ui, text: &str, theme: &Theme) {
    ui.centered_and_justified(|ui| ui.label(egui::RichText::new(text).color(theme.faint)));
}

fn choice_id() -> egui::Id {
    egui::Id::unique("can-filter-choice")
}

fn time_of(s: &Session, (place, i): (Place, usize)) -> Ns {
    let StreamData::Can(c) = &s.stream(place).data else { return 0 };
    s.sources[place.source].clock.to_session(c.messages[i].t0)
}

fn header(ui: &mut Ui, theme: &Theme, col: &Columns) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 20.0), Sense::hover());
    let p = ui.painter_at(r);
    for (x, name) in &col.0 {
        let align = if *name == "Time" { Align2::RIGHT_CENTER } else { Align2::LEFT_CENTER };
        p.text(pos2(r.left() + x, r.center().y), align, name, sans(11.5), theme.faint);
    }
    p.hline(r.x_range(), p.round_to_pixel_center(r.bottom() - 1.0), Stroke::new(1.0, theme.line));
}

fn row(ui: &mut Ui, theme: &Theme, current: bool) -> (Rect, egui::Response, egui::Painter) {
    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), ROW), Sense::click());
    let p = ui.painter_at(r);
    if resp.hovered() {
        p.rect_filled(r, 0.0, theme.raised);
    } else if current {
        p.rect_filled(r, 0.0, theme.gold.gamma_multiply(0.13));
    }
    (r, resp, p)
}

/// Bytes that differ from the message before are bright, so that the eye finds what moves.
fn data(p: &egui::Painter, at: egui::Pos2, now: &[u8], before: Option<&[u8]>, theme: &Theme) {
    let mut job = egui::text::LayoutJob::default();
    for (i, b) in now.iter().enumerate() {
        let moved = before.is_some_and(|o| o.get(i) != Some(b));
        let color = if moved { theme.gold } else { theme.text };
        job.append(&format!("{b:02X}"), if i > 0 { 7.0 } else { 0.0 }, egui::TextFormat::simple(mono(12.5), color));
    }
    let g = p.layout_job(job);
    p.galley(pos2(at.x, at.y - g.size().y / 2.0), g, theme.text);
}
