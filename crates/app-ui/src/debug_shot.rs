//! Developer aid: `DRIN_SCREENSHOT=out.png drin files…` saves one rendered frame, then quits.

use egui::Context;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};

const WARMUP_FRAMES: u32 = 30;

pub struct ScreenshotHook {
    path: PathBuf,
    frames: u32,
    requested: bool,
    done: Arc<AtomicBool>,
}

impl ScreenshotHook {
    pub fn from_env() -> Option<Self> {
        let path = PathBuf::from(std::env::var_os("DRIN_SCREENSHOT")?);
        Some(Self { path, frames: 0, requested: false, done: Arc::default() })
    }

    /// Call every frame; returns true once the image has been written and the app should exit.
    pub fn update(&mut self, ctx: &Context) -> bool {
        self.frames += 1;
        ctx.request_repaint();
        if self.done.load(Ordering::Acquire) {
            return true;
        }
        if self.frames >= WARMUP_FRAMES && !self.requested {
            self.requested = true;
            let (path, done) = (self.path.clone(), self.done.clone());
            ctx.request_screenshot(move |image| {
                if let Err(e) = write_png(&path, &image) {
                    eprintln!("screenshot failed: {e}");
                }
                done.store(true, Ordering::Release);
            });
        }
        false
    }
}

fn write_png(path: &std::path::Path, image: &egui::ColorImage) -> Result<(), Box<dyn std::error::Error>> {
    let [w, h] = image.size;
    let data: Vec<u8> = image.pixels.iter().flat_map(|c| c.to_array()).collect();
    app_io::files::write_atomic_with(path, |out| {
        let mut encoder = png::Encoder::new(out, w as u32, h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header().and_then(|mut png| png.write_image_data(&data)).map_err(std::io::Error::other)
    })?;
    Ok(())
}
