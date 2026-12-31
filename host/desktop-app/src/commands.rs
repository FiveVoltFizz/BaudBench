//! Everything the app can do, in one table. Buttons, shortcuts and the palette all
//! go through [`Command`], so they can never drift apart.

use bbench_ingest::sim::SCENARIOS;
use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, Align2, Key, Modifiers, Sense, vec2};
use egui_phosphor::regular as icon;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Command {
    Connect,
    Flash,
    Open,
    Save,
    Close,
    PlayPause,
    Fit,
    ZoomIn,
    ZoomOut,
    ZoomToCursors,
    NextIncident,
    PreviousIncident,
    NextEdge,
    PreviousEdge,
    ClearCursors,
    Marker,
    RailScale,
    Decode,
    Theme,
    FullScreen,
    Panels,
    ResetLayout,
    Palette,
    Simulate(usize),
}

const NONE: Modifiers = Modifiers::NONE;
const CMD: Modifiers = Modifiers::COMMAND;
/// What each system uses. On macOS, F11 shows the desktop.
const FULL_SCREEN: (Modifiers, Key) =
    if cfg!(target_os = "macos") { (Modifiers { ctrl: true, ..Modifiers::COMMAND }, Key::F) } else { (NONE, Key::F11) };

/// Command, icon, label, shortcut.
pub const TABLE: &[(Command, &str, &str, Option<(Modifiers, Key)>)] = &[
    (Command::Connect, icon::PLUGS_CONNECTED, "Connect a serial port or probe", Some((CMD, Key::N))),
    (Command::Flash, icon::LIGHTNING, "Set up a board as a probe", None),
    (Command::Open, icon::FOLDER_OPEN, "Open a recording", Some((CMD, Key::O))),
    (Command::Save, icon::FLOPPY_DISK, "Save the session", Some((CMD, Key::S))),
    (Command::Close, icon::X, "Close the session", Some((CMD, Key::W))),
    (Command::PlayPause, icon::PLAY_PAUSE, "Play or pause the live view", Some((NONE, Key::Space))),
    (Command::Fit, icon::ARROWS_OUT_LINE_HORIZONTAL, "Show the whole session", Some((NONE, Key::F))),
    (Command::ZoomIn, icon::MAGNIFYING_GLASS_PLUS, "Zoom in", Some((NONE, Key::Equals))),
    (Command::ZoomOut, icon::MAGNIFYING_GLASS_MINUS, "Zoom out", Some((NONE, Key::Minus))),
    (Command::ZoomToCursors, icon::BRACKETS_SQUARE, "Zoom to cursors A and B", Some((NONE, Key::Z))),
    (Command::NextIncident, icon::CARET_RIGHT, "Next incident", Some((NONE, Key::N))),
    (Command::PreviousIncident, icon::CARET_LEFT, "Previous incident", Some((NONE, Key::P))),
    (Command::NextEdge, icon::ARROW_LINE_RIGHT, "Move cursor A to the next edge", Some((NONE, Key::CloseBracket))),
    (Command::PreviousEdge, icon::ARROW_LINE_LEFT, "Move cursor A to the previous edge", Some((NONE, Key::OpenBracket))),
    (Command::ClearCursors, icon::ERASER, "Clear cursors", Some((NONE, Key::Escape))),
    (Command::Marker, icon::FLAG, "Drop a marker now", Some((NONE, Key::M))),
    (Command::RailScale, icon::ARROWS_VERTICAL, "Rails: from zero or fit to view", Some((NONE, Key::Y))),
    (Command::Decode, icon::BINARY, "Decode SPI, I²C, UART or Ethernet", Some((NONE, Key::D))),
    (Command::Theme, icon::CIRCLE_HALF, "Switch between dark and light", None),
    (Command::FullScreen, icon::CORNERS_OUT, "Enter or leave full screen", Some(FULL_SCREEN)),
    (Command::Panels, icon::SQUARE_SPLIT_VERTICAL, "Serial console: show or hide the timeline and panels", Some((NONE, Key::T))),
    (Command::ResetLayout, icon::LAYOUT, "Reset the panel layout", None),
    (Command::Palette, icon::COMMAND, "Find a command", Some((CMD, Key::K))),
];

/// Commands that act on the timeline, which a console-only session does not show.
pub fn needs_timeline(c: Command) -> bool {
    use Command::*;
    matches!(c, Fit | ZoomIn | ZoomOut | ZoomToCursors | NextEdge | PreviousEdge | RailScale | Decode)
}

pub fn icon_of(c: Command) -> &'static str {
    TABLE.iter().find(|t| t.0 == c).map_or(icon::CIRCUITRY, |t| t.1)
}

pub fn shortcut(ctx: &egui::Context, c: Command) -> Option<String> {
    TABLE.iter().find(|t| t.0 == c)?.3.map(|(m, k)| ctx.format_shortcut(&egui::KeyboardShortcut::new(m, k)))
}

pub fn from_keyboard(ctx: &egui::Context) -> Option<Command> {
    let typing = ctx.egui_wants_keyboard_input();
    TABLE
        .iter()
        .filter(|t| !typing || t.3.is_some_and(|s| s.0 != NONE))
        .find(|t| t.3.is_some_and(|(m, k)| ctx.input_mut(|i| i.consume_key(m, k))))
        .map(|t| t.0)
}

#[derive(Default)]
pub struct Palette {
    query: String,
    at: usize,
}

impl Palette {
    /// `Some(None)` closes, `Some(Some(c))` closes and runs.
    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme) -> Option<Option<Command>> {
        let mut result = None;
        let (up, down, enter) =
            ctx.input_mut(|i| (i.consume_key(NONE, Key::ArrowUp), i.consume_key(NONE, Key::ArrowDown), i.consume_key(NONE, Key::Enter)));
        let sims = SCENARIOS.iter().enumerate().map(|(i, s)| (Command::Simulate(i), icon::CIRCUITRY, format!("Simulate: {}", s.title)));
        let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(str::to_owned).collect();
        let hits: Vec<_> = TABLE
            .iter()
            .filter(|t| t.0 != Command::Palette)
            .map(|t| (t.0, t.1, t.2.to_owned()))
            .chain(sims)
            .filter(|h| words.iter().all(|w| h.2.to_lowercase().contains(w)))
            .collect();
        self.at = (self.at + down as usize).saturating_sub(up as usize).min(hits.len().saturating_sub(1));
        let modal = egui::Modal::new(egui::Id::unique("palette")).show(ctx, |ui| {
            ui.set_width(460.0);
            let edit = egui::TextEdit::singleline(&mut self.query)
                .hint_text("Find a command")
                .font(sans(16.0))
                .desired_width(f32::INFINITY)
                .margin(vec2(10.0, 8.0));
            let r = ui.add(edit);
            r.request_focus();
            if r.changed() {
                self.at = 0;
            }
            ui.add_space(4.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            egui::ScrollArea::vertical().max_height(340.0).show(ui, |ui| {
                for (i, (c, glyph, label)) in hits.iter().enumerate() {
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click());
                    if resp.hovered() && ui.input(|i| i.pointer.is_moving()) {
                        self.at = i;
                    }
                    if self.at == i {
                        ui.painter().rect_filled(r, 6.0, theme.raised);
                        if up || down {
                            resp.scroll_to_me(None);
                        }
                    }
                    let p = ui.painter();
                    p.text(
                        r.left_center() + vec2(18.0, 0.0),
                        Align2::CENTER_CENTER,
                        glyph,
                        sans(16.0),
                        if self.at == i { theme.gold } else { theme.muted },
                    );
                    p.text(r.left_center() + vec2(38.0, 0.0), Align2::LEFT_CENTER, label, sans(13.5), theme.text);
                    if let Some(s) = shortcut(ui.ctx(), *c) {
                        p.text(r.right_center() - vec2(10.0, 0.0), Align2::RIGHT_CENTER, s, mono(12.0), theme.muted);
                    }
                    if resp.clicked() || (enter && self.at == i) {
                        result = Some(Some(*c));
                    }
                }
                if hits.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new("No command matches").color(theme.muted));
                }
            });
        });
        if modal.should_close() {
            result = Some(None);
        }
        result
    }
}
