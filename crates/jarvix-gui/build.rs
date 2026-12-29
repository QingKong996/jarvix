use std::{env, error::Error, fs, path::PathBuf};

use image::{
    ExtendedColorType,
    codecs::ico::{IcoEncoder, IcoFrame},
};
use resvg::{tiny_skia, usvg};

fn render_icon(source: &usvg::Tree, size: u32) -> Result<tiny_skia::Pixmap, Box<dyn Error>> {
    let bounds = source.root().abs_stroke_bounding_box();
    let scale = size as f32 / bounds.width().max(bounds.height());
    let center_x = (bounds.left() + bounds.right()) / 2.0;
    let center_y = (bounds.top() + bounds.bottom()) / 2.0;
    let half = size as f32 / 2.0;
    let transform = tiny_skia::Transform::from_scale(scale, scale)
        .pre_translate(-center_x, -center_y)
        .post_translate(half, half);
    let mut frame = tiny_skia::Pixmap::new(size, size).ok_or("invalid icon size")?;
    resvg::render(source, transform, &mut frame.as_mut());
    Ok(frame)
}

fn main() -> Result<(), Box<dyn Error>> {
    const ICON: &str = "../../assets/icon-transparent-blue.svg";
    println!("cargo:rerun-if-changed={ICON}");
    let source = usvg::Tree::from_data(&fs::read(ICON)?, &usvg::Options::default())?;
    let out = PathBuf::from(env::var("OUT_DIR")?);
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" {
        render_icon(&source, 512)?.save_png(out.join("jarvix.png"))?;
        return Ok(());
    }

    let mut frames = Vec::new();
    for size in [16, 20, 24, 32, 40, 48, 64, 80, 96, 128, 256] {
        frames.push(IcoFrame::with_encoded(
            render_icon(&source, size)?.encode_png()?,
            size,
            size,
            ExtendedColorType::Rgba8,
        )?);
    }
    let icon = out.join("jarvix.ico");
    IcoEncoder::new(fs::File::create(&icon)?).encode_images(&frames)?;
    winresource::WindowsResource::new()
        .set_icon(&icon.to_string_lossy())
        .compile_for("jarvix-gui")?;
    Ok(())
}
