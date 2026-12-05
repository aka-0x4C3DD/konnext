use std::fmt;
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

use crate::model::{TvAppState, TvController, TvUiConfig};

#[derive(Debug)]
pub enum TvUiError {
    InvalidDimensions { width: u32, height: u32 },
    Slint(String),
    Png(String),
    RenderThread(String),
}

impl fmt::Display for TvUiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid TV snapshot dimensions: {width}x{height}")
            }
            Self::Slint(msg) => write!(f, "Slint error: {msg}"),
            Self::Png(msg) => write!(f, "PNG encode error: {msg}"),
            Self::RenderThread(msg) => write!(f, "TV snapshot thread error: {msg}"),
        }
    }
}

impl std::error::Error for TvUiError {}

struct TvSnapshotPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for TvSnapshotPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(Rc::clone(&self.window) as Rc<dyn WindowAdapter>)
    }
}

pub fn render_tv_snapshot_png(
    config: TvUiConfig,
    state: TvAppState,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, TvUiError> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(TvUiError::InvalidDimensions { width, height });
    }

    let handle = std::thread::spawn(move || -> Result<Vec<u8>, TvUiError> {
        let software_window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(TvSnapshotPlatform {
            window: Rc::clone(&software_window),
        }))
        .map_err(|e| TvUiError::Slint(e.to_string()))?;

        let ctrl = TvController::mount(config, state)?;
        ctrl.window
            .show()
            .map_err(|e| TvUiError::Slint(e.to_string()))?;
        software_window.set_size(PhysicalSize::new(width, height));
        slint::platform::update_timers_and_animations();
        software_window.request_redraw();

        let pixel_count = (width as usize) * (height as usize);
        let mut pixels = vec![Rgb8Pixel::default(); pixel_count];
        software_window.draw_if_needed(|renderer| {
            renderer.render(pixels.as_mut_slice(), width as usize);
        });

        let mut rgb = Vec::with_capacity(pixel_count * 3);
        for px in pixels {
            rgb.push(px.r);
            rgb.push(px.g);
            rgb.push(px.b);
        }

        let mut out = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut out, width, height);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| TvUiError::Png(e.to_string()))?;
            writer
                .write_image_data(&rgb)
                .map_err(|e| TvUiError::Png(e.to_string()))?;
        }
        Ok(out)
    });

    handle
        .join()
        .map_err(|_| TvUiError::RenderThread("TV snapshot thread panicked".to_string()))?
}
