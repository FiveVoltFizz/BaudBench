//! Drives the timeline with a synthetic mouse, without a window or a GPU.

use bbench_ingest::{Ns, Session, decode::Decoders, record};
use bbench_timeline::{Theme, View, theme::install_fonts, timeline};
use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect, TouchPhase, pos2, vec2};

struct Bench {
    ctx: egui::Context,
    session: Session,
    decoders: Decoders,
    view: View,
    time: f64,
}
impl Bench {
    fn new() -> Self {
        let file = concat!(env!("CARGO_MANIFEST_DIR"), "/../../fixtures/brownout-bootloop.bbench");
        let session = Session::from_records(&record::read(file.as_ref()).unwrap().records);
        let mut decoders = Decoders::default();
        assert!(decoders.update(&session));
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        Theme::dark().apply(&ctx);
        let mut b = Self { ctx, session, decoders, view: View::default(), time: 0.0 };
        // 100 ms across the plot, with the reset at 1.4904 s in it.
        b.view.jump(1.45e9, 1.55e9);
        b.frame(vec![]);
        b.frame(vec![]);
        b
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 700.0)));
        let input = RawInput { screen_rect, time: Some(self.time), events, ..Default::default() };
        let incidents = self.session.incidents();
        let Self { ctx, session, decoders, view, .. } = self;
        let mut out = ctx.run_ui(input, |ui| timeline::show(ui, session, decoders, &incidents, view, &Theme::dark(), false));
        out.textures_delta.clear(); // Nobody paints.
    }
    fn button(&mut self, at: Pos2, pressed: bool, modifiers: Modifiers) {
        self.frame(vec![Event::PointerMoved(at), Event::PointerButton { pos: at, button: PointerButton::Primary, pressed, modifiers }]);
    }
    fn click(&mut self, at: Pos2) {
        self.button(at, true, Modifiers::NONE);
        self.button(at, false, Modifiers::NONE);
    }
    /// Which lane is where is the timeline's business: look for the row on which
    /// the pointer catches the falling edge of nRST.
    fn find_reset(&mut self) -> (Pos2, Ns) {
        let reset = self.session.analyzer.findings.iter().find(|f| f.title.starts_with("nRST") && f.t0 > 1_400_000_000).unwrap();
        let t = self.session.finding_span(reset).0;
        for y in (100..690).step_by(6) {
            for x in 300..700 {
                let at = pos2(x as f32, y as f32);
                self.frame(vec![Event::PointerMoved(at)]);
                if self.view.hover.is_some_and(|h| (h - t).abs() < 2) {
                    return (at, t);
                }
            }
        }
        panic!("no lane catches the reset edge");
    }
}

#[test]
fn clicking_near_an_edge_snaps_and_double_click_measures_the_pulse() {
    let mut b = Bench::new();
    let (at, reset) = b.find_reset();
    b.click(at);
    assert!((b.view.cursors[0].unwrap() - reset).abs() < 2);
    b.time += 1.0;
    let inside = at + vec2(60.0, 0.0);
    b.click(inside);
    b.click(inside);
    let [Some(a), Some(z)] = b.view.cursors else { panic!("both cursors are set") };
    assert!((a - reset).abs() < 2);
    assert!((44_000_000..45_000_000).contains(&(z - a)), "reset pulse is 44.6 ms, measured {}", z - a);
}

#[test]
fn dragging_pans_and_scrolling_zooms_about_the_pointer() {
    let mut b = Bench::new();
    let at = pos2(600.0, 300.0);
    b.frame(vec![Event::PointerMoved(at)]);
    let (t0, span) = (b.view.t0, b.view.span());
    b.button(at, true, Modifiers::NONE);
    for i in 1..=10 {
        b.frame(vec![Event::PointerMoved(at + vec2(10.0 * i as f32, 0.0))]);
    }
    b.button(at + vec2(100.0, 0.0), false, Modifiers::NONE);
    assert!(b.view.t0 < t0, "dragging right shows earlier data");
    assert!((b.view.span() / span - 1.0).abs() < 1e-6);
    assert_eq!(b.view.cursors, [None; 2], "a drag is not a click");

    b.time += 1.0;
    b.frame(vec![Event::PointerMoved(at)]);
    let under = b.view.hover.unwrap();
    let wheel = |y| Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, y),
        modifiers: Modifiers::NONE,
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
    };
    b.frame(vec![wheel(120.0)]);
    (0..60).for_each(|_| b.frame(vec![]));
    assert!(b.view.span() < span * 0.8, "scrolling up zooms in");
    let moved = (b.view.hover.unwrap() - under).abs() as f64;
    assert!(moved < span * 0.002, "the time under the pointer stays put, moved {moved} ns");
}

#[test]
fn double_clicking_a_decoded_byte_measures_it() {
    let mut b = Bench::new();
    let bus = &b.decoders.buses[0];
    let byte = bus.marks(bus.packet(0).unwrap(), 0)[1];
    let clock = &b.session.sources[bus.source].clock;
    let (a, z) = (clock.to_session(byte.t0), clock.to_session(byte.t1));
    let mid = (a + z) as f64 / 2.0;
    b.view.jump(mid - 100e3, mid + 100e3);
    // The middle of the plot, on whichever row the bus is.
    let hit = (100..690).step_by(8).any(|y| {
        b.time += 1.0;
        let at = pos2(164.0 + 836.0 / 2.0, y as f32);
        b.click(at);
        b.click(at);
        b.view.cursors == [Some(a), Some(z)]
    });
    assert!(hit, "no row measures the byte");
}
