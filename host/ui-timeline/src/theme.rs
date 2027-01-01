//! Black and gold. The dark ground is close to black and a neutral gray, so that
//! color belongs to the signals. The single accent is gold plating, and traces
//! follow bench convention: warm for power, cool for logic, plain for text.

use bbench_ingest::store::Severity;
use egui::{Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin, Stroke, TextStyle, Visuals};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub struct Theme {
    pub dark: bool,
    /// Timeline ground, the deepest layer.
    pub mask: Color32,
    pub panel: Color32,
    pub raised: Color32,
    pub line: Color32,
    pub grid: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub faint: Color32,
    pub gold: Color32,
    /// Second cursor.
    pub tin: Color32,
    pub ok: Color32,
    pub warning: Color32,
    pub error: Color32,
    pub critical: Color32,
    rails: [Color32; 6],
    logic: [Color32; 4],
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

/// How much of the ink covers a button under the pointer, and while it is held down.
const HOVERED: f32 = 0.14;
const PRESSED: f32 = 0.24;

impl Theme {
    pub fn dark() -> Self {
        Self {
            dark: true,
            mask: rgb(0x070707),
            panel: rgb(0x0E0E0E),
            raised: rgb(0x1E1E1E),
            line: rgb(0x2F2F2F),
            grid: rgb(0x151515),
            text: rgb(0xF4F4F4),
            muted: rgb(0xAAAAAA),
            faint: rgb(0x818181),
            gold: rgb(0xF2C66D),
            tin: rgb(0x9FD8F2),
            ok: rgb(0x6FD9A0),
            warning: rgb(0xFFA94D),
            error: rgb(0xFF6470),
            critical: rgb(0xFF4B93),
            rails: [0xFF7F6B, 0xFFB45C, 0xE8E070, 0xF59AC2, 0xD6A17A, 0xFFD9A8].map(rgb),
            logic: [0x62D0F5, 0xA59BFF, 0x5FE0C6, 0x86B6FF].map(rgb),
        }
    }

    pub fn light() -> Self {
        Self {
            dark: false,
            mask: rgb(0xFCFBFE),
            panel: rgb(0xF1EEF5),
            raised: rgb(0xE3DEEA),
            line: rgb(0xCFC7DA),
            grid: rgb(0xECE8F1),
            text: rgb(0x1C1624),
            muted: rgb(0x5D5369),
            faint: rgb(0x83798F),
            gold: rgb(0x96650A),
            tin: rgb(0x1F7396),
            ok: rgb(0x12804A),
            warning: rgb(0xAD5A00),
            error: rgb(0xC8203A),
            critical: rgb(0xBF1064),
            rails: [0xC93D26, 0xB86A00, 0x807600, 0xB23A78, 0x8A5428, 0x9A6B20].map(rgb),
            logic: [0x0B76A0, 0x5A4BD0, 0x08806A, 0x2B62BE].map(rgb),
        }
    }

    pub fn rail(&self, i: usize) -> Color32 {
        self.rails[i % self.rails.len()]
    }
    /// Logic traces are coloured by probe, so it is clear who saw an edge.
    pub fn probe(&self, source: usize) -> Color32 {
        self.logic[source % self.logic.len()]
    }
    /// Every CAN identifier keeps its color. Red stays reserved for errors.
    pub fn can_id(&self, id: u32) -> Color32 {
        let (l, r) = (&self.logic, &self.rails);
        let all = [l[0], r[1], l[2], r[3], l[1], r[2], l[3], r[5], self.ok];
        all[(id.wrapping_mul(0x9E37_79B9) >> 16) as usize % all.len()]
    }
    /// Around the pause button. Brighter than `warning`, which has to be readable as text.
    pub fn pause(&self) -> Color32 {
        if self.dark { rgb(0xFF9A2E) } else { rgb(0xE06C00) }
    }
    pub fn severity(&self, s: Severity) -> Color32 {
        match s {
            Severity::Info => self.muted,
            Severity::Warning => self.warning,
            Severity::Error => self.error,
            Severity::Critical => self.critical,
        }
    }

    /// Lay a translucent tint in `ink` over a button that is hovered or pressed. Buttons without
    /// a color of their own get the same look from [`Self::apply`].
    pub fn hover(&self, ui: &egui::Ui, r: &egui::Response, ink: Color32, corner: u8) {
        if r.hovered() {
            let strength = if r.is_pointer_button_down_on() { PRESSED } else { HOVERED };
            ui.painter().rect_filled(r.rect, corner, ink.gamma_multiply(strength));
        }
    }
    /// The same for a button that is only an icon, with some room around it.
    pub fn hover_icon(&self, ui: &egui::Ui, r: &egui::Response) {
        self.hover(ui, &r.clone().with_new_rect(r.rect.expand(4.0)), self.text, 5);
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let mut v = if self.dark { Visuals::dark() } else { Visuals::light() };
        v.panel_fill = self.panel;
        v.window_fill = self.panel;
        v.window_stroke = Stroke::new(1.0, self.line);
        v.window_corner_radius = CornerRadius::same(10);
        v.menu_corner_radius = CornerRadius::same(8);
        v.extreme_bg_color = self.mask;
        v.faint_bg_color = self.grid;
        v.weak_text_color = Some(self.muted);
        v.hyperlink_color = self.gold;
        v.selection.bg_fill = self.gold.gamma_multiply(0.28);
        v.selection.stroke = Stroke::new(1.0, self.gold);
        let over = |strength| self.raised.lerp_to_gamma(self.text, strength);
        let w = &mut v.widgets;
        for (s, bg, fg) in [
            (&mut w.noninteractive, self.panel, self.text),
            (&mut w.inactive, self.raised, self.text),
            (&mut w.hovered, over(HOVERED), self.text),
            (&mut w.active, over(PRESSED), self.text),
            (&mut w.open, self.raised, self.text),
        ] {
            s.bg_fill = bg;
            s.weak_bg_fill = bg;
            s.fg_stroke = Stroke::new(1.0, fg);
            // An outline in one state only would change the size of buttons with a border of their own.
            s.bg_stroke = Stroke::NONE;
            s.corner_radius = CornerRadius::same(6);
            s.expansion = 0.0;
        }
        w.noninteractive.bg_stroke = Stroke::new(1.0, self.line);
        ctx.set_theme(if self.dark { egui::Theme::Dark } else { egui::Theme::Light });
        ctx.all_styles_mut(|s| {
            s.visuals = v.clone();
            s.animation_time = 0.14;
            s.spacing.item_spacing = egui::vec2(8.0, 6.0);
            s.spacing.button_padding = egui::vec2(10.0, 5.0);
            s.spacing.interact_size.y = 26.0;
            s.spacing.window_margin = Margin::same(18);
            s.spacing.menu_margin = Margin::same(6);
            s.text_styles = [
                (TextStyle::Small, sans(11.5)),
                (TextStyle::Body, sans(13.5)),
                (TextStyle::Button, sans(13.5)),
                (TextStyle::Heading, bold(19.0)),
                (TextStyle::Monospace, mono(12.5)),
            ]
            .into();
        });
    }
}

pub fn sans(size: f32) -> FontId {
    FontId::new(size, FontFamily::Proportional)
}
pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("bold".into()))
}
pub fn mono(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}
pub fn mono_medium(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("mono-medium".into()))
}

/// IBM Plex, plus icons as a fallback in every family.
pub fn install_fonts(ctx: &egui::Context) {
    let mut f = FontDefinitions::default();
    let mut add = |key: &str, bytes: &'static [u8], family: FontFamily| {
        f.font_data.insert(key.into(), Arc::new(FontData::from_static(bytes)));
        let rest = f.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
        let list = f.families.entry(family).or_insert(rest);
        list.insert(0, key.into());
    };
    add("plex-bold", include_bytes!("../assets/fonts/IBMPlexSans-SemiBold.ttf"), FontFamily::Name("bold".into()));
    add("plex-mono-medium", include_bytes!("../assets/fonts/IBMPlexMono-Medium.ttf"), FontFamily::Name("mono-medium".into()));
    add("plex-sans", include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf"), FontFamily::Proportional);
    add("plex-mono", include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf"), FontFamily::Monospace);
    egui_phosphor::add_to_fonts(&mut f, egui_phosphor::Variant::Regular);
    for list in f.families.values_mut() {
        if !list.iter().any(|n| n == "phosphor") {
            list.insert(1, "phosphor".into());
        }
    }
    ctx.set_fonts(f);
}
