#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod commands;
mod panels;
mod plugins;
mod serial;
mod shot;
mod start;
mod wifi;

use eframe::egui;

const USAGE: &str = "\
baudbench [recording.bbench | recording.jsonl | uri…] [options]

  uri            serial:///dev/cu.usbmodem1, tcp://host:7373, uart:///dev/ttyUSB0?baud=115200,
                 sim://brownout-bootloop, or a plugin's: sigrok://fx2lafw
  --light        start in the light theme
  --version      print the version and exit
  --shot FILE    render one frame to a PNG and exit; see docs/development.md";

fn main() -> eframe::Result {
    if std::env::args().nth(1).as_deref() == Some("--version") {
        println!("baudbench {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    let options = match shot::Options::parse(std::env::args().skip(1)) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("{e}\n\n{USAGE}");
            std::process::exit(2);
        }
    };
    let native = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("BaudBench")
            .with_app_id("org.baudbench.app")
            .with_inner_size(options.size)
            .with_min_inner_size([820.0, 520.0])
            .with_icon(icon()),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("BaudBench", native, Box::new(move |cc| Ok(Box::new(app::App::new(cc, options)))))
}

/// A rail sagging across gold on solder mask, drawn rather than shipped as a file.
fn icon() -> egui::IconData {
    const N: usize = 128;
    let mut rgba = vec![0; N * N * 4];
    let trace = |x: f32| 46.0 + 38.0 * (-((x - 64.0) / 12.0).powi(2)).exp();
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32, y as f32);
            let edge = |v: f32| (v - 64.0).abs() - 36.0;
            let (dx, dy) = (edge(fx).max(0.0), edge(fy).max(0.0));
            let inside = (24.5 - dx.hypot(dy)).clamp(0.0, 1.0);
            let slope = (trace(fx + 0.5) - trace(fx - 0.5)).abs();
            let d = (fy - trace(fx)).abs() / (1.0 + slope * slope).sqrt();
            let ink = if (18.0..110.0).contains(&fx) { (6.0 - d).clamp(0.0, 1.0) } else { 0.0 };
            let mix = |a: f32, b: f32| (a + (b - a) * ink) as u8;
            let i = (y * N + x) * 4;
            rgba[i..i + 4].copy_from_slice(&[mix(41.0, 242.0), mix(28.0, 198.0), mix(58.0, 109.0), (inside * 255.0) as u8]);
        }
    }
    egui::IconData { rgba, width: N as u32, height: N as u32 }
}
