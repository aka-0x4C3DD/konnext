use std::fmt;
use std::rc::Rc;

use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Platform, PlatformError, WindowAdapter};
use slint::{ComponentHandle, PhysicalSize, Rgb8Pixel};

use crate::model::{MobileAppState, MobileController, MobileUiConfig};

#[derive(Debug)]
pub enum MobileUiError {
    InvalidDimensions { width: u32, height: u32 },
    Slint(String),
    Png(String),
    RenderThread(String),
}

impl fmt::Display for MobileUiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidDimensions { width, height } => {
                write!(f, "invalid snapshot dimensions: {width}x{height}")
            }
            Self::Slint(msg) => write!(f, "Slint error: {msg}"),
            Self::Png(msg) => write!(f, "PNG encode error: {msg}"),
            Self::RenderThread(msg) => write!(f, "snapshot render thread error: {msg}"),
        }
    }
}

impl std::error::Error for MobileUiError {}

struct SnapshotPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl Platform for SnapshotPlatform {
    fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
        Ok(Rc::clone(&self.window) as Rc<dyn WindowAdapter>)
    }
}

pub fn render_mobile_snapshot_png(
    config: MobileUiConfig,
    state: MobileAppState,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, MobileUiError> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(MobileUiError::InvalidDimensions { width, height });
    }

    let handle = std::thread::spawn(move || -> Result<Vec<u8>, MobileUiError> {
        let software_window = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
        slint::platform::set_platform(Box::new(SnapshotPlatform {
            window: Rc::clone(&software_window),
        }))
        .map_err(|e| MobileUiError::Slint(e.to_string()))?;

        let ctrl = MobileController::mount(config, state)?;
        ctrl.window
            .show()
            .map_err(|e| MobileUiError::Slint(e.to_string()))?;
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
                .map_err(|e| MobileUiError::Png(e.to_string()))?;
            writer
                .write_image_data(&rgb)
                .map_err(|e| MobileUiError::Png(e.to_string()))?;
        }
        Ok(out)
    });

    handle
        .join()
        .map_err(|_| MobileUiError::RenderThread("snapshot thread panicked".to_string()))?
}
