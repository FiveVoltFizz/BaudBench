//! What part of the session is on screen, and the cursors on it.

use bbench_ingest::{Ns, Session, analyze::Place, can::Filter, decode::Format};
use std::collections::HashSet;

pub const MIN_SPAN: f64 = 200.0; // ns

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RailScale {
    /// From zero, so the size of a dip is honest.
    Absolute,
    /// Fill the lane with whatever is visible.
    Fit,
}

pub struct View {
    /// Visible range in session nanoseconds.
    pub t0: f64,
    pub t1: f64,
    target: Option<(f64, f64)>,
    /// Keep the newest data at the right edge.
    pub follow: bool,
    /// While following, keep the start on screen as well.
    whole: bool,
    /// How much recent time the live view shows: the last zoom used in it.
    recent: f64,
    pub cursors: [Option<Ns>; 2],
    /// Time under the pointer, in whichever panel it is.
    pub hover: Option<Ns>,
    /// Root finding of the selected incident.
    pub selected: Option<usize>,
    pub rails: RailScale,
    pub hidden: HashSet<Place>,
    /// How serial ports are read: as text, or byte by byte.
    pub serial: Format,
    /// CAN identifiers of interest. The others fade.
    pub can: Filter,
    pub(crate) lane_scroll: f32,
    /// Scroll this lane into view.
    pub(crate) show_lane: Option<Place>,
    /// Ask the console to bring this time into view.
    pub reveal: Option<Ns>,
    /// The same for the table of CAN messages.
    pub reveal_can: Option<Ns>,
}

impl Default for View {
    fn default() -> Self {
        Self {
            t0: 0.0,
            t1: 5e9,
            target: None,
            follow: false,
            whole: false,
            recent: 5e9,
            cursors: [None; 2],
            hover: None,
            selected: None,
            rails: RailScale::Absolute,
            hidden: HashSet::new(),
            serial: Format::Ascii,
            can: Filter::default(),
            lane_scroll: 0.0,
            show_lane: None,
            reveal: None,
            reveal_can: None,
        }
    }
}

impl View {
    pub fn span(&self) -> f64 {
        self.t1 - self.t0
    }

    pub fn jump(&mut self, t0: f64, t1: f64) {
        (self.t0, self.t1, self.target, self.whole) = (t0, t1.max(t0 + MIN_SPAN), None, false);
    }

    /// Glide to a range, so the eye keeps its place.
    pub fn go(&mut self, t0: f64, t1: f64) {
        (self.follow, self.whole) = (false, false);
        self.target = Some((t0, t1.max(t0 + MIN_SPAN)));
    }

    /// Show the whole session, and with `live` keep doing so as it grows.
    pub fn fit(&mut self, s: &Session, live: bool) {
        let (a, b) = Self::whole_range(s.end);
        self.go(a, b);
        (self.follow, self.whole) = (live, live);
    }
    fn whole_range(end: Ns) -> (f64, f64) {
        (-0.01 * end as f64, (end as f64 * 1.01).max(1e6))
    }
    /// Hold the view still, or move along with the newest data again, the way it did before.
    pub fn play_pause(&mut self) {
        self.follow = !self.follow;
        if self.follow && !self.whole {
            self.target = None;
        }
    }
    /// Scroll along with the newest data, showing only recent time.
    pub fn scroll_live(&mut self) {
        (self.follow, self.whole, self.target) = (true, false, None);
    }
    /// The whole session is on screen and stays there while it grows.
    pub fn follows_whole(&self) -> bool {
        self.follow && self.whole
    }

    /// Bring a moment on screen without changing the zoom, only if it is off screen.
    pub fn show_time(&mut self, t: Ns) {
        let (t, span) = (t as f64, self.span());
        if t < self.t0 + span * 0.05 || t > self.t1 - span * 0.05 {
            self.go(t - span * 0.4, t + span * 0.6);
        }
    }

    pub fn zoom(&mut self, factor: f64, around: f64) {
        self.target = None;
        if std::mem::take(&mut self.whole) {
            // Someone looking at everything zooms into what is under the pointer.
            self.follow = false;
        }
        let span = (self.span() / factor).clamp(MIN_SPAN, 1e14);
        // While following, the newest edge is the fixed point.
        let f = if self.follow { 1.0 } else { (around - self.t0) / self.span() };
        let pivot = self.t0 + f * self.span();
        (self.t0, self.t1) = (pivot - f * span, pivot + (1.0 - f) * span);
        if self.follow {
            self.recent = span;
        }
    }

    pub fn pan(&mut self, by: f64) {
        (self.follow, self.whole, self.target) = (false, false, None);
        self.t0 += by;
        self.t1 += by;
    }

    /// Advance animation and following. Returns true while something still moves.
    pub fn tick(&mut self, dt: f32, end: Ns) -> bool {
        if self.follows_whole() {
            let (a, b) = Self::whole_range(end);
            let Some((a0, b0)) = self.target else {
                (self.t0, self.t1) = (a, b);
                return true;
            };
            // Move along with the goal, or the glide would never catch up with it.
            self.t0 += a - a0;
            self.t1 += b - b0;
            self.target = Some((a, b));
        } else if self.follow {
            // Ease into the live width, keeping the newest data in place.
            let mut span = self.span();
            span += (self.recent - span) * (1.0 - (-dt as f64 * 16.0).exp());
            if (span - self.recent).abs() < self.recent * 0.002 {
                span = self.recent;
            }
            (self.t0, self.t1) = (end as f64 - span * 0.97, end as f64 + span * 0.03);
            return true;
        }
        let Some((a, b)) = self.target else { return false };
        let k = 1.0 - (-dt as f64 * 16.0).exp();
        self.t0 += (a - self.t0) * k;
        self.t1 += (b - self.t1) * k;
        if (self.t0 - a).abs().max((self.t1 - b).abs()) < (b - a) * 0.002 {
            (self.t0, self.t1, self.target) = (a, b, None);
            return self.follow;
        }
        true
    }

    pub fn finish_animation(&mut self) {
        if let Some((a, b)) = self.target.take() {
            (self.t0, self.t1) = (a, b);
        }
    }

    /// Select an incident and frame it from root cause to last symptom.
    pub fn focus_incident(&mut self, s: &Session, members: &[usize]) {
        let spans: Vec<_> = members.iter().map(|&i| s.finding_span(&s.analyzer.findings[i])).collect();
        let first = spans.iter().map(|x| x.0).min().unwrap_or(0) as f64;
        let last = spans.iter().map(|x| x.0).max().unwrap_or(0) as f64;
        // A lone finding is framed by its own duration.
        let own = (spans[0].1 - spans[0].0) as f64;
        let span = (last - first).max(own * 1.2).max(20_000.0);
        self.selected = members.first().copied();
        self.go(first - span * 0.18, first + span * 1.25);
        self.show_lane = members.first().map(|&i| s.analyzer.findings[i].place);
        self.reveal = spans.first().map(|x| x.0);
        self.reveal_can = self.reveal;
    }
}

/// Tick spacing on a 1-2-5 ladder, at least `min` apart.
pub fn nice_step(min: f64) -> f64 {
    let p = 10f64.powf(min.max(1.0).log10().floor());
    [1.0, 2.0, 5.0, 10.0].map(|m| m * p).into_iter().find(|s| *s >= min * 0.999).unwrap()
}

/// `1.490 202 350 s`, grouped, to the digit that matters at `resolution` ns.
pub fn clock_text(t: Ns, resolution: f64) -> String {
    let digits = (9 - resolution.max(1.0).log10().floor() as i32).clamp(3, 9) as usize;
    let digits = digits.next_multiple_of(3);
    let a = t.unsigned_abs();
    let frac = format!("{:09}", a % 1_000_000_000);
    let groups: Vec<&str> =
        [0..3, 3..6, 6..9].into_iter().map(|r| r.start..r.end.min(digits)).filter(|r| r.start < r.end).map(|r| &frac[r]).collect();
    format!("{}{}.{}", if t < 0 { "−" } else { "" }, a / 1_000_000_000, groups.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ladder_and_text() {
        assert_eq!([nice_step(90.0), nice_step(130.0), nice_step(2.0), nice_step(5.1)], [100.0, 200.0, 2.0, 10.0]);
        assert_eq!(clock_text(1_490_202_350, 1000.0), "1.490 202");
        assert_eq!(clock_text(-5_000_000, 1e6), "−0.005");
        assert_eq!(clock_text(12, 1.0), "0.000 000 012");
    }

    #[test]
    fn the_whole_session_stays_in_view_while_it_grows() {
        let mut s = Session { end: 4_000_000_000, ..Default::default() };
        let mut v = View::default();
        v.jump(1e9, 2e9);
        v.fit(&s, true);
        let grow = |v: &mut View, s: &mut Session, frames: usize| {
            for _ in 0..frames {
                s.end += 16_000_000;
                assert!(v.tick(0.016, s.end));
            }
        };
        let shows_all = |v: &View, s: &Session| v.t0 <= 0.0 && v.t1 >= s.end as f64 && v.t1 < s.end as f64 * 1.03;
        grow(&mut v, &mut s, 60);
        assert!(shows_all(&v, &s) && v.target.is_none(), "it arrives within a second, although the end moves");
        grow(&mut v, &mut s, 2000);
        assert!(shows_all(&v, &s));

        // Pausing and resuming keeps the mode.
        v.play_pause();
        let at = (v.t0, v.t1);
        s.end *= 2;
        v.tick(0.016, s.end);
        assert!(!shows_all(&v, &s) && at == (v.t0, v.t1));
        v.play_pause();
        v.tick(0.016, s.end);
        assert!(shows_all(&v, &s));

        // Zooming in is about one place, which then has to stay put.
        v.zoom(4.0, 5e9);
        let at = (v.t0, v.t1);
        s.end += 1_000_000_000;
        assert!(!v.tick(0.016, s.end) && at == (v.t0, v.t1) && v.t0 < 5e9 && v.t1 > 5e9);

        // Live is a view of its own: only recent data, scrolling.
        v.fit(&s, true);
        grow(&mut v, &mut s, 60);
        v.scroll_live();
        assert!(v.follow && !v.follows_whole());
        grow(&mut v, &mut s, 60);
        let before = v.t0;
        grow(&mut v, &mut s, 60);
        assert!((v.span() - 5e9).abs() < 1.0 && v.t0 > before + 9e8 && v.t1 > s.end as f64);

        // It remembers its own zoom, whatever was looked at in between.
        v.zoom(5.0, 0.0);
        v.fit(&s, true);
        grow(&mut v, &mut s, 60);
        v.scroll_live();
        grow(&mut v, &mut s, 60);
        assert!((v.span() - 1e9).abs() < 1.0);

        // Pausing holds it still, and playing catches up, also after looking around.
        v.play_pause();
        let at = (v.t0, v.t1);
        s.end += 3_000_000_000;
        assert!(!v.follow && !v.tick(0.016, s.end) && at == (v.t0, v.t1));
        v.go(0.0, 1e8);
        v.play_pause();
        grow(&mut v, &mut s, 60);
        assert!(v.follow && (v.span() - 1e9).abs() < 1.0 && v.t1 > s.end as f64);

        // A recording does not grow.
        v.fit(&s, false);
        v.finish_animation();
        assert!(!v.follow && !v.tick(0.016, s.end) && shows_all(&v, &s));
    }

    #[test]
    fn zoom_keeps_the_pivot_still() {
        let mut v = View::default();
        v.jump(100.0, 10_100.0);
        let x = |v: &View| (4_100.0 - v.t0) / v.span();
        let before = x(&v);
        v.zoom(3.0, 4_100.0);
        assert!((x(&v) - before).abs() < 1e-9);
        v.zoom(1e12, 4_100.0);
        assert_eq!(v.span().round(), MIN_SPAN);
    }
}
