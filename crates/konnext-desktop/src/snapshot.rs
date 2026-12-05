use std::future::Future;

use iced::advanced::layout::{Layout, Limits};
use iced::advanced::renderer::{Headless as _, Style};
use iced::advanced::widget::Tree;
use iced::mouse::Cursor;
use iced::{Font, Pixels, Rectangle, Size};

use crate::app::view_root;
use crate::state::KonnextApp;

fn create_tiny_skia_renderer() -> Result<iced::Renderer, String> {
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let mut fut = std::pin::pin!(<iced::Renderer as iced::advanced::renderer::Headless>::new(
        Font::DEFAULT,
        Pixels(14.0),
        Some("tiny-skia"),
    ));
    match fut.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(Some(r)) => Ok(r),
        std::task::Poll::Ready(None) => Err("tiny-skia headless renderer unavailable".to_string()),
        std::task::Poll::Pending => std::thread::spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .build()
                .ok()
                .and_then(|rt| {
                    rt.block_on(<iced::Renderer as iced::advanced::renderer::Headless>::new(
                        Font::DEFAULT,
                        Pixels(14.0),
                        Some("tiny-skia"),
                    ))
                })
        })
        .join()
        .ok()
        .flatten()
        .ok_or_else(|| "tiny-skia headless renderer unavailable".to_string()),
    }
}

/// Render the full `KonnextApp` root UI offscreen using Iced's `tiny-skia` software renderer
/// and return an encoded RGBA PNG buffer.
pub fn render_desktop_snapshot_png(
    app: &KonnextApp,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, String> {
    if width == 0 || height == 0 || width > 4096 || height > 4096 {
        return Err(format!(
            "invalid desktop snapshot dimensions {width}x{height}"
        ));
    }
    let w_f32 = f32::from(u16::try_from(width).map_err(|_| "width overflow".to_string())?);
    let h_f32 = f32::from(u16::try_from(height).map_err(|_| "height overflow".to_string())?);

    let mut renderer = create_tiny_skia_renderer()?;
    let tokens = app.tokens();
    let theme = tokens.to_iced_theme();
    let bounds = Size::new(w_f32, h_f32);
    let viewport = Rectangle::with_size(bounds);

    let mut element = view_root(app);
    let mut tree = Tree::new(&element);
    let node =
        element
            .as_widget_mut()
            .layout(&mut tree, &renderer, &Limits::new(Size::ZERO, bounds));
    let style = Style {
        text_color: tokens.text_primary,
    };
    element.as_widget().draw(
        &tree,
        &mut renderer,
        &theme,
        &style,
        Layout::new(&node),
        Cursor::Unavailable,
        &viewport,
    );

    let rgba = renderer.screenshot(Size::new(width, height), 1.0, tokens.window_bg);

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("PNG header encode error: {e}"))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("PNG image data encode error: {e}"))?;
    }
    Ok(out)
}
