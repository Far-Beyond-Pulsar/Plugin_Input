//! Which key was just pressed, for a controls menu that waits for one.
//!
//! It reads the devices beside the game's own key state, which reads nothing in
//! a menu.

use super::raw::RawInput;
use crate::keys::{catalog, KeyKind};

/// Frames without a question after which the listener is [forgotten](Listener::is_forgotten).
const FORGOTTEN_AFTER: u32 = 60;

#[derive(Default)]
pub struct Listener {
    raw: RawInput,
    /// Which keys were down in the frame before.
    down: Vec<usize>,
    pressed: Option<usize>,
    unasked: u32,
}

impl Listener {
    /// One frame of the devices, which `feed` puts into the key state.
    pub fn frame(&mut self, feed: impl FnOnce(&mut RawInput)) {
        self.unasked += 1;
        feed(&mut self.raw);
        self.raw.derive();
        // Buttons, a stick's directions and the triggers; a stick or the mouse
        // itself moves without anyone choosing it.
        let is_choice = |index: usize| {
            let key = catalog().at(index);
            key.kind == KeyKind::Button || key.id.ends_with("Trigger")
        };
        let down: Vec<usize> = (0..catalog().all().len())
            .filter(|&index| is_choice(index) && self.raw.is_down(index))
            .collect();
        self.pressed = down.iter().copied().find(|i| !self.down.contains(i));
        self.down = down;
        self.raw.end_frame();
    }

    /// The id of the key that went down in the last frame.
    pub fn pressed(&mut self) -> Option<String> {
        self.unasked = 0;
        self.pressed.map(|index| catalog().at(index).id.clone())
    }

    pub fn is_forgotten(&self) -> bool {
        self.unasked > FORGOTTEN_AFTER
    }
}
