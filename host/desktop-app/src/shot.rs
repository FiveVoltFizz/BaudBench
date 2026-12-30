//! Command line, including the scripted single-frame mode used for documentation
//! images and for reviewing UI changes without touching the mouse.

use bbench_ingest::Ns;
use eframe::egui;
use std::path::PathBuf;

/// Frames before the first click, and from one click to the next.
pub const FIRST_CLICK: usize = 10;
pub const PER_CLICK: usize = 12;

#[derive(Clone, Debug)]
pub struct Options {
    pub inputs: Vec<String>,
    pub light: bool,
    pub size: [f32; 2],
    pub shot: Option<PathBuf>,
    /// 1-based incident to focus.
    pub incident: Option<usize>,
    pub range: Option<(f64, f64)>,
    pub cursors: Option<(Ns, Ns)>,
    pub open: Option<String>,
    /// Where the pointer rests, in points.
    pub pointer: Option<(f64, f64)>,
    /// Places to click first, one after the other. The same place twice in a row is a double click.
    pub clicks: Vec<(f64, f64)>,
    /// Let live sources run this long before the shot.
    pub wait: f64,
}

impl Options {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        let mut o = Self {
            inputs: vec![],
            light: false,
            size: [1440.0, 900.0],
            shot: None,
            incident: None,
            range: None,
            cursors: None,
            open: None,
            pointer: None,
            clicks: vec![],
            wait: 0.0,
        };
        let mut it = args;
        while let Some(a) = it.next() {
            let mut value = || it.next().ok_or(format!("{a} needs a value"));
            let pair = |v: String, sep: char| -> Result<(f64, f64), String> {
                let bad = || format!("{v:?} is not two numbers separated by {sep:?}");
                let (x, y) = v.split_once(sep).ok_or_else(bad)?;
                Ok((x.parse().map_err(|_| bad())?, y.parse().map_err(|_| bad())?))
            };
            match a.as_str() {
                "--light" => o.light = true,
                "--shot" => o.shot = Some(value()?.into()),
                "--size" => o.size = pair(value()?, 'x').map(|p| [p.0 as f32, p.1 as f32])?,
                "--incident" => o.incident = Some(value()?.parse().map_err(|_| "--incident needs a number")?),
                "--range" => o.range = Some(pair(value()?, ',')?),
                "--cursors" => o.cursors = Some(pair(value()?, ',').map(|p| ((p.0 * 1e9) as Ns, (p.1 * 1e9) as Ns))?),
                "--pointer" => o.pointer = Some(pair(value()?, ',')?),
                "--click" => o.clicks.push(pair(value()?, ',')?),
                "--open" => o.open = Some(value()?),
                "--wait" => o.wait = value()?.parse().map_err(|_| "--wait needs seconds")?,
                "-h" | "--help" => return Err("BaudBench".into()),
                _ if a.starts_with("--") => return Err(format!("unknown option {a}")),
                _ => o.inputs.push(a),
            }
        }
        Ok(o)
    }
}

/// Ask for the next frame as a PNG, then close the window.
pub fn capture(ctx: &egui::Context, path: PathBuf) {
    let c = ctx.clone();
    ctx.request_screenshot(move |img| {
        let bytes: Vec<u8> = img.pixels().iter().flat_map(|p| [p.r(), p.g(), p.b(), 255]).collect();
        let [w, h] = img.resolution();
        match image::save_buffer(&path, &bytes, w as u32, h as u32, image::ColorType::Rgba8) {
            Ok(()) => println!("{}", path.display()),
            Err(e) => eprintln!("could not write {}: {e}", path.display()),
        }
        c.send_viewport_cmd(egui::ViewportCommand::Close);
        c.request_repaint();
    });
}
