//! A provider for tests: [`DialogQueue`] over [`Plain`], which draws flat rectangles with a fixed layout, so a test can click a
//! button at a known place and see that the picture changed, with no UI library.
//!
//! The frame is at most [`WIDTH`] by [`HEIGHT`] pixels. The bottom [`BUTTONS`] pixels are the buttons: Deny (or Cancel) on the
//! left half, Allow (or the passphrase dialog's submit) on the right. A passphrase dialog's accounts are rows of [`ROW`] pixels
//! from [`ROWS_TOP`]. The first two pixels hold a digest of what the dialog shows, so any change to it changes the picture.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};

use crate::frame::DialogFrame;
use crate::queue::{DialogLook, DialogQueue, DialogView, Painter};
use crate::screens::{DialogControl, DialogScreen};
use crate::style::DialogScheme;

/// The widest frame.
pub const WIDTH: usize = 400;
/// The tallest frame.
pub const HEIGHT: usize = 240;
/// The height of the button strip at the bottom.
pub const BUTTONS: usize = 60;
/// Where a passphrase dialog's account rows start.
pub const ROWS_TOP: usize = 40;
/// The height of one account row.
pub const ROW: usize = 24;

/// The flat painter. See the module documentation.
#[derive(Debug, Default)]
pub struct Plain {
    size: (usize, usize),
    passphrase: bool,
    accounts: usize,
}

/// A provider that draws with [`Plain`], bounded by `width` by `height` until the owner sets other bounds.
#[must_use]
pub fn plain(width: usize, height: usize) -> DialogQueue<Plain> {
    DialogQueue::new(Plain::default(), width, height)
}

impl Painter for Plain {
    fn paint(&mut self, view: &DialogView<'_>, look: &DialogLook) -> DialogFrame {
        let width = WIDTH.min(look.bounds.0).max(2);
        let height = HEIGHT.min(look.bounds.1).max(1);
        self.size = (width, height);
        let mut digest = DefaultHasher::new();
        view.hover.map(|target| format!("{target:?}")).hash(&mut digest);
        match view.screen {
            DialogScreen::Consent(consent) => {
                self.passphrase = false;
                self.accounts = 0;
                (
                    consent.prompt(),
                    consent.armed(view.now),
                    format!("{:?}", consent.focus()),
                )
                    .hash(&mut digest);
                format!("{:?}", consent.pressed()).hash(&mut digest);
            }
            DialogScreen::Passphrase(screen) => {
                self.passphrase = true;
                self.accounts = screen.passphrase().accounts.len();
                format!("{:?}", screen.passphrase()).hash(&mut digest);
                (screen.typed_len(), format!("{:?}", screen.pressed())).hash(&mut digest);
            }
        }
        let background = match look.scheme {
            DialogScheme::Dark => [0x24, 0x24, 0x24, 0xff],
            DialogScheme::Light => [0xfa, 0xfa, 0xfa, 0xff],
        };
        let mut frame = DialogFrame::filled(width, height, background);
        let [a, b, c, d, e, f, ..] = digest.finish().to_le_bytes();
        frame.put(0, 0, [a, b, c, 0xff]);
        frame.put(1, 0, [d, e, f, 0xff]);
        frame
    }

    fn target(&self, x: f32, y: f32) -> Option<DialogControl> {
        let (width, height) = self.size;
        if x < 0.0 || y < 0.0 || x >= width as f32 || y >= height as f32 {
            return None;
        }
        let (x, y) = (x as usize, y as usize);
        if y + BUTTONS >= height {
            return Some(match (self.passphrase, x < width / 2) {
                (false, true) => DialogControl::Deny,
                (false, false) => DialogControl::Allow,
                (true, true) => DialogControl::Cancel,
                (true, false) => DialogControl::Submit,
            });
        }
        if self.passphrase && y >= ROWS_TOP {
            let row = (y - ROWS_TOP) / ROW;
            if row < self.accounts {
                return Some(DialogControl::Account(row));
            }
        }
        None
    }
}
