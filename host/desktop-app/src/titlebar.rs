//! The toolbar doubles as the title bar. macOS keeps its own window buttons, which sit
//! inside the bar; elsewhere the system frame is off, and the buttons and edges are ours.

use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, Color32, CursorIcon, Id, LayerId, Order, Pos2, Rect, Sense, Shape, Stroke, Ui, ViewportCommand, pos2, vec2};
use egui::viewport::ResizeDirection;

/// Tall enough for the toolbar's buttons, and what macOS uses for a compact toolbar.
const HEIGHT: f32 = 40.0;
const MAC: bool = cfg!(target_os = "macos");
/// The red of the logo.
const RED: Color32 = Color32::from_rgb(0xFF, 0x23, 0x38);
const BUTTON: f32 = 44.0;
/// Width of our own window buttons.
pub const BUTTONS: f32 = if MAC { 0.0 } else { 3.0 * BUTTON };

pub fn viewport(b: egui::ViewportBuilder) -> egui::ViewportBuilder {
    if MAC { b.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false) } else { b.with_decorations(false) }
}

pub struct TitleBar {
    #[cfg(target_os = "macos")]
    mac: Option<mac::Window>,
}

impl TitleBar {
    pub fn new(_cc: &eframe::CreationContext<'_>) -> Self {
        Self {
            #[cfg(target_os = "macos")]
            mac: mac::Window::new(_cc),
        }
    }

    /// What the menu bar of macOS covers above the bar, the height of the bar, and the room for the window buttons at its left.
    pub fn measure(&mut self, ctx: &egui::Context) -> (f32, f32, f32) {
        #[cfg(target_os = "macos")]
        if let Some(w) = &mut self.mac {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            let (above, height, left) = w.measure(full);
            if full && (above > 0.0 || w.pointer_at_top()) {
                // The pointer is on the menu bar then, so no events come that would move ours along.
                ctx.request_repaint();
            }
            // AppKit does not know about the zoom of the interface.
            let z = ctx.zoom_factor();
            return (above / z, (height / z).max(HEIGHT), left / z);
        }
        let _ = ctx;
        (0.0, HEIGHT, 0.0)
    }
}

/// Moves the window from any part of the bar that has no control on it. Call before adding those.
pub fn drag(ui: &Ui, bar: Rect) {
    let r = ui.interact(bar, Id::unique("titlebar"), Sense::click_and_drag());
    if r.double_clicked() {
        let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
        ui.send_viewport_cmd(ViewportCommand::Maximized(!max));
    } else if r.drag_started_by(egui::PointerButton::Primary) {
        ui.send_viewport_cmd(ViewportCommand::StartDrag);
    }
}

/// The logo. Its white line needs a dark ground, so the light theme shows the whole icon.
pub fn wordmark(ui: &mut Ui, theme: &Theme, name: bool) {
    // The drawing is 100 units wide, as in `icon/full.svg`.
    let size = 24.0;
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * (size / 100.0);
    let (a, b) = if theme.dark { (0.0, 100.0) } else { (1.0, 99.0) };
    if !theme.dark {
        ui.painter().rect_filled(rect, size * 0.225, Color32::from_rgb(0x28, 0x05, 0x0A));
    }
    let curve =
        |p: [Pos2; 4]| egui::epaint::CubicBezierShape::from_points_stroke(p, false, Color32::TRANSPARENT, Stroke::NONE).flatten(Some(0.02));
    let mut rail = vec![at(a, 26.0)];
    rail.extend(curve([at(20.0, 26.0), at(34.0, 26.0), at(33.0, 44.0), at(45.0, 44.0)]));
    rail.extend(curve([at(45.0, 44.0), at(57.0, 44.0), at(56.0, 26.0), at(70.0, 26.0)]));
    rail.push(at(b, 26.0));
    let mut reset = vec![at(a, 61.0)];
    reset.extend(curve([at(51.0, 61.0), at(55.7, 61.0), at(58.0, 63.3), at(58.0, 68.0)]));
    reset.extend(curve([at(58.0, 70.0), at(58.0, 74.7), at(60.3, 77.0), at(65.0, 77.0)]));
    reset.push(at(b, 77.0));
    let width = size * 0.1;
    ui.painter().add(Shape::line(rail, Stroke::new(width, RED)));
    ui.painter().add(Shape::line(reset, Stroke::new(width, Color32::WHITE)));

    if !name {
        return;
    }
    let mut text = egui::text::LayoutJob::default();
    for (part, font) in [("Baud", sans(15.5)), ("Bench", bold(15.5))] {
        text.append(part, 0.0, egui::TextFormat::simple(font, theme.text));
    }
    ui.add(egui::Label::new(text).selectable(false).extend());
}

/// Minimize, maximize and close, from the right edge inwards. The layout runs right to left.
pub fn buttons(ui: &mut Ui, theme: &Theme) {
    if MAC {
        return;
    }
    let max = ui.input(|i| i.viewport().maximized.unwrap_or(false));
    let all = [
        ("Close", ViewportCommand::Close),
        (if max { "Restore" } else { "Maximize" }, ViewportCommand::Maximized(!max)),
        ("Minimize", ViewportCommand::Minimized(true)),
    ];
    ui.spacing_mut().item_spacing.x = 0.0;
    for (i, (name, cmd)) in all.into_iter().enumerate() {
        let (rect, r) = ui.allocate_exact_size(vec2(BUTTON, ui.max_rect().height()), Sense::click());
        r.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let hot = r.hovered() || r.has_focus();
        let ink = if hot && i == 0 { Color32::WHITE } else { theme.text };
        if hot {
            ui.painter().rect_filled(rect, 0.0, if i == 0 { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { theme.raised });
        }
        let (c, d, s) = (rect.center(), 5.0, Stroke::new(1.0, ink));
        let p = ui.painter();
        match i {
            0 => {
                p.line_segment([c + vec2(-d, -d), c + vec2(d, d)], s);
                p.line_segment([c + vec2(-d, d), c + vec2(d, -d)], s);
            }
            1 if max => {
                p.rect_stroke(Rect::from_min_max(c + vec2(-d, -d + 2.0), c + vec2(d - 2.0, d)), 1.0, s, egui::StrokeKind::Middle);
                p.line(vec![c + vec2(-d + 2.0, -d), c + vec2(d, -d), c + vec2(d, d - 2.0)], s);
            }
            1 => {
                p.rect_stroke(Rect::from_center_size(c, vec2(2.0 * d, 2.0 * d)), 1.0, s, egui::StrokeKind::Middle);
            }
            _ => {
                p.line_segment([c + vec2(-d, 0.0), c + vec2(d, 0.0)], s);
            }
        }
        if r.on_hover_text(name).clicked() {
            ui.send_viewport_cmd(cmd);
        }
    }
}

/// Without a system frame, the window is resized from a thin strip along its edges.
pub fn edges(ctx: &egui::Context) {
    let fixed = ctx.input(|i| i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen.unwrap_or(false));
    if MAC || fixed {
        return;
    }
    let w = ctx.content_rect();
    let (thin, corner) = (5.0, 12.0);
    let ui = Ui::new(
        ctx.clone(),
        Id::unique("edges"),
        egui::UiBuilder::new().layer_id(LayerId::new(Order::Foreground, Id::unique("edges"))).max_rect(w),
    );
    use ResizeDirection::*;
    let strips = [
        (North, w.left_top(), pos2(w.right(), w.top() + thin), CursorIcon::ResizeVertical),
        (South, pos2(w.left(), w.bottom() - thin), w.right_bottom(), CursorIcon::ResizeVertical),
        (West, w.left_top(), pos2(w.left() + thin, w.bottom()), CursorIcon::ResizeHorizontal),
        (East, pos2(w.right() - thin, w.top()), w.right_bottom(), CursorIcon::ResizeHorizontal),
        // The corners come last, to lie on top of the edges.
        (NorthWest, w.left_top(), w.left_top() + vec2(corner, thin), CursorIcon::ResizeNwSe),
        (NorthEast, pos2(w.right() - corner, w.top()), pos2(w.right(), w.top() + thin), CursorIcon::ResizeNeSw),
        (SouthWest, w.left_bottom() - vec2(0.0, corner), w.left_bottom() + vec2(corner, 0.0), CursorIcon::ResizeNeSw),
        (SouthEast, w.right_bottom() - vec2(corner, corner), w.right_bottom(), CursorIcon::ResizeNwSe),
    ];
    for (i, (dir, min, max, cursor)) in strips.into_iter().enumerate() {
        let r = ui.interact(Rect::from_min_max(min, max), Id::unique(("edge", i)), Sense::drag()).on_hover_and_drag_cursor(cursor);
        if r.is_pointer_button_down_on() && ctx.input(|i| i.pointer.primary_pressed()) {
            ctx.send_viewport_cmd(ViewportCommand::BeginResize(dir));
        }
    }
}

#[cfg(target_os = "macos")]
mod mac {
    use objc2::{MainThreadMarker, rc::Retained};
    use objc2_app_kit::{NSEvent, NSToolbar, NSView, NSWindow, NSWindowButton, NSWindowToolbarStyle};
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};

    pub struct Window {
        window: Retained<NSWindow>,
        toolbar: Retained<NSToolbar>,
        full: bool,
    }

    impl Window {
        pub fn new(cc: &eframe::CreationContext<'_>) -> Option<Self> {
            let RawWindowHandle::AppKit(h) = cc.window_handle().ok()?.as_raw() else { return None };
            // SAFETY: the handle holds a valid view while `cc` lives, and eframe calls this on the main thread.
            let view = unsafe { h.ns_view.cast::<NSView>().as_ref() };
            let window = view.window()?;
            // An empty toolbar makes AppKit give the title bar more height and center its buttons in it.
            let toolbar = NSToolbar::new(MainThreadMarker::new()?);
            window.setToolbarStyle(NSWindowToolbarStyle::UnifiedCompact);
            window.setToolbar(Some(&toolbar));
            Some(Self { window, toolbar, full: false })
        }

        /// Hide the title bar in full screen, and tell how much of the top of the window the menu bar covers.
        /// macOS moves the title bar to a window of its own there, which slides in below the menu bar.
        fn covered(&self, full: bool) -> f64 {
            let bar = self.window.standardWindowButton(NSWindowButton::ZoomButton).and_then(|b| unsafe { b.superview() });
            let Some((bar, over)) = bar.and_then(|b| b.window().map(|w| (b, w))) else { return 0.0 };
            let apart = over.windowNumber() != self.window.windowNumber();
            let hide = full && apart;
            if bar.isHidden() != hide {
                bar.setHidden(hide);
            }
            // The container paints the strip behind the buttons.
            if let Some(strip) = unsafe { bar.superview() }
                && strip.isHidden() != hide
            {
                strip.setHidden(hide);
            }
            if !hide {
                return 0.0;
            }
            // Clicks belong to the toolbar of the app.
            over.setIgnoresMouseEvents(true);
            if !over.isVisible() || over.alphaValue() == 0.0 {
                return 0.0;
            }
            let title = over.convertRectToScreen(bar.convertRect_toView(bar.bounds(), None));
            let frame = self.window.frame();
            (frame.origin.y + frame.size.height - title.origin.y - title.size.height).clamp(0.0, 80.0)
        }

        /// Whether the pointer is where macOS shows the menu bar.
        pub fn pointer_at_top(&self) -> bool {
            let (p, f) = (NSEvent::mouseLocation(), self.window.frame());
            (f.origin.x..f.origin.x + f.size.width).contains(&p.x) && p.y > f.origin.y + f.size.height - 8.0
        }

        /// Height of the title bar and where its buttons end, in AppKit's points.
        pub fn measure(&mut self, full: bool) -> (f32, f32, f32) {
            if self.full != full {
                self.full = full;
                // In full screen the toolbar would lie across the top of the app.
                self.toolbar.setVisible(!full);
            }
            let covered = self.covered(full);
            if full {
                return (covered as f32, 0.0, 0.0);
            }
            let height = self.window.frame().size.height - self.window.contentLayoutRect().size.height;
            let right = self.window.standardWindowButton(NSWindowButton::ZoomButton).map_or(68.0, |b| {
                let f = b.convertRect_toView(b.bounds(), None);
                f.origin.x + f.size.width
            });
            (0.0, height as f32, right as f32)
        }
    }
}
