//! Renders the icon set from the SVGs: `cargo run --release`, on a Mac with Xcode for `iconutil` and `actool`.
//!
//! One drawing cannot serve both 16 px and 1024 px, so each size uses the drawing made for it.

use std::{error::Error, fs, path::Path, process::Command};

use resvg::{
    tiny_skia::{Pixmap, Transform},
    usvg::{Options, Tree},
};

type Result<T = ()> = std::result::Result<T, Box<dyn Error>>;

#[derive(Clone, Copy, PartialEq)]
enum Margin {
    /// Apple's icon grid: the body fills 824 of 1024.
    Mac,
    /// Windows and Linux icons nearly fill their square.
    Tight,
}

fn drawing(px: u32, margin: Margin) -> &'static str {
    match px {
        0..=16 => include_str!("../tiny.svg"),
        17..=24 => include_str!("../tiny24.svg"),
        25..=48 => include_str!("../small.svg"),
        // Without Apple's margin the medium drawing falls between pixels; this one doubles exactly.
        64 if margin == Margin::Tight => include_str!("../small.svg"),
        49..=128 => include_str!("../medium.svg"),
        _ => include_str!("../full.svg"),
    }
}

fn render(svg: &str, px: u32, margin: Margin) -> Result<Pixmap> {
    let tree = Tree::from_str(svg, &Options::default())?;
    let side = tree.size().width();
    // The small drawings are tight already, and must stay on the pixel grid.
    let shown = if margin == Margin::Tight && side > 1000.0 { 1744.0 } else { side };
    let (scale, shift) = (px as f32 / shown, (shown - side) / 2.0);
    let mut out = Pixmap::new(px, px).ok_or("empty icon")?;
    resvg::render(&tree, Transform::from_translate(shift, shift).post_scale(scale, scale), &mut out.as_mut());
    Ok(out)
}

fn main() -> Result {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let out = dir.join("out");
    let _ = fs::remove_dir_all(&out);
    fs::create_dir_all(&out)?;

    let iconset = dir.join("target/BaudBench.iconset");
    fs::create_dir_all(&iconset)?;
    for pt in [16, 32, 128, 256, 512] {
        for (px, suffix) in [(pt, ""), (pt * 2, "@2x")] {
            render(drawing(px, Margin::Mac), px, Margin::Mac)?.save_png(iconset.join(format!("icon_{pt}x{pt}{suffix}.png")))?;
        }
    }
    let status = Command::new("iconutil").args(["-c", "icns", "-o"]).arg(out.join("BaudBench.icns")).arg(&iconset).status()?;
    if !status.success() {
        return Err("iconutil failed".into());
    }

    // macOS 26 and later draw the icon from its layers, in the shape every app has there.
    // They put a grey frame around small images of any other shape, such as those above.
    let layers = dir.join("target/layers");
    fs::create_dir_all(&layers)?;
    let status = Command::new("xcrun")
        .arg("actool")
        .arg(dir.join("BaudBench.icon"))
        .arg("--compile")
        .arg(&layers)
        .args(["--app-icon", "BaudBench", "--platform", "macosx", "--minimum-deployment-target", "11.0"])
        .arg("--output-partial-info-plist")
        .arg(layers.join("Info.plist"))
        .status()?;
    if !status.success() {
        return Err("actool failed".into());
    }
    fs::copy(layers.join("Assets.car"), out.join("Assets.car"))?;

    let mut ico = ico::IconDir::new(ico::ResourceType::Icon);
    for px in [16, 20, 24, 32, 40, 48, 64, 128, 256] {
        let rgba = render(drawing(px, Margin::Tight), px, Margin::Tight)?.take_demultiplied();
        ico.add_entry(ico::IconDirEntry::encode(&ico::IconImage::from_rgba_data(px, px, rgba))?);
    }
    ico.write(fs::File::create(out.join("BaudBench.ico"))?)?;

    for px in [16, 24, 32, 48, 64, 128, 256, 512] {
        let apps = out.join(format!("hicolor/{px}x{px}/apps"));
        fs::create_dir_all(&apps)?;
        render(drawing(px, Margin::Tight), px, Margin::Tight)?.save_png(apps.join("org.baudbench.app.png"))?;
    }

    // Set at run time as a single image, then scaled down: to about 64 to 128 px by the Dock,
    // and to 16 to 64 px by Windows and X11.
    render(drawing(128, Margin::Mac), 512, Margin::Mac)?.save_png(out.join("dock.png"))?;
    render(drawing(32, Margin::Tight), 128, Margin::Tight)?.save_png(out.join("window.png"))?;
    Ok(())
}
