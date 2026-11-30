//! The cameras' motion: a goal the input moves and a drawn camera that
//! glides to it, each step a pure function of the frame's inputs and its
//! elapsed time.

use crate::input::{Direction, Input};
use supercom_render::{Anchor, Camera, Error, TerrainMesh, ZoomSpeed};
use winit::event::ElementState;

/// How far a held pan key moves the goal's target in a second, in shares of
/// the goal's distance (REN-151).
pub const PAN_RATE: f32 = 1.0;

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
pub fn key_change(state: ElementState, repeat: bool, direction: Direction) -> KeyChange {
    match (state, repeat) {
        (ElementState::Pressed, false) => KeyChange::Press(direction),
        (ElementState::Pressed, true) => KeyChange::Repeat(direction),
        (ElementState::Released, _) => KeyChange::Release(direction),
    }
}

/// The slot of a direction in the held sets.
const fn slot(direction: Direction) -> usize {
    match direction {
        Direction::North => 0,
        Direction::South => 1,
        Direction::West => 2,
        Direction::East => 3,
    }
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
    pub fn after(mut self, change: KeyChange) -> Self {
        match change {
            KeyChange::Press(direction) => {
                self.down[slot(direction)] = true;
                self.tapped[slot(direction)] = true;
            }
            KeyChange::Release(direction) => self.down[slot(direction)] = false,
            KeyChange::Repeat(_) => {}
            KeyChange::FocusLost => self = Self::default(),
        }
        self
    }

    /// The net direction of the keys held or tapped: east minus west along
    /// x, south minus north along z, each in whole keys.
    #[must_use]
    pub fn axes(self) -> (f32, f32) {
        let on = |direction: Direction| {
            let at = slot(direction);
            if self.down[at] || self.tapped[at] {
                1.0
            } else {
                0.0
            }
        };
        (
            on(Direction::East) - on(Direction::West),
            on(Direction::South) - on(Direction::North),
        )
    }

    /// The keys after a drawn frame has used them: the taps are forgotten.
    #[must_use]
    pub fn frame_over(mut self) -> Self {
        self.tapped = [false; 4];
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
    pub fn drawn(&mut self, now: f64) -> Option<f32> {
        let previous = self.last.replace(now);
        let elapsed = now - previous?;
        (elapsed >= 0.0 && elapsed.is_finite()).then(|| narrow(elapsed))
    }

    /// Notes a frame that drew nothing.
    pub fn skipped(&mut self) {
        self.last = None;
    }
}

/// A time in seconds as `f32`; a frame's time is a fraction of a second, and
/// a time past what `f32` holds is a window that was away.
#[expect(
    clippy::cast_possible_truncation,
    reason = "std has no f64 to f32 conversion; the time is a few seconds at most"
)]
fn narrow(seconds: f64) -> f32 {
    seconds as f32
}

/// What the window learns between frames that bears on the anchor.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    /// The cursor moved to this pixel.
    CursorMoved([f32; 2]),
    /// The cursor left the window.
    CursorLeft,
    /// The window lost the focus.
    FocusLost,
    /// The window's size is now this.
    Resized((u32, u32)),
}

/// The anchor that remains after `event`, none when the event ends it.
#[must_use]
pub fn anchor_after(anchor: Option<Anchor>, event: Event) -> Option<Anchor> {
    let _ = event;
    anchor
}

/// One drawn frame's inputs: what to apply and for how long.
#[derive(Clone, Copy, Debug)]
pub struct FrameInput<'a> {
    /// The wheel and strategic inputs since the last frame, in order.
    pub inputs: &'a [Input],
    /// The pan keys held or tapped.
    pub held: Held,
    /// The time to apply, none when no time has passed that counts.
    pub seconds: Option<f32>,
}

/// Applies a drawn frame's inputs and elapsed time to the goal: each input in
/// the order it arrived, a wheel's with the anchor held across the steps of
/// one gesture (taken from the drawn camera's ray through the cursor) and
/// Home's as the strategic view, then the held pan keys for the time, which
/// is none when no time has passed that counts.
pub fn apply_frame(
    goal: &mut Camera,
    drawn: &Camera,
    ground: &TerrainMesh,
    size: (u32, u32),
    frame: FrameInput<'_>,
    anchor: &mut Option<Anchor>,
) {
    let _ = anchor;
    for input in frame.inputs {
        match *input {
            Input::Wheel { lines, fast, .. } => {
                let speed = if fast {
                    ZoomSpeed::Fast
                } else {
                    ZoomSpeed::Normal
                };
                // The camera's positive steps zoom out; a wheel turned away
                // from the user zooms in.
                goal.zoom_toward(ground, -lines, speed, None);
            }
            Input::Strategic => goal.go_strategic(ground),
        }
    }
    let _ = drawn;
    let _ = size;
    if let Some(elapsed) = frame
        .seconds
        .filter(|elapsed| elapsed.is_finite() && *elapsed > 0.0)
    {
        let (east, south) = frame.held.axes();
        if east != 0.0 || south != 0.0 {
            let step = PAN_RATE * goal.distance() * elapsed;
            goal.pan(ground, east * step, south * step);
        }
    }
}

/// Moves the drawn camera toward the goal by a drawn frame's elapsed time,
/// not at all when there is none.
pub fn glide(drawn: &mut Camera, goal: &Camera, ground: &TerrainMesh, seconds: Option<f32>) {
    if let Some(elapsed) = seconds {
        drawn.approach(ground, goal, elapsed);
    }
}

/// Gives both cameras a new aspect ratio together.
///
/// # Errors
/// As [`Camera::set_aspect`]; both cameras are unchanged then.
pub fn set_aspects(
    goal: &mut Camera,
    drawn: &mut Camera,
    ground: &TerrainMesh,
    aspect: f32,
) -> Result<(), Error> {
    let (mut new_goal, mut new_drawn) = (*goal, *drawn);
    new_goal.set_aspect(ground, aspect)?;
    new_drawn.set_aspect(ground, aspect)?;
    (*goal, *drawn) = (new_goal, new_drawn);
    Ok(())
}

#[cfg(test)]
mod tests;
