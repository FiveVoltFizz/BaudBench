use crate::{
    commands::{self, Command, Palette},
    decode,
    flash::Flasher,
    panels, serial, shot,
    start::{Choice, Connect, primary},
    titlebar::{self, TitleBar},
    wifi::{self, Wifi},
};
use bbench_ingest::{
    Engine, Session,
    decode::{Decoders, Format},
    link::Uri,
    record::{self, LinkState, Record},
    session::{Incident, StreamData},
    sim::{self, Role, SCENARIOS},
};
use bbench_timeline::{
    Theme, View,
    can::{self, CanTable},
    console::{Console, Show},
    gpu,
    theme::*,
    timeline,
    view::RailScale,
};
use eframe::egui::{self, Align, Frame, Layout, Margin, Panel, RichText, Stroke, Ui, vec2};
use egui_dock::{DockArea, DockState, NodeIndex};
use egui_phosphor::regular as icon;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, RwLock, mpsc},
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Tab {
    Timeline,
    Console,
    Buses,
    Can,
    Probes,
    Incidents,
    Measure,
    Decode,
}

enum Overlay {
    None,
    Connect,
    Palette(Palette),
    Wifi(Wifi),
    Flash(Flasher),
}

struct Loaded {
    path: PathBuf,
    result: Result<(Session, Option<String>), String>,
}

pub struct App {
    theme: Theme,
    titlebar: TitleBar,
    gpu: bool,
    session: Arc<RwLock<Session>>,
    engine: Option<Engine>,
    title: String,
    view: View,
    console: Console,
    buses: Console,
    can: CanTable,
    decoders: Decoders,
    input: serial::Input,
    /// Show the panels even though the session is only a console.
    panels: bool,
    dock: DockState<Tab>,
    overlay: Overlay,
    connect: Connect,
    toast: Option<(String, bool, f64)>,
    loading: Option<mpsc::Receiver<Loaded>>,
    incidents: (u64, f64, Vec<Incident>),
    options: shot::Options,
    frame: u32,
    /// The dock has been laid out for the real window width.
    sized: bool,
}

/// Side panels get the width their content needs, the timeline gets the rest.
fn layout(width: f32) -> DockState<Tab> {
    let side = (290.0 / width).clamp(0.16, 0.34);
    let probes = (205.0 / (width * (1.0 - side))).clamp(0.12, 0.34);
    let mut d = DockState::new(vec![Tab::Timeline]);
    let t = d.main_surface_mut();
    let [main, _] = t.split_right(NodeIndex::root(), 1.0 - side, vec![Tab::Incidents, Tab::Measure, Tab::Decode]);
    let [main, _] = t.split_left(main, probes, vec![Tab::Probes]);
    t.split_below(main, 0.72, vec![Tab::Console, Tab::Buses]);
    d
}

fn bus_console() -> Console {
    let mut c = Console::default();
    c.show = Show::Buses;
    c
}

impl App {
    pub fn new(cc: &eframe::CreationContext<'_>, options: shot::Options) -> Self {
        install_fonts(&cc.egui_ctx);
        let theme = if options.light { Theme::light() } else { Theme::dark() };
        theme.apply(&cc.egui_ctx);
        if let Some(rs) = &cc.wgpu_render_state {
            gpu::install(rs);
        }
        let mut app = Self {
            theme,
            titlebar: TitleBar::new(cc),
            gpu: cc.wgpu_render_state.is_some(),
            session: Default::default(),
            engine: None,
            title: String::new(),
            view: View::default(),
            console: Console::default(),
            buses: bus_console(),
            can: CanTable::default(),
            decoders: Decoders::default(),
            input: Default::default(),
            panels: false,
            dock: layout(1440.0),
            overlay: match options.open.as_deref() {
                Some(o) if o.split(':').next() == Some("connect") => Overlay::Connect,
                Some("palette") => Overlay::Palette(Palette::default()),
                Some("wifi") => Overlay::Wifi(Wifi::new(0)),
                Some("flash") => Overlay::Flash(Flasher::default()),
                _ => Overlay::None,
            },
            connect: Connect::default(),
            toast: None,
            loading: None,
            incidents: (0, 0.0, vec![]),
            frame: 0,
            sized: false,
            options,
        };
        if let Some(scheme) = app.options.open.as_deref().and_then(|o| o.strip_prefix("connect:")) {
            app.connect.plugins.refresh();
            app.connect.plugins.pick(scheme);
        }
        for i in app.options.inputs.clone() {
            if i.contains("://") { app.attach(&i) } else { app.load(Path::new(&i)) }
        }
        app
    }

    fn say(&mut self, ctx: Option<&egui::Context>, text: impl Into<String>, error: bool) {
        let now = ctx.map_or(0.0, |c| c.input(|i| i.time));
        self.toast = Some((text.into(), error, now + if error { 9.0 } else { 4.0 }));
    }

    fn reveal(&mut self, tab: Tab) {
        if let Some(p) = self.dock.find_tab(&tab) {
            let _ = self.dock.set_active_tab(p);
        }
    }

    /// The CAN tab is there when a CAN bus is.
    fn offer_can(&mut self, s: &Session) {
        let wanted = can::buses(s).next().is_some();
        if wanted == self.dock.find_tab(&Tab::Can).is_some() {
            return;
        }
        if !wanted {
            return self.dock.retain_tabs(|t| *t != Tab::Can);
        }
        let Some(next_to) = self.dock.find_tab(&Tab::Console) else { return };
        if let Ok(leaf) = self.dock.leaf_mut(next_to.node_path()) {
            // It must not take the place of what is being read.
            let active = leaf.active;
            leaf.append_tab(Tab::Can);
            let _ = leaf.set_active_tab(active);
        }
    }

    fn reset(&mut self) {
        self.engine = None;
        self.session = Default::default();
        (self.view, self.console) = (View::default(), Console::default());
        (self.buses, self.can, self.decoders) = (bus_console(), CanTable::default(), Decoders::default());
        self.incidents = (0, 0.0, vec![]);
        (self.input, self.panels) = (Default::default(), false);
        self.title.clear();
    }

    fn attach(&mut self, uri: &str) {
        if let Err(e) = Uri::parse(uri) {
            self.connect.error = Some(e.to_string());
            self.overlay = Overlay::Connect;
            return;
        }
        // Connecting again after everything was disconnected shows the new data.
        if self.engine.is_some() && !is_capturing(&self.session.read().unwrap()) {
            self.view.scroll_live();
        }
        if self.engine.is_none() {
            self.reset();
            match Engine::new() {
                Ok(e) => {
                    self.session = e.session.clone();
                    self.engine = Some(e);
                    self.title = "Live session".into();
                    self.view.follow = true;
                }
                Err(e) => return self.say(None, format!("Could not start a session: {e}"), true),
            }
        }
        if let Some(Err(e)) = self.engine.as_mut().map(|e| e.connect(uri)) {
            self.say(None, e.to_string(), true);
        }
    }

    fn load(&mut self, path: &Path) {
        let (tx, rx) = mpsc::channel();
        let path = path.to_owned();
        std::thread::spawn(move || {
            let result = record::read(&path).map(|l| (Session::from_records(&l.records), l.damage)).map_err(|e| e.to_string());
            let _ = tx.send(Loaded { path, result });
        });
        self.loading = Some(rx);
    }

    fn finish_load(&mut self, ctx: &egui::Context) {
        let Some(l) = self.loading.as_ref().and_then(|rx| rx.try_recv().ok()) else {
            if self.loading.is_some() {
                ctx.request_repaint();
            }
            return;
        };
        self.loading = None;
        let name = l.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        match l.result {
            Err(e) => self.say(Some(ctx), format!("Could not open {name}: {e}"), true),
            Ok((s, damage)) => {
                self.reset();
                self.title = name;
                self.view.fit(&s, false);
                self.view.finish_animation();
                self.session = Arc::new(RwLock::new(s));
                if let Some(d) = damage {
                    self.say(Some(ctx), format!("The recording is damaged ({d}). Everything before that is shown."), true);
                }
            }
        }
    }

    fn save(&mut self, ctx: &egui::Context) {
        let Some(e) = &self.engine else {
            return self.say(Some(ctx), "This recording is already saved", false);
        };
        let pick = rfd::FileDialog::new()
            .add_filter("BaudBench recording", &["bbench"])
            .add_filter("JSON lines", &["jsonl"])
            .set_file_name("session.bbench")
            .save_file();
        if let Some(path) = pick {
            match e.save(&path) {
                Ok(()) => self.say(Some(ctx), format!("Saved {}", path.display()), false),
                Err(e) => self.say(Some(ctx), format!("Could not save: {e}"), true),
            }
        }
    }

    fn run(&mut self, ctx: &egui::Context, c: Command) {
        let shared = self.session.clone();
        let s = shared.read().unwrap();
        let mid = (self.view.t0 + self.view.t1) / 2.0;
        if commands::needs_timeline(c) && !self.panels && s.is_console_only() {
            drop(s);
            return self.say(Some(ctx), "That works on the timeline. Press T to show it.", false);
        }
        match c {
            Command::Connect => {
                self.connect.error = None;
                self.overlay = Overlay::Connect;
            }
            Command::Flash => self.overlay = Overlay::Flash(Flasher::default()),
            Command::Palette => self.overlay = Overlay::Palette(Palette::default()),
            Command::Open => {
                drop(s);
                if let Some(p) = rfd::FileDialog::new().add_filter("Recordings", &["bbench", "jsonl"]).pick_file() {
                    self.load(&p);
                }
            }
            Command::Save => {
                drop(s);
                self.save(ctx);
            }
            Command::Close => {
                drop(s);
                self.reset();
            }
            Command::PlayPause if self.engine.is_some() && is_capturing(&s) => self.view.play_pause(),
            Command::PlayPause => {}
            // A second press goes back to scrolling through recent data.
            Command::Fit if self.view.follows_whole() => self.view.scroll_live(),
            Command::Fit => self.view.fit(&s, self.engine.is_some()),
            Command::ZoomIn => self.view.zoom(2.0, mid),
            Command::ZoomOut => self.view.zoom(0.5, mid),
            Command::ZoomToCursors => {
                if let [Some(a), Some(b)] = self.view.cursors {
                    let (a, b) = (a.min(b) as f64, a.max(b) as f64);
                    let pad = (b - a) * 0.1;
                    self.view.go(a - pad, b + pad);
                }
            }
            Command::NextIncident | Command::PreviousIncident => {
                let list = &self.incidents.2;
                if list.is_empty() {
                    drop(s);
                    return self.say(Some(ctx), "No incidents to step through", false);
                }
                let at = list.iter().position(|i| self.view.selected == i.members.first().copied());
                let n = list.len();
                let i = match (at, c) {
                    (None, Command::NextIncident) => 0,
                    (None, _) => n - 1,
                    (Some(i), Command::NextIncident) => (i + 1) % n,
                    (Some(i), _) => (i + n - 1) % n,
                };
                self.view.focus_incident(&s, &list[i].members);
            }
            Command::NextEdge => timeline::step_edge(&s, &mut self.view, &self.theme, true),
            Command::PreviousEdge => timeline::step_edge(&s, &mut self.view, &self.theme, false),
            Command::ClearCursors => (self.view.cursors, self.view.selected) = ([None; 2], None),
            Command::Marker => {
                if let Some(e) = &self.engine {
                    // On the cursor when there is one, otherwise at this instant.
                    let n = s.markers.len() + 1;
                    e.marker(self.view.cursors[0].unwrap_or(e.now()), format!("Mark {n}"));
                }
            }
            Command::RailScale => {
                self.view.rails = if self.view.rails == RailScale::Fit { RailScale::Absolute } else { RailScale::Fit };
            }
            Command::Decode => {
                drop(s);
                self.reveal(Tab::Decode);
            }
            Command::FullScreen => {
                let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
            }
            Command::Theme => {
                self.theme = if self.theme.dark { Theme::light() } else { Theme::dark() };
                self.theme.apply(ctx);
            }
            Command::Panels => {
                if s.is_console_only() {
                    self.panels = !self.panels;
                } else {
                    drop(s);
                    self.say(Some(ctx), "Only a session with nothing but serial consoles can fill the window", false);
                }
            }
            Command::ResetLayout => (self.dock, self.panels) = (layout(ctx.content_rect().width()), false),
            Command::Simulate(i) => {
                drop(s);
                self.reset();
                let id = SCENARIOS[i].id;
                self.attach(&sim::uri(id, Role::Board));
                if id != "link-overrun" && id != "shorted-rail" {
                    self.attach(&sim::uri(id, Role::Logic));
                }
                self.title = format!("Simulated: {}", SCENARIOS[i].title);
            }
        }
    }

    fn toolbar(&mut self, ui: &mut Ui) -> Option<Command> {
        let mut run = None;
        let theme = self.theme.clone();
        let live = self.engine.is_some();
        let (empty, serial, capturing) = {
            let s = self.session.read().unwrap();
            (s.sources.is_empty(), s.is_console_only(), live && is_capturing(&s))
        };
        let full = serial && !self.panels;
        titlebar::drag(ui, ui.clip_rect());
        ui.style_mut().interaction.selectable_labels = false;
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let tool = |ui: &mut Ui, c: Command, on: bool, enabled: bool| {
                let color = if on { theme.gold } else { theme.text };
                let b = egui::Button::new(RichText::new(commands::icon_of(c)).font(sans(17.0)).color(color)).min_size(vec2(32.0, 28.0));
                let b = if on { b.fill(theme.gold.gamma_multiply(0.16)) } else { b };
                let label = commands::TABLE.iter().find(|t| t.0 == c).map_or("", |t| t.2);
                let hint = commands::shortcut(ui.ctx(), c).map_or(label.to_owned(), |s| format!("{label}  {s}"));
                let r = ui.add_enabled(enabled, b);
                if on {
                    theme.hover(ui, &r, theme.text, 6);
                }
                r.on_hover_text(hint).clicked()
            };
            // In a narrow window the words give way, so that every button stays in reach.
            let room = ui.available_width() - titlebar::BUTTONS;
            let tight = room < if live { 862.0 } else { 765.0 };
            titlebar::wordmark(ui, &theme, !tight);
            ui.add_space(10.0);
            let connect = if tight { icon::PLUGS_CONNECTED.to_owned() } else { format!("{}  Connect", icon::PLUGS_CONNECTED) };
            if primary(ui, &theme, &connect).on_hover_text("Connect").clicked() {
                run = Some(Command::Connect);
            }
            for c in [Command::Open, Command::Save] {
                if tool(ui, c, false, c == Command::Open || live) {
                    run = Some(c);
                }
            }
            ui.add_space(8.0);
            if live {
                let (glyph, word, border, hint) = if self.view.follow && capturing {
                    (icon::PAUSE, "Pause", theme.pause(), "Hold the view still while capturing continues")
                } else {
                    (icon::PLAY, "Play", theme.ok, "Move along with the newest data")
                };
                // The border has the color of what a click does. One width for both, so that nothing moves.
                let text = if tight { glyph.to_owned() } else { format!("{glyph}  {word}") };
                let size = vec2(if tight { 32.0 } else { 82.0 }, 28.0);
                let button = egui::Button::new(text).min_size(size).stroke(Stroke::new(2.0, border));
                let key = commands::shortcut(ui.ctx(), Command::PlayPause).unwrap_or_default();
                if ui.add_enabled(capturing, button).on_hover_text(format!("{hint}  {key}")).clicked() {
                    run = Some(Command::PlayPause);
                }
            }
            for (c, on) in [
                (Command::Fit, self.view.follows_whole()),
                (Command::ZoomToCursors, false),
                (Command::RailScale, self.view.rails == RailScale::Fit),
                (Command::Decode, false),
            ] {
                if full {
                    break;
                }
                let ok = !empty && (c != Command::ZoomToCursors || self.view.cursors.iter().all(Option::is_some));
                if tool(ui, c, on, ok) {
                    run = Some(c);
                }
            }
            ui.add_space(8.0);
            let n = self.incidents.2.len();
            if n > 0 {
                if tool(ui, Command::PreviousIncident, false, true) {
                    run = Some(Command::PreviousIncident);
                }
                let at = self.incidents.2.iter().position(|i| self.view.selected == i.members.first().copied());
                let worst = self.incidents.2.iter().map(|i| i.severity).max().unwrap();
                let plural = if n == 1 { "incident" } else { "incidents" };
                let all = if tight { n.to_string() } else { format!("{n} {plural}") };
                let text = at.map_or(all, |i| format!("{} of {n}", i + 1));
                ui.label(RichText::new(text).color(theme.severity(worst)));
                if tool(ui, Command::NextIncident, false, true) {
                    run = Some(Command::NextIncident);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.scope(|ui| titlebar::buttons(ui, &theme));
                for c in [Command::Theme, Command::Palette] {
                    if tool(ui, c, false, true) {
                        run = Some(c);
                    }
                }
                if serial && tool(ui, Command::Panels, self.panels, true) {
                    run = Some(Command::Panels);
                }
                ui.add_space(8.0);
                ui.add(egui::Label::new(RichText::new(&self.title).color(theme.muted)).truncate());
            });
        });
        run
    }

    fn dock_style(&self, ui: &Ui) -> egui_dock::Style {
        let t = &self.theme;
        let mut s = egui_dock::Style::from_egui(ui.style());
        s.main_surface_border_stroke = Stroke::NONE;
        s.separator.width = 1.0;
        s.separator.extra_interact_width = 6.0;
        s.separator.color_idle = t.line;
        s.separator.color_hovered = t.gold;
        s.separator.color_dragged = t.gold;
        s.tab_bar.bg_fill = t.panel;
        s.tab_bar.height = 30.0;
        s.tab_bar.hline_color = egui::Color32::TRANSPARENT;
        s.tab_bar.corner_radius = 0.into();
        for (x, fg) in [
            (&mut s.tab.active, t.text),
            (&mut s.tab.focused, t.text),
            (&mut s.tab.hovered, t.text),
            (&mut s.tab.inactive, t.muted),
            (&mut s.tab.active_with_kb_focus, t.text),
            (&mut s.tab.inactive_with_kb_focus, t.text),
            (&mut s.tab.focused_with_kb_focus, t.text),
        ] {
            (x.bg_fill, x.text_color, x.outline_color) = (t.panel, fg, egui::Color32::TRANSPARENT);
            x.corner_radius = 0.into();
        }
        s.tab.hline_below_active_tab_name = false;
        s.tab.tab_body.bg_fill = t.panel;
        s.tab.tab_body.stroke = Stroke::NONE;
        s.tab.tab_body.corner_radius = 0.into();
        s.tab.tab_body.inner_margin = Margin::ZERO;
        s.overlay.selection_color = t.gold.gamma_multiply(0.25);
        s
    }

    /// Drives `--shot`: wait for data, apply the requested state, grab the frame.
    fn script(&mut self, ctx: &egui::Context) {
        let Some(path) = self.options.shot.clone() else { return };
        ctx.request_repaint();
        let waited = ctx.input(|i| i.time) >= self.options.wait;
        if self.loading.is_some() || !waited {
            return;
        }
        self.frame += 1;
        if self.frame == 3 {
            let shared = self.session.clone();
            let s = shared.read().unwrap();
            if let Some((a, b)) = self.options.range {
                self.view.go(a * 1e9, b * 1e9);
            }
            if let Some(m) = self.options.incident.and_then(|i| s.incidents().get(i.wrapping_sub(1)).map(|i| i.members.clone())) {
                self.view.focus_incident(&s, &m);
            }
            if let Some((a, b)) = self.options.cursors {
                self.view.cursors = [Some(a), Some(b)];
            }
            self.view.finish_animation();
        }
        let clicks = self.options.clicks.len();
        // What a click set in motion gets time to come to rest.
        if self.frame as usize == 30 + clicks * shot::PER_CLICK + if clicks > 0 { 90 } else { 0 } {
            shot::capture(ctx, path);
        }
    }
}

/// Whether any source of a live session is still connected, or trying to be.
fn is_capturing(s: &Session) -> bool {
    s.sources.is_empty() || s.sources.iter().any(|x| x.state != LinkState::Closed)
}

struct Tabs<'a> {
    s: &'a Session,
    engine: Option<&'a Engine>,
    incidents: &'a [Incident],
    view: &'a mut View,
    console: &'a mut Console,
    buses: &'a mut Console,
    can: &'a mut CanTable,
    decoders: &'a mut Decoders,
    input: &'a mut serial::Input,
    theme: &'a Theme,
    gpu: bool,
    action: Option<panels::Action>,
}

impl Tabs<'_> {
    fn bus_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        Frame::new().inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let room = ui.available_width();
                serial::filter_box(ui, self.buses, (room - 560.0).clamp(80.0, 210.0));
                serial::level_box(ui, self.buses);
                serial::time_box(ui, self.buses, "From cursor A");
                let buses = &mut self.decoders.buses;
                if let Some(first) = buses.first().map(|b| b.format) {
                    let same = buses.iter().all(|b| b.format == first).then_some(first);
                    if let Some(f) = decode::format_buttons(ui, t, same) {
                        buses.iter_mut().for_each(|b| b.format = f);
                        self.decoders.touch();
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} rows", self.buses.len())).color(t.faint));
                });
            });
        });
        self.buses.show(ui, self.s, self.decoders, self.view, t);
    }

    fn can_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        Frame::new().inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let wrong = self.can.problem().map(str::to_owned);
                let hint = format!("{}  Filter IDs: 123, 200-2FF, 7xx, !7DF", icon::FUNNEL);
                let edit = egui::TextEdit::singleline(&mut self.can.filter).hint_text(hint).font(mono(12.5));
                let edit = if wrong.is_some() { edit.text_color(t.error) } else { edit };
                let r = ui.add(edit.desired_width((ui.available_width() - 520.0).clamp(110.0, 290.0)).margin(vec2(8.0, 4.0)));
                if r.changed() {
                    self.can.apply_filter(self.view);
                }
                r.on_hover_text(wrong.unwrap_or_else(|| {
                    "Identifiers in hex. 7xx stands for any last digits, ! leaves one out, err is for errors. Other messages fade on the timeline.".into()
                }));
                for (by_id, label, hint) in [
                    (false, "Messages", "Every message in the order it was sent"),
                    (true, "By ID", "One row for each identifier, with its latest data and how often it comes"),
                ] {
                    let on = self.can.by_id == by_id;
                    let text = RichText::new(label).font(sans(12.5)).color(if on { t.gold } else { t.muted });
                    let r = ui.add(egui::Button::new(text).fill(if on { t.gold.gamma_multiply(0.16) } else { t.raised }));
                    t.hover(ui, &r, t.text, 6);
                    if r.on_hover_text(hint).clicked() {
                        self.can.by_id = by_id;
                    }
                }
                if !self.can.by_id {
                    serial::time_choice(ui, &mut self.can.time, "From cursor A");
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let n = self.can.len();
                    ui.label(RichText::new(format!("{n} message{}", if n == 1 { "" } else { "s" })).color(t.faint));
                });
            });
        });
        self.can.show(ui, self.s, self.view, t);
    }

    fn console_tab(&mut self, ui: &mut Ui) {
        let t = self.theme;
        Frame::new().inner_margin(Margin::symmetric(10, 5)).show(ui, |ui| {
            ui.horizontal(|ui| {
                let room = ui.available_width();
                serial::filter_box(ui, self.console, (room - 640.0).clamp(80.0, 210.0));
                serial::level_box(ui, self.console);
                serial::time_box(ui, self.console, "From cursor A");
                decode::serial_box(ui, self.view);
                ui.checkbox(&mut self.console.events, "Events").on_hover_text("Mix rail and logic events in with the console lines");
                if !self.decoders.buses.is_empty() {
                    let mut on = self.console.show == Show::SerialAndBuses;
                    ui.checkbox(&mut on, "Bus data").on_hover_text("Mix decoded transfers in with the console lines");
                    self.console.show = if on { Show::SerialAndBuses } else { Show::Serial };
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} rows", self.console.len())).color(t.faint));
                });
            });
        });
        let target = self.engine.and_then(|e| {
            self.s
                .shown()
                .filter(|(_, s)| s.can_transmit())
                .find_map(|(i, s)| s.streams.iter().find(|x| matches!(x.data, StreamData::Uart(_))).map(|x| (e, i, x.id, x.name.clone())))
        });
        let input = if target.is_some() { 36.0 } else { 0.0 };
        let size = vec2(ui.available_width(), ui.available_height() - input);
        ui.allocate_ui(size, |ui| self.console.show(ui, self.s, self.decoders, self.view, t));
        if let Some((e, source, channel, name)) = target {
            Frame::new().inner_margin(Margin::symmetric(10, 4)).show(ui, |ui| {
                let edit = egui::TextEdit::singleline(&mut self.input.text)
                    .font(mono(12.5))
                    .hint_text(format!("Send a line to {name}"))
                    .desired_width(f32::INFINITY)
                    .margin(vec2(8.0, 4.0));
                let r = ui.add(edit);
                self.input.submit(ui, &r, e, source, channel);
            });
        }
    }
}

impl egui_dock::TabViewer for Tabs<'_> {
    type Tab = Tab;
    fn id(&mut self, tab: &mut Tab) -> egui::Id {
        egui::Id::unique(*tab as u8)
    }
    fn title(&mut self, tab: &mut Tab) -> egui::WidgetText {
        let t = match tab {
            Tab::Timeline => "Timeline",
            Tab::Console => "Console",
            Tab::Buses => "Bus data",
            Tab::Can => "CAN",
            Tab::Decode => "Decode",
            Tab::Probes => "Probes",
            Tab::Incidents => "Incidents",
            Tab::Measure => "Measure",
        };
        RichText::new(t).font(sans(13.0)).into()
    }
    fn is_closeable(&self, _: &Tab) -> bool {
        false
    }
    fn scroll_bars(&self, _: &Tab) -> [bool; 2] {
        [false, false]
    }
    fn ui(&mut self, ui: &mut Ui, tab: &mut Tab) {
        let pad = Margin { left: 10, right: 8, top: 6, bottom: 4 };
        match tab {
            Tab::Timeline => timeline::show(ui, self.s, self.decoders, self.incidents, self.view, self.theme, self.gpu),
            Tab::Console => self.console_tab(ui),
            Tab::Buses => self.bus_tab(ui),
            Tab::Can => self.can_tab(ui),
            Tab::Decode => {
                let f = Frame::new().inner_margin(pad);
                f.show(ui, |ui| decode::show(ui, self.s, self.engine, self.decoders, self.view, self.theme));
            }
            Tab::Probes => {
                Frame::new().inner_margin(pad).show(ui, |ui| self.action = panels::probes(ui, self.s, self.engine, self.view, self.theme));
            }
            Tab::Incidents => {
                Frame::new().inner_margin(pad).show(ui, |ui| panels::incidents(ui, self.s, self.incidents, self.view, self.theme));
            }
            Tab::Measure => {
                Frame::new().inner_margin(pad).show(ui, |ui| panels::measure(ui, self.s, self.view, self.theme));
            }
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        if self.options.shot.is_some() {
            // The real mouse has no business in a scripted picture.
            input.events.retain(|e| !matches!(e, egui::Event::PointerMoved(_) | egui::Event::PointerGone | egui::Event::MouseMoved(_)));
            let at = |p: (f64, f64)| egui::pos2(p.0 as f32, p.1 as f32);
            let step = (self.frame as usize).saturating_sub(shot::FIRST_CLICK);
            let click = self.options.clicks.get(step / shot::PER_CLICK).filter(|_| self.frame as usize >= shot::FIRST_CLICK);
            if let Some(p) = click.map(|p| at(*p)) {
                input.events.push(egui::Event::PointerMoved(p));
                if let k @ 2..4 = step % shot::PER_CLICK {
                    let (button, modifiers) = (egui::PointerButton::Primary, Default::default());
                    input.events.push(egui::Event::PointerButton { pos: p, button, pressed: k == 2, modifiers });
                }
            } else if let Some(p) = self.options.pointer {
                input.events.push(egui::Event::PointerMoved(at(p)));
            }
        }
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.finish_load(&ctx);
        self.script(&ctx);
        if !std::mem::replace(&mut self.sized, true) {
            self.dock = layout(ctx.content_rect().width());
            for part in self.options.open.clone().unwrap_or_default().split(',') {
                match part {
                    "measure" => self.reveal(Tab::Measure),
                    "decode" => self.reveal(Tab::Decode),
                    "buses" => self.reveal(Tab::Buses),
                    "can" | "ids" => {
                        self.can.by_id = part == "ids";
                        self.offer_can(&self.session.clone().read().unwrap());
                        self.reveal(Tab::Can);
                    }
                    "bytes" => self.view.serial = Format::Hex,
                    p if p.starts_with("filter=") => {
                        self.can.filter = p["filter=".len()..].into();
                        self.can.apply_filter(&mut self.view);
                    }
                    _ => {}
                }
            }
        }
        let now = ctx.input(|i| i.time);
        let mut run = if matches!(self.overlay, Overlay::None) { commands::from_keyboard(&ctx) } else { None };
        if let Some(p) = ctx.input(|i| i.raw.dropped_files.first().map(|f| f.path().to_owned())) {
            self.load(&p);
        }

        let shared = self.session.clone();
        {
            let s = shared.read().unwrap();
            self.offer_can(&s);
            let moving = self.view.tick(ctx.input(|i| i.stable_dt).min(0.1), s.end);
            if moving {
                ctx.request_repaint();
            } else if self.engine.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(50));
            }
            if !self.decoders.update(&s) {
                ctx.request_repaint();
            }
            // Live data changes every frame, so regroup at 5 Hz; a loaded file is grouped at once.
            if s.revision != self.incidents.0 && (self.engine.is_none() || now - self.incidents.1 > 0.2) {
                self.incidents = (s.revision, now, s.incidents());
            }
        }

        let (above, height, mut left) = self.titlebar.measure(&ctx);
        if self.options.shot.is_some() {
            // The picture has no window buttons to make room for.
            left = 0.0;
        }
        let right = if cfg!(target_os = "macos") { 12 } else { 0 };
        let bar = Frame::new().fill(self.theme.panel).inner_margin(Margin {
            left: left as i8 + if left > 0.0 { 20 } else { 12 },
            right,
            ..Margin::ZERO
        });
        if above > 0.0 {
            Panel::top("above").exact_size(above).frame(Frame::new().fill(self.theme.panel)).show_separator_line(false).show(ui, |_| {});
        }
        Panel::top("toolbar").exact_size(height).frame(bar).show(ui, |ui| run = run.or(self.toolbar(ui)));

        let theme = self.theme.clone();
        let (mut attach, mut action) = (None, None);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            let s = shared.read().unwrap();
            if s.sources.is_empty() {
                if self.engine.is_some() || self.loading.is_some() {
                    ui.painter().rect_filled(ui.max_rect(), 0.0, theme.mask);
                    ctx.request_repaint();
                    return;
                }
                match self.connect.welcome(ui, &theme) {
                    Some(Choice::Run(c)) => run = Some(c),
                    Some(Choice::Connect(u)) => attach = Some(u),
                    None => {}
                }
                return;
            }
            self.view.hover = None;
            if s.is_console_only() && !self.panels {
                return serial::show(
                    ui,
                    &s,
                    &self.decoders,
                    self.engine.as_ref(),
                    &mut self.view,
                    &mut self.console,
                    &mut self.input,
                    &theme,
                );
            }
            let style = self.dock_style(ui);
            let mut tabs = Tabs {
                s: &s,
                engine: self.engine.as_ref(),
                incidents: &self.incidents.2,
                view: &mut self.view,
                console: &mut self.console,
                buses: &mut self.buses,
                can: &mut self.can,
                decoders: &mut self.decoders,
                input: &mut self.input,
                theme: &theme,
                gpu: self.gpu,
                action: None,
            };
            DockArea::new(&mut self.dock)
                .style(style)
                .show_close_buttons(false)
                .show_leaf_close_all_buttons(false)
                .show_leaf_collapse_buttons(false)
                .show_inside(ui, &mut tabs);
            action = tabs.action;
        });
        match action {
            None => {}
            Some(panels::Action::Network(source)) => self.overlay = Overlay::Wifi(Wifi::new(source)),
            Some(panels::Action::Arrange { source, at }) => {
                match &self.engine {
                    Some(e) => e.arrange(source, at),
                    None => shared.write().unwrap().apply(&Record::Arrange { src: source as u8, at: at.map(|a| a as u8) }),
                }
                ctx.request_repaint();
            }
        }

        titlebar::edges(&ctx);

        match &mut self.overlay {
            Overlay::None => {}
            Overlay::Connect => {
                if let Some(done) = self.connect.dialog(&ctx, &theme) {
                    self.overlay = Overlay::None;
                    self.connect.plugins.close();
                    match done {
                        Some(Choice::Connect(u)) => attach = Some(u),
                        Some(Choice::Run(c)) => run = Some(c),
                        None => {}
                    }
                }
            }
            Overlay::Wifi(w) => {
                let s = shared.read().unwrap();
                if let Some(e) = &self.engine
                    && let Some(done) = w.show(&ctx, &theme, &s, e)
                {
                    if let wifi::Done::Switch(source, uri) = done {
                        e.disconnect(source);
                        attach = Some(uri);
                    }
                    self.overlay = Overlay::None;
                }
            }
            Overlay::Flash(f) => {
                if let Some(done) = f.show(&ctx, &theme, &shared.read().unwrap(), self.engine.as_ref()) {
                    self.overlay = Overlay::None;
                    attach = done.or(attach);
                }
            }
            Overlay::Palette(p) => {
                if let Some(done) = p.show(&ctx, &theme) {
                    self.overlay = Overlay::None;
                    run = done.or(run);
                }
            }
        }
        if let Some(u) = attach {
            self.attach(&u);
        }
        if let Some(c) = run {
            self.run(&ctx, c);
        }

        if let Some((text, error, until)) = &self.toast {
            if now > *until {
                self.toast = None;
            } else {
                let color = if *error { theme.error } else { theme.text };
                egui::Area::new(egui::Id::unique("toast"))
                    .anchor(egui::Align2::CENTER_BOTTOM, vec2(0.0, -22.0))
                    .order(egui::Order::Foreground)
                    .show(&ctx, |ui| {
                        Frame::popup(ui.style()).fill(theme.raised).inner_margin(Margin::symmetric(14, 9)).show(ui, |ui| {
                            ui.set_max_width(560.0);
                            ui.label(RichText::new(text).color(color));
                        });
                    });
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
        }
    }
}
