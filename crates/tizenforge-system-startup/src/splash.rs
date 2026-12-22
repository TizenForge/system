//! Shows the logo in a window at boot. The compositor shows it as any other window, and changes from it to the Home app.
use std::cell::Cell;
use std::error::Error;
use tizenforge_window::Window;
use tizenforge_window::tbm::{Format, Presenter};

/// The logo on black, 1056 × 160 pixels in BGRA.
const RASTER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/logo.bgra"));
const LOGO: (usize, usize) = (1056, 160);

pub struct Splash<'w> {
    window: &'w Window,
    _presenter: Presenter<'w>,
    removed: Cell<bool>,
}

impl<'w> Splash<'w> {
    pub fn show(window: &'w Window) -> Result<Self, Box<dyn Error>> {
        let (width, height) = (tizenforge_window::WIDTH as usize, tizenforge_window::HEIGHT as usize);
        let (logo_w, logo_h) = LOGO;
        let (left, top) = ((width - logo_w) / 2, (height - logo_h) / 2);
        let mut picture = vec![0; width * height * 4];
        for (row, line) in picture.chunks_exact_mut(width * 4).enumerate().skip(top).take(logo_h) {
            line[left * 4..][..logo_w * 4].copy_from_slice(&RASTER[(row - top) * logo_w * 4..][..logo_w * 4]);
        }
        let mut presenter = Presenter::new(window, width as u32, height as u32, Format::Xrgb8888)?;
        if !presenter.try_present(&[&picture])? {
            return Err("the window cannot take a frame".into());
        }
        window.activate()?;
        Ok(Self { window, _presenter: presenter, removed: Cell::new(false) })
    }

    pub fn removed(&self) -> bool {
        self.removed.get()
    }

    /// Takes the window off the screen. The compositor then shows the app below it. Gives false when it was already off.
    pub fn remove(&self) -> bool {
        if self.removed.replace(true) {
            return false;
        }
        let surface = self.window.surface();
        surface.attach(None, 0, 0);
        surface.commit();
        if let Err(e) = self.window.connection().flush() {
            log::warn!("startup: cannot remove the splash: {e}");
        }
        true
    }
}
