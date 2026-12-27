//! Puts a rendered card on its X11 window.
//!
//! The window is a 32-bit ARGB one so the rounded corners and the fade are
//! really transparent. `softbuffer` 0.4.3 rejects such windows, so the pixels
//! are sent with a plain `PutImage`, which is all a card this small needs.

use tiny_skia::Pixmap;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::errors::ReplyOrIdError;
use x11rb::protocol::xproto::{
    AtomEnum, ConnectionExt, CreateGCAux, Gcontext, ImageFormat, PropMode, Window,
};
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

pub struct Presenter {
    conn: RustConnection,
    window: Window,
    gc: Gcontext,
    depth: u8,
}

impl Presenter {
    pub fn new(window: Window) -> Result<Self, Box<dyn std::error::Error>> {
        let (conn, _) = x11rb::connect(None)?;
        let depth = conn.get_geometry(window)?.reply()?.depth;
        let gc = Self::create_gc(&conn, window)?;
        Ok(Self {
            conn,
            window,
            gc,
            depth,
        })
    }

    fn create_gc(conn: &RustConnection, window: Window) -> Result<Gcontext, ReplyOrIdError> {
        let gc = conn.generate_id()?;
        conn.create_gc(gc, window, &CreateGCAux::new())?.check()?;
        Ok(gc)
    }

    /// Sends the whole pixmap, split into bands that fit in one X request.
    pub fn present(&self, pixmap: &Pixmap) {
        let width = pixmap.width() as usize;
        let data = to_bgra(pixmap);
        let row = width * 4;
        let limit = self.conn.maximum_request_bytes().saturating_sub(64);
        let rows_per_band = (limit / row).max(1);
        for (index, band) in data.chunks(row * rows_per_band).enumerate() {
            let _ = self.conn.put_image(
                ImageFormat::Z_PIXMAP,
                self.window,
                self.gc,
                width as u16,
                (band.len() / row) as u16,
                0,
                (index * rows_per_band) as i16,
                0,
                self.depth,
                band,
            );
        }
        let _ = self.conn.flush();
    }

    /// Sets the ICCCM "input" hint: whether the window manager may give the
    /// window keyboard focus.
    pub fn set_accepts_focus(&self, accepts: bool) {
        // WM_HINTS: flags (InputHint = 1), input, then seven unused fields.
        let hints = [1, u32::from(accepts), 0, 0, 0, 0, 0, 0, 0];
        let _ = self.conn.change_property32(
            PropMode::REPLACE,
            self.window,
            AtomEnum::WM_HINTS,
            AtomEnum::WM_HINTS,
            &hints,
        );
        let _ = self.conn.flush();
    }
}

/// tiny-skia stores premultiplied RGBA; a little-endian ARGB visual wants the
/// bytes as BGRA, also premultiplied.
fn to_bgra(pixmap: &Pixmap) -> Vec<u8> {
    pixmap
        .data()
        .chunks_exact(4)
        .flat_map(|p| [p[2], p[1], p[0], p[3]])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pixels_are_reordered_to_bgra() {
        let mut pixmap = Pixmap::new(1, 1).unwrap();
        pixmap.data_mut().copy_from_slice(&[1, 2, 3, 4]);
        assert_eq!(to_bgra(&pixmap), [3, 2, 1, 4]);
    }
}
