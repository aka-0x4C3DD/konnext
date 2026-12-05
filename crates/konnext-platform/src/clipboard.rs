#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
use arboard::{Clipboard, ImageData};

use crate::error::PlatformError;

const CONCEALED_MARKERS: &[&str] = &[
    "x-kde-passwordmanagerhint",
    "org.nspasteboard.concealedtype",
    "org.nspasteboard.transienttype",
    "excludeclipboardcontentfrommonitorprocessing",
    "canincludeinclipboardhistory=0",
];

#[must_use]
pub fn is_concealed_mime_list(mimes: &[&str]) -> bool {
    mimes.iter().any(|mime| {
        let lower = mime.trim().to_ascii_lowercase();
        CONCEALED_MARKERS
            .iter()
            .any(|marker| lower.contains(marker))
    })
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub struct PlatformClipboard {
    inner: Clipboard,
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
impl PlatformClipboard {
    pub fn new() -> Result<Self, PlatformError> {
        let inner = Clipboard::new().map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        Ok(Self { inner })
    }

    pub fn get_text_guarded(&mut self) -> Result<String, PlatformError> {
        #[cfg(target_os = "linux")]
        if x11_clipboard_is_concealed() {
            return Err(PlatformError::ConcealedClipboard);
        }

        self.inner
            .get_text()
            .map_err(|e| PlatformError::Clipboard(e.to_string()))
    }

    pub fn set_text(&mut self, text: &str) -> Result<(), PlatformError> {
        self.inner
            .set_text(text.to_string())
            .map_err(|e| PlatformError::Clipboard(e.to_string()))
    }

    pub fn get_image_rgba(&mut self) -> Result<(usize, usize, Vec<u8>), PlatformError> {
        #[cfg(target_os = "linux")]
        if x11_clipboard_is_concealed() {
            return Err(PlatformError::ConcealedClipboard);
        }

        let img = self
            .inner
            .get_image()
            .map_err(|e| PlatformError::Clipboard(e.to_string()))?;
        Ok((img.width, img.height, img.bytes.into_owned()))
    }

    pub fn set_image_rgba(
        &mut self,
        width: usize,
        height: usize,
        rgba: Vec<u8>,
    ) -> Result<(), PlatformError> {
        let data = ImageData {
            width,
            height,
            bytes: std::borrow::Cow::Owned(rgba),
        };
        self.inner
            .set_image(data)
            .map_err(|e| PlatformError::Clipboard(e.to_string()))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
#[derive(Debug)]
pub struct PlatformClipboard;

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
impl PlatformClipboard {
    pub fn new() -> Result<Self, PlatformError> {
        Err(PlatformError::Clipboard(
            "system clipboard requires Android/iOS platform bridge".into(),
        ))
    }

    pub fn get_text_guarded(&mut self) -> Result<String, PlatformError> {
        Err(PlatformError::Clipboard(
            "system clipboard requires Android/iOS platform bridge".into(),
        ))
    }

    pub fn set_text(&mut self, _text: &str) -> Result<(), PlatformError> {
        Err(PlatformError::Clipboard(
            "system clipboard requires Android/iOS platform bridge".into(),
        ))
    }

    pub fn get_image_rgba(&mut self) -> Result<(usize, usize, Vec<u8>), PlatformError> {
        Err(PlatformError::Clipboard(
            "system clipboard requires Android/iOS platform bridge".into(),
        ))
    }

    pub fn set_image_rgba(
        &mut self,
        _width: usize,
        _height: usize,
        _rgba: Vec<u8>,
    ) -> Result<(), PlatformError> {
        Err(PlatformError::Clipboard(
            "system clipboard requires Android/iOS platform bridge".into(),
        ))
    }
}

#[cfg(target_os = "linux")]
fn x11_clipboard_is_concealed() -> bool {
    use x11rb::connection::Connection as _;
    use x11rb::cookie::Cookie;
    use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateWindowAux};

    if std::env::var_os("DISPLAY").is_none() {
        return false;
    }
    let Ok((conn, screen_num)) = x11rb::connect(None) else {
        return false;
    };
    let root = conn.setup().roots[screen_num].root;
    let Ok(clip_atom) = conn.intern_atom(false, b"CLIPBOARD").map(Cookie::reply) else {
        return false;
    };
    let Ok(clip_atom) = clip_atom else {
        return false;
    };
    let Ok(targets_atom) = conn.intern_atom(false, b"TARGETS").map(Cookie::reply) else {
        return false;
    };
    let Ok(targets_atom) = targets_atom else {
        return false;
    };
    let Ok(win) = conn.generate_id() else {
        return false;
    };
    let _ = conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        win,
        root,
        0,
        0,
        1,
        1,
        0,
        x11rb::protocol::xproto::WindowClass::INPUT_ONLY,
        0,
        &CreateWindowAux::default(),
    );
    let _ = conn.convert_selection(
        win,
        clip_atom.atom,
        targets_atom.atom,
        targets_atom.atom,
        x11rb::CURRENT_TIME,
    );
    let _ = conn.flush();

    let mut concealed = false;
    if let Some(prop) = conn
        .get_property(false, win, targets_atom.atom, AtomEnum::ATOM, 0, 256)
        .ok()
        .and_then(|c| c.reply().ok())
        && let Some(atoms) = prop.value32()
    {
        for atom in atoms {
            if let Ok(Ok(name)) = conn.get_atom_name(atom).map(Cookie::reply)
                && let Ok(text) = std::str::from_utf8(&name.name)
                && is_concealed_mime_list(&[text])
            {
                concealed = true;
                break;
            }
        }
    }
    let _ = conn.destroy_window(win);
    concealed
}
