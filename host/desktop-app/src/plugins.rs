//! Hardware that BaudBench learns about from plugins: a list, and for the chosen one
//! a form made from its `plugin.json`.

use bbench_ingest::plugin::{self, Device, Found, Plugin};
use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, RichText, Ui, vec2};
use egui_phosphor::regular as icon;
use std::{collections::HashMap, io, sync::mpsc};

use crate::start::primary;

#[derive(Default)]
pub struct Plugins {
    found: Found,
    /// Scheme of the open form. The list may change under it.
    open: Option<String>,
    target: String,
    values: HashMap<String, String>,
    search: Search,
}
#[derive(Default)]
enum Search {
    #[default]
    Idle,
    Running(mpsc::Receiver<io::Result<Vec<Device>>>),
    Done(Vec<Device>),
    Failed(String),
}

impl Plugins {
    /// Plugins come and go while someone writes one.
    pub fn refresh(&mut self) {
        self.found = plugin::installed();
    }

    pub fn pick(&mut self, scheme: &str) {
        let Some(p) = self.found.plugins.iter().find(|p| p.manifest.scheme == scheme) else { return };
        self.open = Some(scheme.to_owned());
        self.target = p.manifest.target.as_ref().map(|t| t.default.clone()).unwrap_or_default();
        self.values = p.manifest.options.iter().map(|o| (o.key.clone(), o.default.clone())).collect();
        self.search = Search::Idle;
    }
    pub fn close(&mut self) {
        self.open = None;
    }
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn list(&mut self, ui: &mut Ui, theme: &Theme) {
        let mut pick = None;
        for p in &self.found.plugins {
            let m = &p.manifest;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width() - 80.0);
                    ui.spacing_mut().item_spacing.y = 1.0;
                    ui.add(egui::Label::new(RichText::new(&m.name).color(theme.text)).truncate());
                    if !m.about.is_empty() {
                        ui.add(egui::Label::new(RichText::new(&m.about).font(sans(12.0)).color(theme.muted)).truncate());
                    }
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.button("Set up").clicked() {
                        pick = Some(m.scheme.clone());
                    }
                });
            });
        }
        for p in &self.found.problems {
            let folder = p.path.parent().and_then(|d| d.file_name()).unwrap_or_default().to_string_lossy().into_owned();
            let text = format!("{}  {folder} is not usable: {}", icon::WARNING, p.text);
            ui.add(egui::Label::new(RichText::new(text).font(sans(12.0)).color(theme.warning)).wrap())
                .on_hover_text(p.path.display().to_string());
        }
        ui.add_space(4.0);
        if let Some(dir) = plugin::user_folder()
            && ui
                .add(egui::Button::new(RichText::new(format!("{}  Open the plugin folder", icon::FOLDER_OPEN)).size(12.0)))
                .on_hover_text(format!("Add support for your own hardware: docs/plugins.md\n{}", dir.display()))
                .clicked()
        {
            reveal(&dir);
        }
        if let Some(s) = pick {
            self.pick(&s);
        }
    }

    /// Returns the address to connect to.
    pub fn form(&mut self, ui: &mut Ui, theme: &Theme) -> Option<String> {
        let p = self.open.as_ref().and_then(|s| self.found.plugins.iter().find(|p| p.manifest.scheme == *s)).cloned();
        let Some(p) = p else {
            self.open = None;
            return None;
        };
        let m = &p.manifest;
        ui.heading(&m.name);
        if !m.about.is_empty() {
            ui.label(RichText::new(&m.about).color(theme.muted));
            ui.add_space(6.0);
        }
        let mut enter = false;
        let mut field = |ui: &mut Ui, id: &str, value: &mut String, hint: &str| {
            let edit =
                egui::TextEdit::singleline(value).id_salt(id).hint_text(hint).desired_width(ui.available_width()).margin(vec2(8.0, 5.0));
            let r = ui.add(edit);
            enter |= r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        };
        let label = |ui: &mut Ui, text: &str, help: &str| {
            let (r, resp) = ui.allocate_exact_size(vec2(150.0, 28.0), egui::Sense::hover());
            ui.painter().text(r.left_center(), egui::Align2::LEFT_CENTER, text, sans(13.0), theme.text);
            if !help.is_empty() {
                resp.on_hover_text(help);
            }
        };
        if let Some(t) = &m.target {
            ui.horizontal(|ui| {
                label(ui, &t.label, "");
                field(ui, "target", &mut self.target, &t.example);
            });
        }
        for o in &m.options {
            ui.horizontal(|ui| {
                label(ui, &o.label, &o.help);
                let v = self.values.entry(o.key.clone()).or_insert_with(|| o.default.clone());
                if o.choices.is_empty() {
                    field(ui, &o.key, v, "");
                } else {
                    egui::ComboBox::from_id_salt(&o.key).selected_text(v.as_str()).show_ui(ui, |ui| {
                        o.choices.iter().for_each(|c| {
                            ui.selectable_value(v, c.clone(), c);
                        });
                    });
                }
            });
        }
        if m.scan {
            self.searching(ui, theme, &p);
        }
        ui.add_space(10.0);
        let uri = m.uri(&self.target, m.options.iter().filter_map(|o| Some((o.key.as_str(), self.values.get(&o.key)?.as_str()))));
        let missing = m.target.as_ref().filter(|t| !t.example.is_empty() && self.target.trim().is_empty());
        let go = ui.add_enabled_ui(missing.is_none(), |ui| primary(ui, theme, "Connect").clicked()).inner;
        // What bbench and the command line of this app take.
        ui.add_space(4.0);
        ui.add(egui::Label::new(RichText::new(&uri).font(mono(11.0)).color(theme.muted)).truncate().selectable(true));
        ((go || enter) && missing.is_none()).then_some(uri)
    }

    fn searching(&mut self, ui: &mut Ui, theme: &Theme, p: &Plugin) {
        if let Search::Running(rx) = &self.search {
            match rx.try_recv() {
                Ok(Ok(v)) => self.search = Search::Done(v),
                Ok(Err(e)) => self.search = Search::Failed(e.to_string()),
                Err(mpsc::TryRecvError::Disconnected) => self.search = Search::Failed("the search stopped".into()),
                Err(mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let running = matches!(self.search, Search::Running(_));
            if ui.add_enabled(!running, egui::Button::new(format!("{}  Find devices", icon::MAGNIFYING_GLASS))).clicked() {
                let (tx, rx) = mpsc::channel();
                let p = p.clone();
                std::thread::spawn(move || tx.send(p.scan()));
                self.search = Search::Running(rx);
            }
            match &self.search {
                Search::Running(_) => {
                    ui.spinner();
                }
                Search::Done(v) if v.is_empty() => {
                    ui.label(RichText::new("Nothing found").color(theme.muted));
                }
                _ => {}
            }
        });
        match &self.search {
            Search::Failed(e) => {
                ui.colored_label(theme.error, e);
            }
            Search::Done(v) => {
                for d in v {
                    let text = if d.label.is_empty() { &d.target } else { &d.label };
                    if ui.selectable_label(self.target == d.target, text).on_hover_text(&d.target).clicked() {
                        self.target = d.target.clone();
                    }
                }
            }
            _ => {}
        }
    }
}

/// Show a folder in the system's file manager, creating it first.
fn reveal(dir: &std::path::Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    if std::fs::create_dir_all(dir).is_ok() {
        let _ = std::process::Command::new(program).arg(dir).spawn();
    }
}
