//! Turn a microcontroller board into a probe, without any other tool.

use bbench_flash::{Board, Firmware, Place, Step};
use bbench_ingest::{Engine, Session, link::Uri};
use bbench_timeline::{Theme, theme::*};
use eframe::egui::{self, RichText, Ui};
use egui_phosphor::regular as icon;
use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
    time::Duration,
};

use crate::start::primary;

enum Message {
    At(Step),
    Done(Result<Option<String>, String>),
}

enum Stage {
    Choose,
    Confirm {
        board: Board,
        file: Option<PathBuf>,
    },
    Working {
        board: Board,
        step: Step,
        news: Receiver<Message>,
    },
    /// The address of the new probe, if it showed up.
    Ready(Board, Option<String>),
    Failed(Board, String),
}

pub struct Flasher {
    stage: Stage,
    boards: Option<Vec<Board>>,
    /// Looking takes a moment when a network drive is slow to answer.
    search: Option<Receiver<Vec<Board>>>,
    searched: f64,
    error: Option<String>,
}
impl Default for Flasher {
    fn default() -> Self {
        Self { stage: Stage::Choose, boards: None, search: None, searched: f64::MIN, error: None }
    }
}

fn place(b: &Board) -> String {
    match &b.place {
        Place::Drive(d) => d.display().to_string(),
        Place::Port { path, .. } => path.clone(),
    }
}

fn load(f: Firmware, file: Option<&PathBuf>) -> Result<Vec<u8>, String> {
    let Some(p) = file else { return f.load() };
    let image = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    f.check(&image).map(|()| image)
}

impl Flasher {
    /// `Some(None)` closes, `Some(Some(address))` closes and connects.
    pub fn show(&mut self, ctx: &egui::Context, theme: &Theme, s: &Session, e: Option<&Engine>) -> Option<Option<String>> {
        self.listen(ctx);
        let mut out = None;
        let frame = egui::Frame::popup(&ctx.global_style()).inner_margin(20);
        let modal = egui::Modal::new(egui::Id::unique("flash")).frame(frame).show(ctx, |ui| {
            ui.set_width(500.0);
            let mut next = None;
            match &mut self.stage {
                Stage::Choose => next = choose(ui, theme, self.boards.as_deref(), &mut out),
                Stage::Confirm { board, file } => next = confirm(ui, theme, board, file, &mut self.error, s, e),
                Stage::Working { board, step, .. } => working(ui, theme, board, *step),
                Stage::Ready(board, uri) => next = ready(ui, theme, board, uri, &mut out),
                Stage::Failed(board, why) => next = failed(ui, theme, board, why, &mut out),
            }
            if let Some(n) = next {
                self.stage = n;
                self.error = None;
            }
        });
        // Half a program does not start, so finish what was begun.
        if modal.should_close() && !matches!(self.stage, Stage::Working { .. }) {
            out = Some(None);
        }
        out
    }

    fn listen(&mut self, ctx: &egui::Context) {
        if let Stage::Working { board, step, news } = &mut self.stage {
            loop {
                match news.try_recv() {
                    Ok(Message::At(s)) => *step = s,
                    Ok(Message::Done(r)) => {
                        let board = board.clone();
                        self.stage = match r {
                            Ok(uri) => Stage::Ready(board, uri),
                            Err(why) => Stage::Failed(board, why),
                        };
                        break;
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.stage = Stage::Failed(board.clone(), "BaudBench stopped by mistake. Please report this.".into());
                        break;
                    }
                }
            }
            return ctx.request_repaint_after(Duration::from_millis(60));
        }
        if !matches!(self.stage, Stage::Choose) {
            return;
        }
        if let Some(Ok(found)) = self.search.as_ref().map(|r| r.try_recv()) {
            (self.boards, self.search) = (Some(found), None);
        }
        let now = ctx.input(|i| i.time);
        if self.search.is_none() && now - self.searched > 1.0 {
            let (tx, rx) = mpsc::channel();
            (self.search, self.searched) = (Some(rx), now);
            std::thread::spawn(move || tx.send(bbench_flash::find()));
        }
        ctx.request_repaint_after(Duration::from_millis(200));
    }
}

fn small(theme: &Theme, t: &str) -> RichText {
    RichText::new(t).font(sans(12.5)).color(theme.muted)
}

fn choose(ui: &mut Ui, theme: &Theme, boards: Option<&[Board]>, out: &mut Option<Option<String>>) -> Option<Stage> {
    let mut next = None;
    ui.heading("Set up a board as a probe");
    ui.label(small(theme, "BaudBench puts its firmware on the board. Nothing else needs to be installed."));
    ui.add_space(12.0);
    let row = |ui: &mut Ui, b: &Board| {
        let mut picked = false;
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.set_width(ui.available_width() - 120.0);
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.add(egui::Label::new(RichText::new(&b.label).color(theme.text)).truncate());
                ui.add(egui::Label::new(RichText::new(place(b)).font(mono(11.0)).color(theme.muted)).truncate());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                picked = if b.certain { primary(ui, theme, "Set up").clicked() } else { ui.button("Set up").clicked() };
            });
        });
        picked.then(|| Stage::Confirm { board: b.clone(), file: None })
    };
    let all = boards.unwrap_or_default();
    let (sure, maybe) = all.split_at(all.partition_point(|b| b.certain));
    egui::ScrollArea::vertical().max_height((ui.ctx().content_rect().height() - 380.0).clamp(120.0, 340.0)).show(ui, |ui| {
        if all.is_empty() {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(RichText::new("Waiting for a board. It appears here when you plug it in.").color(theme.muted));
            });
        }
        for b in sure {
            next = next.take().or(row(ui, b));
        }
        if !maybe.is_empty() {
            if !sure.is_empty() {
                ui.add_space(8.0);
            }
            ui.label(small(theme, "Could be an ESP32-S3. The chip is checked before anything changes."));
            ui.add_space(2.0);
        }
        for b in maybe {
            next = next.take().or(row(ui, b));
        }
    });
    ui.add_space(8.0);
    ui.separator();
    ui.add_space(6.0);
    for (name, how) in [
        ("Raspberry Pi Pico, Pico 2 and other RP2040 or RP2350", "Hold BOOTSEL while you plug it in, then let go."),
        ("ESP32-S3", "Plug it in. If it has two connectors, use the one labelled USB."),
    ] {
        ui.label(RichText::new(name).font(bold(13.5)));
        ui.label(small(theme, how));
        ui.add_space(6.0);
    }
    ui.label(small(theme, "The same steps update a board that is a probe already."));
    ui.add_space(6.0);
    if ui.button("Close").clicked() {
        *out = Some(None);
    }
    next
}

fn confirm(
    ui: &mut Ui,
    theme: &Theme,
    board: &Board,
    file: &mut Option<PathBuf>,
    error: &mut Option<String>,
    s: &Session,
    e: Option<&Engine>,
) -> Option<Stage> {
    let mut next = None;
    ui.heading("Replace the program on this board?");
    ui.add_space(8.0);
    egui::Grid::new("board").num_columns(2).spacing([16.0, 6.0]).show(ui, |ui| {
        let mut line = |name: &str, value: &str| {
            ui.label(small(theme, name));
            ui.add(egui::Label::new(value).truncate());
            ui.end_row();
        };
        line("Board", &board.label);
        line("At", &place(board));
        match file {
            Some(f) => line("Firmware", &f.file_name().unwrap_or_default().to_string_lossy()),
            None => line("Firmware", &format!("BaudBench probe {} for {}", env!("CARGO_PKG_VERSION"), board.firmware.chip())),
        }
    });
    ui.add_space(8.0);
    ui.label(RichText::new("The program on it now is erased, and BaudBench cannot bring it back.").color(theme.warning));
    if !board.certain {
        ui.label(small(theme, "If the chip turns out not to be an ESP32-S3, nothing is changed."));
    }
    if let Some(e) = error {
        ui.add_space(4.0);
        ui.colored_label(theme.error, &*e);
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if primary(ui, theme, &format!("{}  Erase and set up", icon::LIGHTNING)).clicked() {
            match load(board.firmware, file.as_ref()) {
                Ok(image) => {
                    release(board, s, e);
                    next = Some(start(ui.ctx(), board.clone(), image));
                }
                Err(e) => *error = Some(e),
            }
        }
        if ui.button("Back").clicked() {
            next = Some(Stage::Choose);
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let r = ui.button("Use another file…").on_hover_text("For firmware you have changed, such as other pins or names");
            if r.clicked() {
                let kind = if matches!(board.place, Place::Drive(_)) { "uf2" } else { "bin" };
                if let Some(p) = rfd::FileDialog::new().add_filter("Firmware", &[kind]).pick_file() {
                    *error = load(board.firmware, Some(&p)).err();
                    if error.is_none() {
                        *file = Some(p);
                    }
                }
            }
        });
    });
    next
}

/// Only one program, or part of one, can use a port.
fn release(board: &Board, s: &Session, e: Option<&Engine>) {
    if let (Some(e), Place::Port { path, .. }) = (e, &board.place) {
        for (i, src) in s.sources.iter().enumerate() {
            if Uri::parse(&src.uri).is_ok_and(|u| u.target == *path) {
                e.disconnect(i);
            }
        }
    }
}

fn start(ctx: &egui::Context, board: Board, image: Vec<u8>) -> Stage {
    let (tx, news) = mpsc::channel();
    let (b, ctx) = (board.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = bbench_flash::flash(&b, &image, |s| drop(tx.send(Message::At(s))));
        let _ = tx.send(Message::Done(r));
        ctx.request_repaint();
    });
    Stage::Working { board, step: Step::Connecting, news }
}

fn working(ui: &mut Ui, theme: &Theme, board: &Board, step: Step) {
    ui.heading(format!("Setting up the {}", board.firmware.chip()));
    ui.add_space(10.0);
    let (text, part) = match step {
        Step::Connecting => ("Reaching the chip…", None),
        Step::Erasing => ("Erasing…", None),
        Step::Writing(p) => ("Writing the firmware…", Some(p)),
        Step::Checking => ("Checking what was written…", None),
        Step::Restarting => ("Starting the probe…", None),
    };
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(text);
    });
    ui.add_space(6.0);
    let bar = egui::ProgressBar::new(part.unwrap_or(if matches!(step, Step::Checking | Step::Restarting) { 1.0 } else { 0.0 }));
    ui.add(bar.fill(theme.text).desired_height(6.0));
    ui.add_space(8.0);
    ui.label(small(theme, "Keep the board plugged in."));
}

fn ready(ui: &mut Ui, theme: &Theme, board: &Board, uri: &Option<String>, out: &mut Option<Option<String>>) -> Option<Stage> {
    ui.heading(if uri.is_some() { "The board is a probe now" } else { "The firmware was sent" });
    ui.add_space(6.0);
    let how = match (uri, &board.place) {
        (Some(_), _) => "Connect to it to see its console, logic and power lanes. Unplug it before you wire it to anything.",
        (None, Place::Drive(_)) => "The board has not shown up as a probe yet. Unplug it and plug it in again, without holding a button.",
        (None, _) => "The board has not shown up again yet. Press its RESET button, or unplug it and plug it in again.",
    };
    ui.label(how);
    ui.add_space(4.0);
    ui.label(small(theme, "Its inputs take 3.3 V at most."));
    ui.add_space(10.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if let Some(u) = uri
            && primary(ui, theme, &format!("{}  Connect", icon::PLUGS_CONNECTED)).clicked()
        {
            *out = Some(Some(u.clone()));
        }
        if ui.button("Set up another").clicked() {
            next = Some(Stage::Choose);
        }
        if ui.button("Close").clicked() {
            *out = Some(None);
        }
    });
    next
}

fn failed(ui: &mut Ui, theme: &Theme, board: &Board, why: &str, out: &mut Option<Option<String>>) -> Option<Stage> {
    ui.heading("That did not work");
    ui.add_space(6.0);
    ui.colored_label(theme.error, why);
    ui.add_space(4.0);
    ui.label(small(theme, "The board can always be set up again: its boot code cannot be erased."));
    ui.add_space(10.0);
    let mut next = None;
    ui.horizontal(|ui| {
        if primary(ui, theme, "Try again").clicked() {
            // A Pico in boot mode may be gone, so start from what is there. A port is still the same.
            next = Some(match board.place {
                Place::Drive(_) => Stage::Choose,
                Place::Port { .. } => Stage::Confirm { board: board.clone(), file: None },
            });
        }
        if ui.button("Close").clicked() {
            *out = Some(None);
        }
    });
    next
}
