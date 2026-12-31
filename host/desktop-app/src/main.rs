#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod commands;
mod decode;
mod flash;
mod panels;
mod plugins;
mod serial;
mod shot;
mod start;
mod titlebar;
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
        viewport: titlebar::viewport(
            egui::ViewportBuilder::default()
                .with_title("BaudBench")
                .with_app_id("org.baudbench.app")
                .with_inner_size(options.size)
                .with_min_inner_size([820.0, 520.0])
                .with_icon(icon()),
        ),
        renderer: eframe::Renderer::Wgpu,
        ..Default::default()
    };
    eframe::run_native("BaudBench", native, Box::new(move |cc| Ok(Box::new(app::App::new(cc, options)))))
}

/// The rest of the set, and the drawings behind it, are in `icon/`.
fn icon() -> egui::IconData {
    // An empty one leaves the Dock the icon of the app bundle, which macOS shapes like all others.
    let bundled =
        cfg!(target_os = "macos") && std::env::current_exe().is_ok_and(|p| p.parent().is_some_and(|p| p.ends_with("Contents/MacOS")));
    if bundled {
        return egui::IconData::default();
    }
    // Only one image can be set here. Windows and X11 show it smaller than the Dock does, so they get a simpler one.
    let png: &[u8] =
        if cfg!(target_os = "macos") { include_bytes!("../icon/out/dock.png") } else { include_bytes!("../icon/out/window.png") };
    eframe::icon_data::from_png_bytes(png).expect("the icon is a valid PNG")
}
