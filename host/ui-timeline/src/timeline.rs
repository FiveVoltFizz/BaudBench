//! The timeline canvas. Lanes run from cause to symptom, top to bottom: power
//! rails, then logic, then consoles. Every lane shares one time axis.

use crate::{
    Theme, View, can,
    gpu::Traces,
    theme::{bold, mono, mono_medium, sans},
    view::{RailScale, clock_text, nice_step},
};
use bbench_ingest::{
    Ns, Session,
    analyze::{Place, fmt_ns},
    decode::{Decoder, Decoders, Format, Kind, Mark},
    session::{Incident, StreamData},
    store::{AnalogStore, EdgeStore, Segment, Severity, UartStore},
};
use egui::{Align2, Color32, CursorIcon, Pos2, Rect, Sense, Shape, Stroke, Ui, Vec2, pos2, vec2};

const HEADER: f32 = 164.0;
const OVERVIEW: f32 = 30.0;
const RULER: f32 = 30.0;
const LOGIC: f32 = 24.0;
const CONSOLE: f32 = 30.0;
const SECTION_GAP: f32 = 9.0;

pub struct Lane {
    pub place: Place,
    pub name: String,
    pub color: Color32,
    /// 0 power, 1 logic, 2 console.
    pub section: u8,
    /// Decoded values instead of a signal: position in [`Decoders::buses`], and row.
    pub bus: Option<(usize, usize)>,
}

/// Where a decoder's lane lives, next to the real lines of the port.
pub fn bus_place(d: &Decoder, row: usize) -> Place {
    Place { source: d.source, stream: d.stream, line: 1000 + d.id * 2 + row }
}

/// All lanes with the decoded buses, each under the last line it is made of.
fn with_buses(s: &Session, d: &Decoders, theme: &Theme) -> Vec<Lane> {
    let mut out = lanes(s, theme);
    for (i, b) in d.buses.iter().enumerate() {
        let lines = b.protocol().lines();
        let on_port = |l: &Lane| (l.place.source, l.place.stream) == (b.source, b.stream);
        let mine = |l: &Lane| on_port(l) && l.bus.is_none() && lines.contains(&l.place.line);
        let Some(mut at) = out.iter().rposition(mine) else { continue };
        while out.get(at + 1).is_some_and(|l| l.bus.is_some()) {
            at += 1;
        }
        for row in 0..b.rows() {
            let name = match (b.rows(), row) {
                (2, 0) => "SPI MOSI".into(),
                (2, _) => "SPI MISO".into(),
                _ => b.protocol().name().to_owned(),
            };
            let lane = Lane { place: bus_place(b, row), name, color: theme.probe(b.source), section: 1, bus: Some((i, row)) };
            out.insert(at + 1 + row, lane);
        }
    }
    out
}

/// Every lane in display order, hidden ones included.
pub fn lanes(s: &Session, theme: &Theme) -> Vec<Lane> {
    let mut out = vec![];
    for (si, src) in s.shown() {
        // Counted in the order of arrival, so that a rail keeps its color wherever it is moved.
        let before = s.sources[..si].iter().flat_map(|x| &x.streams);
        let mut rail = before.filter(|x| matches!(x.data, StreamData::Adc(_))).count();
        for (i, st) in src.streams.iter().enumerate() {
            let place = Place { source: si, stream: i, line: 0 };
            match &st.data {
                StreamData::Adc(_) => {
                    out.push(Lane { place, name: st.name.clone(), color: theme.rail(rail), section: 0, bus: None });
                    rail += 1;
                }
                StreamData::Gpio(g) => out.extend(g.names.iter().enumerate().map(|(line, n)| Lane {
                    place: Place { line, ..place },
                    name: n.clone(),
                    color: theme.probe(si),
                    section: 1,
                    bus: None,
                })),
                StreamData::Can(_) => out.push(Lane { place, name: st.name.clone(), color: theme.probe(si), section: 1, bus: None }),
                StreamData::Uart(_) => out.push(Lane { place, name: st.name.clone(), color: theme.text, section: 2, bus: None }),
            }
        }
    }
    // Nets watched by several probes sit next to each other, ready to compare.
    let order: Vec<String> = out.iter().map(|l| l.name.clone()).collect();
    out.sort_by_key(|l| (l.section, if l.section == 1 { order.iter().position(|n| *n == l.name) } else { None }));
    out
}

/// Maps between session time, probe time and pixels for one lane.
#[derive(Clone, Copy)]
struct Scale {
    t0: f64,
    ns_per_pt: f64,
    x0: f32,
    x1: f32,
}
impl Scale {
    fn x(&self, t: Ns) -> f32 {
        (self.x0 as f64 + (t as f64 - self.t0) / self.ns_per_pt).clamp(-1e6, 1e6) as f32
    }
    fn t(&self, x: f32) -> Ns {
        (self.t0 + (x - self.x0) as f64 * self.ns_per_pt) as Ns
    }
}

pub fn show(ui: &mut Ui, s: &Session, d: &Decoders, incidents: &[Incident], view: &mut View, theme: &Theme, gpu: bool) {
    let full = ui.available_rect_before_wrap();
    ui.allocate_rect(full, Sense::hover());
    let plot = Rect::from_min_max(full.min + vec2(HEADER, OVERVIEW + RULER), full.max);
    if plot.width() < 40.0 || plot.height() < 20.0 {
        return;
    }
    let p = ui.painter_at(full);
    p.rect_filled(full, 0.0, theme.mask);

    // --- Layout: fixed logic and console lanes, rails share what is left.
    let lanes: Vec<Lane> = with_buses(s, d, theme).into_iter().filter(|l| !view.hidden.contains(&l.place)).collect();
    let rails = lanes.iter().filter(|l| l.section == 0).count() as f32;
    let sections = lanes.windows(2).filter(|w| w[0].section != w[1].section).count() as f32;
    // Consoles are pinned to the bottom edge; rails and logic scroll above them.
    let consoles = lanes.iter().filter(|l| l.section == 2).count() as f32 * CONSOLE;
    let fixed = lanes.iter().filter(|l| l.section == 1).count() as f32 * LOGIC + sections * SECTION_GAP + 4.0;
    let room = plot.height() - consoles;
    let rail_h = ((room - fixed) / rails.max(1.0)).clamp(46.0, 150.0);
    let total = fixed + rail_h * rails;
    let overflow = (total - room).max(0.0);
    view.lane_scroll = view.lane_scroll.clamp(0.0, overflow);
    if let Some(i) = view.show_lane.take().and_then(|p| lanes.iter().position(|l| l.place == p && l.section < 2)) {
        let above = lanes[..i].iter().map(|l| [rail_h, LOGIC][l.section as usize]).sum::<f32>() + lanes[i].section as f32 * SECTION_GAP;
        let h = [rail_h, LOGIC][lanes[i].section as usize];
        if above < view.lane_scroll || above + h > view.lane_scroll + room {
            view.lane_scroll = (above - (room - h) / 2.0).clamp(0.0, overflow);
        }
    }
    let mut y = plot.top() + 4.0 - view.lane_scroll;
    let mut section = None;
    let rects: Vec<Rect> = lanes
        .iter()
        .map(|l| {
            if section.replace(l.section).is_some_and(|x| x != l.section) {
                y += SECTION_GAP;
                if l.section == 2 && overflow > 0.0 {
                    y = plot.bottom() - consoles;
                }
            }
            let h = [rail_h, LOGIC, CONSOLE][l.section as usize];
            let r = Rect::from_min_size(pos2(plot.left(), y), vec2(plot.width(), h));
            y += h;
            r
        })
        .collect();
    let pinned = lanes.iter().zip(&rects).find(|(l, _)| l.section == 2).map_or(plot.bottom(), |(_, r)| r.top());
    let upper = plot.with_max_y(pinned - 1.0);
    let scale = |v: &View| Scale { t0: v.t0, ns_per_pt: v.span() / plot.width() as f64, x0: plot.left(), x1: plot.right() };

    // --- Input
    let resp = ui.interact(plot, ui.scope_id().with("plot"), Sense::click_and_drag());
    let head = ui.interact(
        Rect::from_min_max(pos2(full.left(), plot.top()), pos2(plot.left(), full.bottom())),
        ui.scope_id().with("head"),
        Sense::hover(),
    );
    let (scroll, pinch, shift) = ui.input(|i| (i.smooth_scroll_delta(), i.zoom_delta() as f64, i.modifiers.shift));
    let mut snapped = None;
    let mut tip = None;
    let mut can_tip = None;
    if resp.contains_pointer() {
        let at = resp.hover_pos().unwrap_or(plot.center());
        let t = scale(view).t(at.x) as f64;
        if pinch != 1.0 {
            view.zoom(pinch, t);
        } else if scroll.y != 0.0 && !shift && scroll.y.abs() > scroll.x.abs() {
            view.zoom((scroll.y as f64 * 0.005).exp(), t);
        }
        let dx = if shift && scroll.x == 0.0 {
            scroll.y
        } else if scroll.x.abs() > scroll.y.abs() {
            scroll.x
        } else {
            0.0
        };
        if dx != 0.0 && pinch == 1.0 {
            view.pan(-dx as f64 * scale(view).ns_per_pt);
        }
    }
    if resp.dragged() {
        view.pan(-resp.drag_delta().x as f64 * scale(view).ns_per_pt);
    }
    if head.contains_pointer() {
        view.lane_scroll -= scroll.y;
    }
    let sc = scale(view);
    if let Some(at) = resp.hover_pos().filter(|_| resp.contains_pointer()) {
        let mut t = sc.t(at.x);
        if let Some(at_lane) = rects.iter().rposition(|r| r.y_range().contains(at.y)) {
            let l = &lanes[at_lane];
            if let Some((b, row)) = l.bus {
                let clock = &s.sources[l.place.source].clock;
                if let Some((packet, mark)) = d.buses[b].at(row, clock.to_device(t)) {
                    // One value when it can be made out, otherwise the whole transfer.
                    let wide = |m: &&Mark| (m.t1 - m.t0) as f64 / sc.ns_per_pt > 9.0;
                    let ends = mark.filter(wide).map_or((packet.t0, packet.t1), |m| (m.t0, m.t1));
                    let ends = [clock.to_session(ends.0), clock.to_session(ends.1)];
                    tip = Some((b, packet, mark.filter(wide)));
                    if resp.double_clicked() {
                        view.cursors = ends.map(Some);
                    }
                    if let Some(e) = ends.into_iter().find(|e| (sc.x(*e) - at.x).abs() < 7.0) {
                        t = e;
                        snapped = Some(pos2(sc.x(e), rects[at_lane].center().y));
                    }
                }
            } else if let StreamData::Can(c) = &s.stream(l.place).data {
                let clock = &s.sources[l.place.source].clock;
                // A message can be narrower than the pointer is precise.
                let reach = (3.0 * sc.ns_per_pt) as Ns;
                let d = clock.to_device(t);
                let near = c.first_after(d - reach);
                let hit = c.at(d).or_else(|| c.messages.get(near).filter(|m| m.t0 <= d + reach).map(|_| near));
                if let Some(i) = hit {
                    let m = &c.messages[i];
                    let ends = [clock.to_session(m.t0), clock.to_session(m.t1)];
                    can_tip = Some((l.place, i));
                    if resp.double_clicked() {
                        view.cursors = ends.map(Some);
                    }
                    if let Some(e) = ends.into_iter().find(|e| (sc.x(*e) - at.x).abs() < 7.0) {
                        t = e;
                        snapped = Some(pos2(sc.x(e), rects[at_lane].center().y));
                    }
                }
            } else if let StreamData::Gpio(g) = &s.stream(l.place).data {
                let clock = &s.sources[l.place.source].clock;
                let d = clock.to_device(t);
                let reach = |f| g.seek_edge(l.place.line, d + if f { -1 } else { 1 }, f).map(|e| clock.to_session(e));
                let (before, after) = (reach(false), reach(true));
                // The pointer catches edges within 7 points.
                let near = [before, after].into_iter().flatten().min_by_key(|e| (e - t).abs());
                if let Some(e) = near.filter(|e| (sc.x(*e) - at.x).abs() < 7.0) {
                    t = e;
                    snapped = Some(pos2(sc.x(e), rects[at_lane].center().y));
                }
                if let (true, Some(a), Some(b)) = (resp.double_clicked(), before, after) {
                    view.cursors = [Some(a.min(b)), Some(a.max(b))];
                }
            }
        }
        view.hover = Some(t);
        if resp.clicked() && !resp.double_clicked() {
            view.cursors[shift as usize] = Some(t);
            (view.reveal, view.reveal_can) = (Some(t), Some(t));
        }
        ui.set_cursor_icon(if resp.dragged() { CursorIcon::Grabbing } else { CursorIcon::Crosshair });
    }

    // --- Ground: grid and lane separators
    let pp = ui.painter_at(plot);
    let step = nice_step(110.0 * sc.ns_per_pt);
    let ticks: Vec<f64> = {
        let first = (view.t0 / step).ceil() as i64;
        (first..).map(|i| i as f64 * step).take_while(|t| *t <= view.t1).collect()
    };
    for t in &ticks {
        pp.vline(pp.round_to_pixel_center(sc.x(*t as Ns)), plot.y_range(), Stroke::new(1.0, theme.grid));
    }
    for (w, r) in lanes.windows(2).zip(&rects) {
        let strong = w[0].section != w[1].section;
        let y = if w[1].section == 2 && strong { pinned - 1.0 } else { r.bottom() + if strong { 4.5 } else { 0.0 } };
        if y > pinned && w[0].section != 2 {
            continue;
        }
        p.hline(full.left()..=full.right(), p.round_to_pixel_center(y), Stroke::new(1.0, if strong { theme.line } else { theme.grid }));
    }

    // --- Traces
    let mut tr = Traces::new(plot.min);
    let mut overlay = vec![];
    let mut ranges = vec![(0.0, 0.0); lanes.len()];
    for ((l, r), y_range) in lanes.iter().zip(&rects).zip(&mut ranges) {
        let area = if l.section == 2 { plot } else { upper };
        if !r.intersects(area) {
            continue;
        }
        let pp = pp.with_clip_rect(area);
        let st = s.stream(l.place);
        let clock = &s.sources[l.place.source].clock;
        for g in &st.gaps {
            let (a, b) = (sc.x(clock.to_session(g.t0)), sc.x(clock.to_session(g.t1)));
            if b >= plot.left() && a <= plot.right() {
                hatch(&pp, Rect::from_x_y_ranges(a.max(plot.left())..=b.min(plot.right()).max(a + 2.0), r.y_range()), theme);
                if b - a > 130.0 && l.place.line == 0 {
                    let mid = pos2((a.max(plot.left()) + b.min(plot.right())) / 2.0, r.center().y);
                    overlay.push((mid, format!("{}, {}", g.reason_text(), fmt_ns(g.t1 - g.t0))));
                }
            }
        }
        if let Some((b, row)) = l.bus {
            bus(&pp, &d.buses[b], row, clock, sc, *r, l.color, theme);
            continue;
        }
        match &st.data {
            StreamData::Adc(a) => *y_range = analog(&mut tr, a, clock, sc, *r, l.color, view.rails, theme, ui, l.place),
            StreamData::Gpio(g) => digital(&mut tr, &pp, g, l.place.line, clock, sc, *r, l.color, theme),
            StreamData::Can(c) => {
                let (x, t) = (|t| sc.x(clock.to_session(t)), |x| clock.to_device(sc.t(x)));
                can::lane(&pp, c, x, t, *r, &view.can, l.color, theme);
            }
            StreamData::Uart(u) => console(&pp, u, clock, sc, *r, view.serial, theme),
        }
    }
    tr.paint(&pp.with_clip_rect(upper), plot, gpu);
    for (at, text) in overlay {
        let g = pp.layout_no_wrap(text, sans(11.5), theme.error);
        let r = Rect::from_center_size(at, g.size() + vec2(12.0, 4.0));
        pp.rect_filled(r, 4.0, theme.mask);
        pp.galley(r.min + vec2(6.0, 2.0), g, theme.error);
    }

    incident_layer(&pp, s, incidents, view, theme, sc, &lanes, &rects, &ranges, pinned);
    marker_layer(&pp, s, theme, sc, plot);

    // --- Cursors
    let names = ["A", "B"];
    let colors = [theme.gold, theme.tin];
    let ruler = Rect::from_min_max(pos2(plot.left(), full.top() + OVERVIEW), pos2(plot.right(), plot.top()));
    if let [Some(a), Some(b)] = view.cursors {
        pp.rect_filled(Rect::from_x_y_ranges(sc.x(a.min(b))..=sc.x(a.max(b)), plot.y_range()), 0.0, theme.gold.gamma_multiply(0.06));
    }
    for (c, color) in view.cursors.iter().zip(colors) {
        if let Some(t) = c {
            pp.vline(pp.round_to_pixel_center(sc.x(*t)), plot.y_range(), Stroke::new(1.0, color));
        }
    }
    if let Some(t) = view.hover {
        let x = pp.round_to_pixel_center(sc.x(t));
        pp.add(Shape::dashed_line(&[pos2(x, plot.top()), pos2(x, plot.bottom())], Stroke::new(1.0, theme.muted), 3.0, 3.0));
        if let Some(at) = snapped {
            pp.circle_stroke(at, 4.5, Stroke::new(1.5, theme.text));
        }
    }

    if let (Some((b, packet, mark)), Some(at)) = (tip, resp.hover_pos().filter(|_| !resp.dragged())) {
        let b = &d.buses[b];
        let mut job = egui::text::LayoutJob::default();
        let mut line = |text: String, font, color| job.append(&text, 0.0, egui::TextFormat::simple(font, color));
        if let Some(m) = mark {
            line(b.explain(m) + "\n", mono_medium(12.5), theme.text);
        }
        line(b.describe(packet, b.format), mono(12.0), if mark.is_some() { theme.muted } else { theme.text });
        line(format!("\n{}", fmt_ns(packet.t1 - packet.t0)), mono(11.5), theme.faint);
        tooltip(&pp, job, at, plot, theme);
    }

    if let (Some((place, i)), Some(at)) = (can_tip, resp.hover_pos().filter(|_| !resp.dragged()))
        && let StreamData::Can(c) = &s.stream(place).data
    {
        let m = &c.messages[i];
        let mut job = egui::text::LayoutJob::default();
        let mut line = |text: String, font, color| job.append(&text, 0.0, egui::TextFormat::simple(font, color));
        line(c.describe(i), mono_medium(12.5), if m.key().is_some() { theme.text } else { theme.error });
        let mut notes = vec![m.kind().to_owned(), fmt_ns(m.t1 - m.t0)];
        notes.extend(c.previous(i).map(|b| format!("{} after the one before", fmt_ns(m.t0 - c.messages[b].t0))));
        line(format!("\n{}", notes.join(", ")), mono(11.5), theme.faint);
        tooltip(&pp, job, at, plot, theme);
    }

    // --- Lane headers, over the traces
    let hp = ui.painter_at(Rect::from_min_max(pos2(full.left(), plot.top()), pos2(plot.left(), full.bottom())));
    hp.rect_filled(hp.clip_rect(), 0.0, theme.panel);
    let several = s.order.len() > 1;
    let probe_time = view.hover.or(view.cursors[0]).unwrap_or((view.t1 as Ns).min(s.end - 60_000_000));
    for (i, ((l, r), range)) in lanes.iter().zip(&rects).zip(&ranges).enumerate() {
        let hp = hp.with_clip_rect(if l.section == 2 { hp.clip_rect() } else { hp.clip_rect().with_max_y(pinned - 1.0) });
        if i > 0 {
            let strong = lanes[i - 1].section != l.section;
            hp.hline(
                hp.clip_rect().x_range(),
                hp.round_to_pixel_center(if strong && l.section == 2 { pinned - 1.0 } else { r.top() - if strong { 4.5 } else { 0.0 } }),
                Stroke::new(1.0, if strong { theme.line } else { theme.raised }),
            );
        }
        let left = full.left() + 12.0;
        let top = l.section == 0;
        let y = if top { r.top() + 14.0 } else { r.center().y };
        let mut x = left;
        if several {
            // Which probe this lane comes from.
            hp.circle_filled(pos2(x + 3.0, y), 3.0, theme.probe(l.place.source));
            x += 12.0;
        }
        hp.text(pos2(x, y), Align2::LEFT_CENTER, &l.name, sans(13.0), l.color);
        let clock = &s.sources[l.place.source].clock;
        let d_time = clock.to_device(probe_time);
        let right = plot.left() - 10.0;
        if let Some((b, row)) = l.bus {
            let b = &d.buses[b];
            let now = b
                .at(row, d_time)
                .and_then(|x| x.1)
                .filter(|m| m.t1 > m.t0)
                .and_then(|m| b.labels(m, b.format).into_iter().find(|t| t.len() < 9));
            let (text, color) = now.map_or((b.format.name().to_owned(), theme.faint), |t| (t, theme.text));
            hp.text(pos2(right, y), Align2::RIGHT_CENTER, text, mono(11.5), color);
            continue;
        }
        match &s.stream(l.place).data {
            StreamData::Adc(a) => {
                let v = a.value_at(d_time).map_or("–".into(), |v| format!("{v:.3} {}", a.symbol));
                hp.text(pos2(x, y + 19.0), Align2::LEFT_CENTER, v, mono_medium(14.0), theme.text);
                if r.height() > 50.0 {
                    hp.text(pos2(right, r.top() + 9.0), Align2::RIGHT_CENTER, format!("{:.2}", range.1), mono(10.5), theme.faint);
                    hp.text(pos2(right, r.bottom() - 9.0), Align2::RIGHT_CENTER, format!("{:.2}", range.0), mono(10.5), theme.faint);
                }
            }
            StreamData::Gpio(g) => {
                let v = g.state_at(d_time).map_or("–", |s| if s >> l.place.line & 1 == 1 { "1" } else { "0" });
                hp.text(pos2(right, y), Align2::RIGHT_CENTER, v, mono_medium(13.0), theme.text);
            }
            StreamData::Can(c) => {
                // How busy the bus is on average, over what is on screen.
                let (a, b) = (clock.to_device(view.t0.max(0.0) as Ns), clock.to_device((view.t1 as Ns).min(s.end)));
                let load = if b > a { format!("{:.0} %", c.load(a, b) * 100.0) } else { "–".into() };
                hp.text(pos2(right, y), Align2::RIGHT_CENTER, load, mono_medium(12.0), theme.text);
            }
            StreamData::Uart(u) => {
                hp.text(pos2(right, y), Align2::RIGHT_CENTER, format!("{}", u.baud), mono(11.0), theme.faint);
            }
        }
    }
    if overflow > 0.0 {
        // More lanes than fit: scroll over the names to reach them.
        let h = upper.height();
        let bar = Rect::from_min_size(pos2(plot.left() - 4.0, upper.top() + h * view.lane_scroll / total), vec2(3.0, h * room / total));
        p.rect_filled(bar, 1.5, theme.faint);
    }
    p.vline(p.round_to_pixel_center(plot.left()), full.top() + OVERVIEW..=full.bottom(), Stroke::new(1.0, theme.line));

    // --- Ruler
    p.rect_filled(Rect::from_min_max(pos2(full.left(), ruler.top()), ruler.max), 0.0, theme.panel);
    p.hline(full.x_range(), p.round_to_pixel_center(ruler.bottom()), Stroke::new(1.0, theme.line));
    let rp = ui.painter_at(ruler);
    // Fine steps are labelled relative to a round base time shown on the left.
    let unit = if step >= 1e6 {
        0.0
    } else if step >= 1e3 {
        1e6
    } else {
        1e3
    };
    let base = if unit > 0.0 { (view.t0 / unit).floor() * unit } else { 0.0 };
    let corner = if unit > 0.0 { format!("{} s +", clock_text(base as Ns, unit)) } else { "Session time".into() };
    p.text(pos2(plot.left() - 10.0, ruler.center().y), Align2::RIGHT_CENTER, corner, mono(11.5), theme.muted);
    for t in &ticks {
        let x = rp.round_to_pixel_center(sc.x(*t as Ns));
        let label = if unit > 0.0 {
            let (d, u) = if unit == 1e6 { ((t - base) / 1e3, "µs") } else { (t - base, "ns") };
            format!("{d:.0} {u}")
        } else {
            let decimals = (9.0 - step.log10().floor()).clamp(0.0, 3.0) as usize;
            format!("{:.decimals$} s", t / 1e9)
        };
        rp.vline(x, ruler.bottom() - 6.0..=ruler.bottom(), Stroke::new(1.0, theme.faint));
        let g = rp.layout_no_wrap(label, mono(11.0), theme.muted);
        let half = g.size().x / 2.0;
        // A label that would be cut in half says less than none.
        if x - half >= ruler.left() && x + half <= ruler.right() {
            rp.galley(pos2(x - half, ruler.top() + 12.0 - g.size().y / 2.0), g, theme.muted);
        }
    }
    if let [Some(a), Some(b)] = view.cursors {
        let (xa, xb) = (sc.x(a.min(b)).max(ruler.left()), sc.x(a.max(b)).min(ruler.right()));
        if xb > xa {
            rp.rect_filled(Rect::from_x_y_ranges(xa..=xb, ruler.bottom() - 3.0..=ruler.bottom()), 0.0, theme.gold);
        }
    }
    for (i, (c, color)) in view.cursors.iter().zip(colors).enumerate() {
        if let Some(t) = c {
            flag(&rp, sc.x(*t), ruler, names[i], color, theme);
        }
    }
    if let Some(t) = view.hover {
        let g = rp.layout_no_wrap(clock_text(t, sc.ns_per_pt), mono_medium(11.5), theme.text);
        let w = g.size().x + 12.0;
        let x = sc.x(t).clamp(ruler.left() + w / 2.0, (ruler.right() - w / 2.0).max(ruler.left() + w / 2.0));
        let r = Rect::from_center_size(pos2(x, ruler.top() + 12.0), vec2(w, 18.0));
        rp.rect_filled(r, 4.0, theme.raised);
        rp.galley(r.min + vec2(6.0, 2.0), g, theme.text);
    }

    overview(ui, s, incidents, view, theme, Rect::from_min_max(full.min, pos2(full.right(), ruler.top())));
}

fn flag(p: &egui::Painter, x: f32, ruler: Rect, name: &str, color: Color32, theme: &Theme) {
    let r = Rect::from_center_size(pos2(x, ruler.bottom() - 8.0), vec2(16.0, 15.0));
    p.rect_filled(r, 3.0, color);
    p.text(r.center(), Align2::CENTER_CENTER, name, bold(11.0), theme.mask);
}

fn hatch(p: &egui::Painter, r: Rect, theme: &Theme) {
    p.rect_filled(r, 0.0, theme.error.gamma_multiply(0.10));
    let p = p.with_clip_rect(r.intersect(p.clip_rect()));
    let mut x = (r.left() / 8.0).floor() * 8.0 - r.height();
    while x < r.right() {
        p.line_segment([pos2(x, r.bottom()), pos2(x + r.height(), r.top())], Stroke::new(1.0, theme.error.gamma_multiply(0.35)));
        x += 8.0;
    }
}

type Clock = bbench_ingest::clock::ProbeClock;

#[allow(clippy::too_many_arguments)]
fn analog(
    tr: &mut Traces,
    a: &AnalogStore,
    clock: &Clock,
    sc: Scale,
    r: Rect,
    color: Color32,
    mode: RailScale,
    theme: &Theme,
    ui: &Ui,
    place: Place,
) -> (f64, f64) {
    let window = clock.to_device(sc.t(sc.x0))..clock.to_device(sc.t(sc.x1)) + 1;
    let all = a.min_max(Ns::MIN / 4..Ns::MAX / 4).unwrap_or((0.0, 1.0));
    let (lo, hi) = match mode {
        RailScale::Absolute => (all.0.min(0.0), all.1.max(0.1) * 1.08),
        RailScale::Fit => {
            let (l, h) = a.min_max(window.clone()).unwrap_or(all);
            let pad = ((h - l) * 0.12).max(all.1.abs() * 0.01);
            (l - pad, h + pad)
        }
    };
    let ease = |n: &str, v: f64| ui.ctx().animate_value_with_time(ui.scope_id().with((n, place)), v as f32, 0.12) as f64;
    let (lo, hi) = (ease("lo", lo), ease("hi", hi).max(ease("lo", lo) + 1e-6));
    let inner = r.shrink2(vec2(0.0, 6.0));
    let y = |v: f64| inner.bottom() - ((v - lo) / (hi - lo)) as f32 * inner.height();
    let glow = if theme.dark { 0.16 } else { 0.0 };
    let mut before: Option<&Segment> = None;
    for seg in a.segments_in(window.clone()) {
        let level = |k: usize| y(a.volts(a.raw()[k]));
        // Readings that come one at a time are a segment each. They hold until the next.
        if let Some(b) = before.filter(|b| b.meets(seg)) {
            let x = sc.x(clock.to_session(seg.t0));
            tr.line(pos2(x, level(b.first + b.len - 1)), pos2(x, level(seg.first)), 1.6, color, glow);
        }
        before = Some(seg);
        if seg.dt / sc.ns_per_pt >= 1.0 {
            let mut i = AnalogStore::indices(seg, &window);
            i = i.start.saturating_sub(1).max(seg.first)..(i.end + 1).min(seg.first + seg.len);
            let pts: Vec<Pos2> = i.map(|k| pos2(sc.x(clock.to_session(seg.time_of(k))), y(a.volts(a.raw()[k])))).collect();
            pts.windows(2).for_each(|w| tr.line(w[0], w[1], 1.6, color, glow));
            let last = seg.first + seg.len - 1;
            let from = pos2(sc.x(clock.to_session(seg.time_of(last))), level(last));
            tr.line(from, pos2(sc.x(clock.to_session(seg.end())), from.y), 1.6, color, glow);
            if seg.dt / sc.ns_per_pt > 9.0 {
                pts.iter().for_each(|&q| tr.line(q, q, 4.5, color, 0.0));
            }
            continue;
        }
        // One min-max bar per point of width, from the pyramid.
        let from = sc.x(clock.to_session(seg.t0)).max(sc.x0).floor();
        let to = sc.x(clock.to_session(seg.end())).min(sc.x1).ceil();
        let mut prev: Option<(f32, f32)> = None;
        let mut left = clock.to_device(sc.t(from));
        for c in 0..(to - from).max(0.0) as usize {
            let x = from + c as f32;
            let right = clock.to_device(sc.t(x + 1.0));
            if let Some((mn, mx)) = a.min_max_idx(AnalogStore::indices(seg, &(left..right))) {
                let (mut top, mut bot) = (y(mx), y(mn));
                let raw = (top, bot);
                // Touch the neighbouring column so steep edges have no holes.
                if let Some((t, b)) = prev {
                    (top, bot) = (top.min(b), bot.max(t));
                }
                tr.line(pos2(x + 0.5, top), pos2(x + 0.5, bot), 1.4, color, glow * 0.5);
                prev = Some(raw);
            }
            left = right;
        }
    }
    (lo, hi)
}

#[allow(clippy::too_many_arguments)]
fn digital(
    tr: &mut Traces,
    p: &egui::Painter,
    g: &EdgeStore,
    bit: usize,
    clock: &Clock,
    sc: Scale,
    r: Rect,
    color: Color32,
    theme: &Theme,
) {
    let (hi, lo) = (r.top() + 6.0, r.bottom() - 6.0);
    let y = |level: bool| if level { hi } else { lo };
    let window = clock.to_device(sc.t(sc.x0))..clock.to_device(sc.t(sc.x1)) + 1;
    let first = g.known.partition_point(|k| k.end < window.start);
    for k in g.known[first..].iter().take_while(|k| k.start < window.end) {
        let (a, b) = (k.start.max(window.start), k.end.min(window.end));
        let Some(mut level) = g.state_at(a).map(|s| s >> bit & 1 == 1) else { continue };
        let mut x = sc.x(clock.to_session(a));
        let end = sc.x(clock.to_session(b));
        let mut hold = |from: f32, to: f32, level: bool| {
            if to > from {
                tr.line(pos2(from, y(level)), pos2(to, y(level)), 1.4, if level { color } else { color.gamma_multiply(0.62) }, 0.0);
                if level && to - from > 2.0 {
                    p.rect_filled(
                        Rect::from_x_y_ranges(from..=to, hi..=lo),
                        0.0,
                        color.gamma_multiply(if theme.dark { 0.10 } else { 0.13 }),
                    );
                }
            }
        };
        let changes = g.range(a + 1..b + 1);
        let mut verticals: Vec<f32> = vec![];
        if changes.len() < 30_000 {
            for (t, new) in g.transitions(bit, a + 1..b + 1) {
                let xt = sc.x(clock.to_session(t));
                hold(x, xt, level);
                if verticals.last().is_none_or(|v| xt - v >= 0.75) {
                    verticals.push(xt);
                }
                (x, level) = (xt, new);
            }
        } else {
            // Too many to walk: ask the pyramid whether each column toggled.
            let mut left = a;
            for c in 0..(end - x).max(0.0) as usize {
                let cx = x + c as f32;
                let right = clock.to_device(sc.t(cx + 1.0));
                if g.toggled(g.range(left..right)) >> bit & 1 == 1 {
                    verticals.push(cx);
                } else if let Some(s) = g.state_at(left) {
                    hold(cx, cx + 1.0, s >> bit & 1 == 1);
                }
                left = right;
            }
            x = end;
        }
        hold(x, end, level);
        for (i, &v) in verticals.iter().enumerate() {
            // Packed edges merge into a calm block instead of a moiré pattern.
            let packed = i > 0 && v - verticals[i - 1] < 2.0;
            tr.line(pos2(v, hi), pos2(v, lo), if packed { 1.0 } else { 1.4 }, if packed { color.gamma_multiply(0.55) } else { color }, 0.0);
        }
    }
}

/// A box next to the pointer, moved to stay inside the plot.
fn tooltip(p: &egui::Painter, mut job: egui::text::LayoutJob, at: Pos2, plot: Rect, theme: &Theme) {
    job.wrap.max_width = 420.0;
    let g = p.layout_job(job);
    let size = g.size() + vec2(18.0, 12.0);
    let below = at.y + 20.0 + size.y < plot.bottom();
    let y = if below { at.y + 20.0 } else { at.y - 14.0 - size.y };
    let r = Rect::from_min_size(pos2((at.x + 12.0).min(plot.right() - size.x - 6.0).max(plot.left() + 4.0), y), size);
    p.rect(r, 6.0, theme.panel, Stroke::new(1.0, theme.line), egui::StrokeKind::Inside);
    p.galley(r.min + vec2(9.0, 6.0), g, theme.text);
}

/// Boxes with the value of every byte, or one bar per transfer when they get too small.
#[allow(clippy::too_many_arguments)]
fn bus(p: &egui::Painter, d: &Decoder, row: usize, clock: &Clock, sc: Scale, r: Rect, color: Color32, theme: &Theme) {
    let window = clock.to_device(sc.t(sc.x0))..clock.to_device(sc.t(sc.x1)) + 1;
    let x = |t: Ns| sc.x(clock.to_session(t));
    let band = r.y_range().shrink(3.0);
    let mut i = d.first_after(window.start);
    while let Some(k) = d.packet(i).filter(|k| k.t0 < window.end) {
        let (x0, x1) = (x(k.t0), x(k.t1).max(x(k.t0) + 2.0));
        let severity = d.severity(k);
        let marks = d.marks(k, row);
        // Boxes are worth drawing once a typical value can be read in them.
        let readable = marks.iter().take(4).max_by_key(|m| m.t1 - m.t0).is_some_and(|m| {
            let shortest = d.labels(m, d.format).iter().map(|t| t.chars().count()).min().unwrap_or(1);
            x(m.t1) - x(m.t0) > shortest as f32 * 7.2 + 1.5
        });
        if severity == Severity::Error && i == d.len() {
            // Hung: keep pointing at it for as long as it lasts.
            let to = x(d.known_until()).min(sc.x1);
            let from = x1.max(sc.x0);
            p.hline(from..=to, r.center().y, Stroke::new(1.5, theme.error.gamma_multiply(0.6)));
            let g = p.layout_no_wrap(format!("no stop for {}", fmt_ns(d.stalled().unwrap_or(0))), mono(11.5), theme.error);
            let at = Rect::from_min_size(pos2(from + 14.0, r.center().y - g.size().y / 2.0), g.size());
            if at.right() + 14.0 < to {
                p.rect_filled(at.expand2(vec2(5.0, 1.0)), 3.0, theme.mask);
                p.galley(at.min, g, theme.error);
            }
        }
        if readable {
            let from = marks.partition_point(|m| m.t1 < window.start);
            for m in marks[from..].iter().take_while(|m| m.t0 < window.end) {
                let (a, b) = (x(m.t0), x(m.t1));
                let mid = r.center().y;
                match m.kind {
                    Kind::Start => {
                        p.vline(a, band, Stroke::new(1.5, theme.ok));
                        p.circle_filled(pos2(a, mid), 3.0, theme.ok);
                        continue;
                    }
                    Kind::Stop => {
                        p.vline(a, band, Stroke::new(1.5, theme.muted));
                        p.rect_filled(Rect::from_center_size(pos2(a, mid), vec2(6.0, 6.0)), 1.0, theme.muted);
                        continue;
                    }
                    _ => {}
                }
                let tone = match m.kind {
                    Kind::Bad | Kind::Nack | Kind::Partial => theme.error,
                    Kind::Break => theme.warning,
                    Kind::Ack | Kind::Check => theme.faint,
                    Kind::Address | Kind::Phy | Kind::Reg | Kind::Type => theme.gold,
                    Kind::Read | Kind::Write => theme.ok,
                    _ => color,
                };
                let cell = Rect::from_x_y_ranges(a + 0.75..=(b - 0.75).max(a + 1.5), band);
                p.rect(cell, 4.0, tone.gamma_multiply(0.16), Stroke::new(1.0, tone.gamma_multiply(0.75)), egui::StrokeKind::Inside);
                let shown = cell.intersect(p.clip_rect());
                let fits = |t: &String| t.chars().count() as f32 * 7.2 + 1.5 <= shown.width();
                if let Some(t) = d.labels(m, d.format).into_iter().find(fits) {
                    let ink = if matches!(m.kind, Kind::Data) { theme.text } else { tone };
                    p.text(shown.center(), Align2::CENTER_CENTER, t, mono(12.0), ink);
                }
            }
            i += 1;
            continue;
        }
        let next = d.packet(i + 1).map_or(f32::MAX, |n| x(n.t0));
        let tone = if severity == Severity::Info { color } else { theme.severity(severity) };
        let bar = Rect::from_x_y_ranges(x0..=x1, band);
        p.rect_filled(bar, 2.0, tone.gamma_multiply(if severity == Severity::Info { 0.32 } else { 0.6 }));
        let start = x0.max(sc.x0);
        let room = next.min(sc.x1) - start - 10.0;
        if room > 56.0 && !(severity == Severity::Error && i == d.len()) {
            let text = if d.rows() == 2 { d.values(k, row, d.format) } else { d.describe(k, d.format) };
            let clip = Rect::from_x_y_ranges(start..=start + room + 5.0, band).intersect(p.clip_rect());
            let ink = if severity == Severity::Info { theme.text } else { tone };
            p.with_clip_rect(clip).text(pos2(start + 5.0, r.center().y), Align2::LEFT_CENTER, text, mono(11.5), ink);
        }
        // Transfers that would land on the same two points are skipped.
        i = if next - x0 < 2.0 { d.first_after(clock.to_device(sc.t(x0 + 2.0))).max(i + 1) } else { i + 1 };
    }
}

fn console(p: &egui::Painter, u: &UartStore, clock: &Clock, sc: Scale, r: Rect, format: Format, theme: &Theme) {
    let window = clock.to_device(sc.t(sc.x0))..clock.to_device(sc.t(sc.x1)) + 1;
    let bar = Rect::from_x_y_ranges(r.x_range(), r.center().y - 10.0..=r.center().y + 10.0);
    let char_ns = 10e9 / u.baud.max(1) as f64;
    // Numbers need more room than letters.
    let room = [15.0, 22.0, 60.0, 8.5][format as usize];
    if char_ns / sc.ns_per_pt > room {
        // Close enough to place every character at the time it was on the wire.
        let first = u.chunks.partition_point(|c| c.t1 < window.start);
        for c in u.chunks[first..].iter().take_while(|c| c.t0 < window.end) {
            let step = (c.t1 - c.t0) as f64 / c.len as f64;
            for (i, &b) in u.data[c.offset..c.offset + c.len].iter().enumerate() {
                let x0 = sc.x(clock.to_session(c.t0 + (i as f64 * step) as Ns));
                let x1 = sc.x(clock.to_session(c.t0 + ((i + 1) as f64 * step) as Ns));
                if x1 < sc.x0 || x0 > sc.x1 {
                    continue;
                }
                let printable = format != Format::Ascii || (0x20..0x7F).contains(&b);
                let cell = Rect::from_x_y_ranges(x0 + 0.5..=x1 - 0.5, bar.y_range());
                p.rect_filled(cell, 2.0, if printable { theme.raised } else { theme.grid });
                let text = if format != Format::Ascii {
                    format.value(b as u32, 8)
                } else if printable {
                    (b as char).to_string()
                } else if x1 - x0 > 17.0 {
                    format!("{b:02X}")
                } else {
                    "·".into()
                };
                p.text(
                    cell.center(),
                    Align2::CENTER_CENTER,
                    text,
                    mono(if format != Format::Ascii {
                        11.5
                    } else if printable {
                        13.0
                    } else {
                        10.0
                    }),
                    if printable { theme.text } else { theme.faint },
                );
            }
        }
        return;
    }
    let mut i = u.lines.partition_point(|l| l.t1 < window.start);
    while let Some(l) = u.lines.get(i).filter(|l| l.t0 < window.end) {
        let x0 = sc.x(clock.to_session(l.t0));
        let x1 = sc.x(clock.to_session(l.t1)).max(x0 + 2.0);
        let next = u.lines.get(i + 1).map_or(f32::MAX, |n| sc.x(clock.to_session(n.t0)));
        let color = if l.severity == Severity::Info { theme.muted } else { theme.severity(l.severity) };
        p.rect_filled(
            Rect::from_x_y_ranges(x0..=x1, bar.y_range()),
            2.0,
            color.gamma_multiply(if l.severity == Severity::Info { 0.30 } else { 0.55 }),
        );
        let start = x0.max(sc.x0);
        let room = next.min(sc.x1) - start - 10.0;
        if room > 56.0 {
            let clip = Rect::from_x_y_ranges(start..=start + room + 5.0, bar.y_range()).intersect(p.clip_rect());
            p.with_clip_rect(clip).text(
                pos2(start + 5.0, bar.center().y),
                Align2::LEFT_CENTER,
                &l.text,
                mono(11.5),
                if l.severity == Severity::Info { theme.text } else { color },
            );
        }
        // Skip lines that would land on the same two points.
        i = if next - x0 < 2.0 { u.lines.partition_point(|n| n.t0 < clock.to_device(sc.t(x0 + 2.0))).max(i + 1) } else { i + 1 };
    }
    if let Some(l) = u.open_line().filter(|l| l.t1 > window.start && l.t0 < window.end) {
        let (x0, x1) = (sc.x(clock.to_session(l.t0)), sc.x(clock.to_session(l.t1)));
        p.rect_stroke(
            Rect::from_x_y_ranges(x0..=x1.max(x0 + 2.0), bar.y_range()),
            2.0,
            Stroke::new(1.0, theme.faint),
            egui::StrokeKind::Inside,
        );
    }
}

/// Markers on the lanes involved, joined by a thread that runs from cause to symptom.
#[allow(clippy::too_many_arguments)]
fn incident_layer(
    p: &egui::Painter,
    s: &Session,
    incidents: &[Incident],
    view: &View,
    theme: &Theme,
    sc: Scale,
    lanes: &[Lane],
    rects: &[Rect],
    ranges: &[(f64, f64)],
    pinned: f32,
) {
    for inc in incidents {
        let picked = view.selected == inc.members.first().copied();
        let mut pts: Vec<(Pos2, Color32, Ns)> = vec![];
        for &m in &inc.members {
            let f = &s.analyzer.findings[m];
            if f.kind == bbench_ingest::analyze::Kind::Pattern {
                continue;
            }
            let Some(i) = lanes.iter().position(|l| l.place == f.place) else { continue };
            let t = s.finding_span(f).0;
            let r = rects[i];
            if lanes[i].section != 2 && r.center().y > pinned {
                continue; // scrolled out of sight
            }
            let y = match &s.stream(f.place).data {
                StreamData::Adc(a) => {
                    let v = a.value_at(f.t0).unwrap_or(0.0);
                    let (lo, hi) = ranges[i];
                    r.bottom() - 6.0 - ((v - lo) / (hi - lo).max(1e-9)) as f32 * (r.height() - 12.0)
                }
                _ => r.center().y,
            };
            // Second sighting of the same net: one point on the thread is enough.
            if pts.last().is_some_and(|q: &(Pos2, Color32, Ns)| (q.0.x - sc.x(t)).abs() < 1.5 && lanes[i].section == 1) && picked {
                continue;
            }
            pts.push((pos2(sc.x(t), y.clamp(r.top() + 4.0, r.bottom() - 4.0)), theme.severity(f.severity), t));
        }
        if pts.iter().all(|q| q.0.x < sc.x0 - 40.0) || pts.iter().all(|q| q.0.x > sc.x1 + 40.0) {
            continue;
        }
        let wide = pts.iter().map(|q| q.0.x).fold(f32::MIN, f32::max) - pts.iter().map(|q| q.0.x).fold(f32::MAX, f32::min) > 14.0;
        if picked && wide {
            for w in pts.windows(2) {
                let (a, b) = (w[0].0, w[1].0);
                let bend = vec2(0.0, ((b.y - a.y) * 0.5).max(12.0));
                let curve = |color, width| {
                    egui::epaint::CubicBezierShape::from_points_stroke(
                        [a, a + bend, b - bend, b],
                        false,
                        Color32::TRANSPARENT,
                        Stroke::new(width, color),
                    )
                };
                p.add(curve(theme.mask.gamma_multiply(0.85), 5.0));
                p.add(curve(theme.gold, 1.8));
                if b.x - a.x > 6.0 || b.y - a.y > 30.0 {
                    let g = p.layout_no_wrap(format!("+{}", fmt_ns(w[1].2 - w[0].2)), mono_medium(12.0), theme.gold);
                    let mid = a + (b - a) * 0.5 + vec2(g.size().x / 2.0 + 14.0, 0.0);
                    let r = Rect::from_center_size(mid, g.size() + vec2(12.0, 6.0));
                    p.rect(r, 5.0, theme.mask, Stroke::new(1.0, theme.gold.gamma_multiply(0.5)), egui::StrokeKind::Inside);
                    p.galley(r.min + vec2(6.0, 3.0), g, theme.gold);
                }
            }
        }
        for (at, color, _) in pts {
            let k = if picked { 5.5 } else { 4.0 };
            let diamond = [vec2(0.0, -k), vec2(k, 0.0), vec2(0.0, k), vec2(-k, 0.0)].map(|d: Vec2| at + d).to_vec();
            p.add(Shape::convex_polygon(diamond, color, Stroke::new(1.5, theme.mask)));
        }
    }
}

fn marker_layer(p: &egui::Painter, s: &Session, theme: &Theme, sc: Scale, plot: Rect) {
    for m in &s.markers {
        let x = sc.x(m.t);
        if x >= plot.left() && x <= plot.right() {
            p.vline(p.round_to_pixel_center(x), plot.y_range(), Stroke::new(1.0, theme.ok.gamma_multiply(0.7)));
            let g = p.layout_no_wrap(m.text.clone(), sans(11.5), theme.mask);
            let r = Rect::from_min_size(pos2(x, plot.top()), g.size() + vec2(10.0, 4.0));
            p.rect_filled(r, 0.0, theme.ok);
            p.galley(r.min + vec2(5.0, 2.0), g, theme.mask);
        }
    }
}

/// The whole session in one strip. Drag to travel.
fn overview(ui: &Ui, s: &Session, incidents: &[Incident], view: &mut View, theme: &Theme, r: Rect) {
    let p = ui.painter_at(r);
    p.rect_filled(r, 0.0, theme.panel);
    p.text(
        pos2(r.left() + HEADER - 10.0, r.center().y),
        Align2::RIGHT_CENTER,
        format!("{} recorded", fmt_ns(s.end)),
        sans(11.5),
        theme.muted,
    );
    let track = Rect::from_min_max(pos2(r.left() + HEADER, r.top() + 5.0), pos2(r.right() - 8.0, r.bottom() - 3.0));
    p.rect_filled(track, 4.0, theme.mask);
    let end = (s.end as f64).max(1e6);
    let x = |t: f64| track.left() + (t / end).clamp(0.0, 1.0) as f32 * track.width();
    // Console activity as a quiet texture.
    for (_, src) in s.shown() {
        for st in &src.streams {
            for g in &st.gaps {
                let (a, b) = (x(src.clock.to_session(g.t0) as f64), x(src.clock.to_session(g.t1) as f64));
                p.rect_filled(
                    Rect::from_x_y_ranges(a..=b.max(a + 1.0), track.bottom() - 4.0..=track.bottom()),
                    0.0,
                    theme.error.gamma_multiply(0.7),
                );
            }
            let StreamData::Uart(u) = &st.data else { continue };
            let mut i = 0;
            while let Some(l) = u.lines.get(i) {
                let at = x(src.clock.to_session(l.t0) as f64);
                p.vline(at, track.center().y - 3.0..=track.center().y + 3.0, Stroke::new(1.0, theme.faint.gamma_multiply(0.7)));
                i = u.lines.partition_point(|n| x(src.clock.to_session(n.t0) as f64) < at + 2.0).max(i + 1);
            }
        }
    }
    for inc in incidents {
        let f = &s.analyzer.findings[inc.members[0]];
        let at = x(s.finding_span(f).0 as f64);
        p.vline(at, track.y_range(), Stroke::new(2.0, theme.severity(inc.severity)));
    }
    let w = Rect::from_x_y_ranges(x(view.t0)..=x(view.t1).max(x(view.t0) + 3.0), track.y_range());
    p.rect(w, 4.0, theme.gold.gamma_multiply(0.10), Stroke::new(1.0, theme.gold), egui::StrokeKind::Inside);
    let resp = ui.interact(track, ui.scope_id().with("overview"), Sense::click_and_drag()).on_hover_cursor(CursorIcon::Grab);
    if let Some(at) = resp.interact_pointer_pos().filter(|_| resp.dragged() || resp.clicked()) {
        let t = ((at.x - track.left()) / track.width()).clamp(0.0, 1.0) as f64 * end;
        let half = view.span() / 2.0;
        view.follow = false;
        view.jump(t - half, t + half);
    }
}

/// Jump cursor A to the next or previous edge of any visible logic line.
pub fn step_edge(s: &Session, view: &mut View, theme: &Theme, forward: bool) {
    let from = view.cursors[0].unwrap_or(((view.t0 + view.t1) / 2.0) as Ns);
    let best = lanes(s, theme)
        .iter()
        .filter(|l| l.section == 1 && !view.hidden.contains(&l.place))
        .filter_map(|l| {
            let clock = &s.sources[l.place.source].clock;
            let StreamData::Gpio(g) = &s.stream(l.place).data else { return None };
            let step = if forward { 2 } else { -2 };
            g.seek_edge(l.place.line, clock.to_device(from) + step, forward).map(|t| clock.to_session(t))
        })
        .min_by_key(|t| (t - from).abs());
    if let Some(t) = best {
        view.cursors[0] = Some(t);
        view.reveal = Some(t);
        view.show_time(t);
    }
}
