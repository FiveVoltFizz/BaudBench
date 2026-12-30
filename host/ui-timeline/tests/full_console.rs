//! The console as the whole view, fed live and scrolled with a synthetic wheel.

use bbench_ingest::{
    Session,
    decode::{Decoders, Format},
    record::Record,
};
use bbench_protocol::{DeviceInfo, FrameHeaderV1, FrameType, MAX_PAYLOAD, ManifestWriter, device_flags};
use bbench_timeline::{Theme, View, console::Console, theme::install_fonts};
use egui::{Event, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, RawInput, Rect, TouchPhase, pos2, vec2};

struct Bench {
    ctx: egui::Context,
    session: Session,
    decoders: Decoders,
    view: View,
    console: Console,
    seq: u16,
    time: f64,
}
impl Bench {
    fn new() -> Self {
        let ctx = egui::Context::default();
        install_fonts(&ctx);
        Theme::dark().apply(&ctx);
        let mut view = View::default();
        view.follow = true;
        let mut b =
            Self { ctx, session: Session::default(), decoders: Decoders::default(), view, console: Console::default(), seq: 0, time: 0.0 };
        b.session.apply(&Record::Source { src: 0, uri: "uart://test".into() });
        let flags = device_flags::HOST_CLOCK | device_flags::CAN_TX;
        let info = DeviceInfo { flags, tick_hz: 1_000_000_000, boot_id: 1, uid: [0; 8], name: "test", firmware: "" };
        let mut buf = [0; MAX_PAYLOAD];
        let mut m = ManifestWriter::new(&mut buf, &info);
        m.uart(0, "console", 115_200);
        let n = m.finish().unwrap();
        b.send(FrameType::Hello, &buf[..n]);
        b
    }
    fn send(&mut self, ty: FrameType, payload: &[u8]) {
        let t = (self.time * 1e9) as i64;
        let mut header = FrameHeaderV1::new(ty, 0, 0, self.seq, t as u64);
        header.len = payload.len() as _;
        let mut raw = header.to_bytes().to_vec();
        raw.extend_from_slice(payload);
        self.seq += 1;
        self.session.apply(&Record::Frame { src: 0, rx_ns: t, raw, note: None });
    }
    fn text(&mut self, s: &str) {
        self.send(FrameType::Uart, &[&1000u32.to_le_bytes(), s.as_bytes()].concat());
    }
    fn frame(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 500.0)));
        let input = RawInput { screen_rect, time: Some(self.time), events, ..Default::default() };
        let Self { ctx, session, decoders, view, console, .. } = self;
        decoders.update(session);
        let mut out = ctx.run_ui(input, |ui| {
            console.show_full(ui, session, decoders, view, &Theme::dark(), true);
        });
        out.textures_delta.clear(); // Nobody paints.
    }
    fn stream(&mut self, frames: usize) {
        for i in 0..frames {
            if i % 3 == 0 {
                self.text(&format!("line {i}\r\n"));
            }
            self.frame(vec![]);
        }
        // Rows are merged ten times a second.
        (0..10).for_each(|_| self.frame(vec![]));
    }
    fn wheel(&mut self, y: f32) {
        let event = Event::MouseWheel {
            unit: MouseWheelUnit::Point,
            delta: vec2(0.0, y),
            modifiers: Modifiers::NONE,
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
        };
        self.frame(vec![Event::PointerMoved(pos2(450.0, 250.0)), event]);
        (0..30).for_each(|_| self.frame(vec![]));
    }
}

#[test]
fn follows_until_scrolled_up_and_again_from_the_end() {
    let mut b = Bench::new();
    b.stream(600);
    assert_eq!(b.console.len(), 200);
    assert!(b.view.follow, "a growing console keeps following");
    b.wheel(300.0);
    assert!(!b.view.follow, "scrolling up pauses");
    b.stream(60);
    assert!(!b.view.follow, "new lines do not drag the reader away");
    b.wheel(-100_000.0);
    assert!(b.view.follow, "reaching the end resumes");
    b.stream(120);
    assert!(b.view.follow);
}

#[test]
fn an_unfinished_line_is_shown() {
    let mut b = Bench::new();
    b.text("booted\r\nlogin: ");
    b.frame(vec![]);
    assert_eq!(b.console.len(), 2);
}

#[test]
fn bytes_show_what_text_hides() {
    let mut b = Bench::new();
    b.text("\x01\x02\x00\r\n");
    (0..10).for_each(|_| b.frame(vec![]));
    assert_eq!(b.console.len(), 0, "nothing readable in there");
    b.view.serial = Format::Hex;
    b.frame(vec![]);
    assert_eq!(b.console.len(), 1);
    b.text(&"x".repeat(40));
    (0..10).for_each(|_| b.frame(vec![]));
    assert_eq!(b.console.len(), 4, "a new row after the pause, and after every 16 bytes");
    b.console.filter = "0d 0a".into();
    b.frame(vec![]);
    assert_eq!(b.console.len(), 1);
}
