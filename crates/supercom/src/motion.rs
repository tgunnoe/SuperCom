//! The cameras' motion: a goal the input moves and a drawn camera that
//! glides to it, each step a pure function of the frame's inputs and its
//! elapsed time.

use crate::input::{Direction, Input};
use supercom_render::{Camera, Error, TerrainMesh};
use winit::event::ElementState;

/// One change to the set of held pan keys.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum KeyChange {
    /// A pan key went down.
    Press(Direction),
    /// A pan key came up.
    Release(Direction),
    /// The system repeated a key that is down.
    Repeat(Direction),
    /// The window lost the focus.
    FocusLost,
}

/// The change a key event of `state`, with its repeat flag, makes to the
/// held keys.
#[must_use]
pub fn key_change(_state: ElementState, _repeat: bool, _direction: Direction) -> KeyChange {
    KeyChange::FocusLost
}

/// The pan keys held now, and those pressed since the last drawn frame.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Held {
    down: [bool; 4],
    tapped: [bool; 4],
}

impl Held {
    /// The keys held after `change`.
    #[must_use]
    pub fn after(self, _change: KeyChange) -> Self {
        self
    }

    /// The net direction of the keys held or tapped: east minus west along
    /// x, south minus north along z, each in whole keys.
    #[must_use]
    pub fn axes(self) -> (f32, f32) {
        (0.0, 0.0)
    }

    /// The keys after a drawn frame has used them: the taps are forgotten.
    #[must_use]
    pub fn frame_over(self) -> Self {
        self
    }
}

/// The time between drawn frames.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Clock {
    last: Option<f64>,
}

impl Clock {
    /// The seconds since the previous drawn frame, for a frame drawn at
    /// `now` seconds, or none for the first and for the one after a frame
    /// that was not drawn.
    pub fn drawn(&mut self, _now: f64) -> Option<f32> {
        Some(0.0)
    }

    /// Notes a frame that drew nothing.
    pub fn skipped(&mut self) {}
}

/// Applies a drawn frame's inputs and elapsed time to the goal.
pub fn apply_frame(
    _goal: &mut Camera,
    _drawn: &Camera,
    _ground: &TerrainMesh,
    _size: (u32, u32),
    _inputs: &[Input],
    _held: Held,
    _seconds: Option<f32>,
) {
}

/// Moves the drawn camera toward the goal by a drawn frame's elapsed time.
pub fn glide(_drawn: &mut Camera, _goal: &Camera, _ground: &TerrainMesh, _seconds: Option<f32>) {}

/// Gives both cameras a new aspect ratio together.
///
/// # Errors
/// As [`Camera::set_aspect`]; both cameras are unchanged then.
pub fn set_aspects(
    _goal: &mut Camera,
    _drawn: &mut Camera,
    _ground: &TerrainMesh,
    _aspect: f32,
) -> Result<(), Error> {
    Ok(())
}

#[cfg(test)]
mod tests;
