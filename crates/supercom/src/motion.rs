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
    /// The seconds since the previous drawn frame, at most
    /// [`MAX_FRAME_SECONDS`], for a frame drawn at `now` seconds, or none
    /// for the first, for the one after a frame that was not drawn, and for
    /// a clock that went backwards.
    pub fn drawn(&mut self, now: f64) -> Option<f32> {
        let previous = self.last.replace(now);
        let elapsed = now - previous?;
        (elapsed >= 0.0 && elapsed.is_finite()).then(|| narrow(elapsed.min(MAX_FRAME_SECONDS)))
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

/// The longest time, in seconds, one drawn frame applies (REN-154).
pub const MAX_FRAME_SECONDS: f64 = 0.25;

/// How far the cursor may move from the anchor's pixel, in pixels, before
/// the anchor ends (REN-148).
const ANCHOR_SLACK: f32 = 2.0;

/// Whether `pixel` is within [`ANCHOR_SLACK`] of the anchor's pixel.
fn near_anchor(anchor: &Anchor, pixel: [f32; 2]) -> bool {
    (pixel[0] - anchor.pixel[0]).hypot(pixel[1] - anchor.pixel[1]) <= ANCHOR_SLACK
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
    let held = anchor?;
    match event {
        Event::CursorMoved(pixel) => near_anchor(&held, pixel).then_some(held),
        Event::Resized(size) => (size == held.frame).then_some(held),
        Event::CursorLeft | Event::FocusLost => None,
    }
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
    for input in frame.inputs {
        match *input {
            Input::Wheel {
                lines,
                fast,
                cursor,
            } => {
                // A count that is not finite is no step: neither camera
                // moves and the anchor stays.
                if !lines.is_finite() {
                    continue;
                }
                let speed = if fast {
                    ZoomSpeed::Fast
                } else {
                    ZoomSpeed::Normal
                };
                // The camera's positive steps zoom out; a wheel turned away
                // from the user zooms in.
                if lines < 0.0 {
                    *anchor = None;
                } else if lines > 0.0 {
                    *anchor = anchor
                        .filter(|held| cursor.is_some_and(|pixel| near_anchor(held, pixel)))
                        .or_else(|| take_anchor(drawn, ground, size, cursor));
                }
                goal.zoom_toward(ground, -lines, speed, *anchor);
            }
            Input::Strategic => {
                *anchor = None;
                goal.go_strategic(ground);
            }
        }
    }
    if let Some(elapsed) = frame
        .seconds
        .filter(|elapsed| elapsed.is_finite() && *elapsed > 0.0)
    {
        let (east, south) = frame.held.axes();
        if east != 0.0 || south != 0.0 {
            *anchor = None;
            let step = PAN_RATE * goal.distance() * elapsed;
            goal.pan(ground, east * step, south * step);
        }
    }
}

/// The anchor a wheel step toward the near end takes: the drawn camera's
/// point under the cursor, none when the cursor is none, outside the frame,
/// or not finite, or its ray meets no ground.
fn take_anchor(
    drawn: &Camera,
    ground: &TerrainMesh,
    size: (u32, u32),
    cursor: Option<[f32; 2]>,
) -> Option<Anchor> {
    let pixel = cursor?;
    let place = drawn.cursor_ground(ground, pixel, size)?;
    Some(Anchor {
        place,
        pixel,
        frame: size,
    })
}

/// What the window carries from one frame to the next toward the cameras.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Carried {
    /// The time between drawn frames.
    pub clock: Clock,
    /// The wheel and strategic inputs since the last frame.
    pub pending: Vec<Input>,
    /// The pan keys held now and those tapped since the last drawn frame.
    pub held: Held,
    /// The place the cursor first pointed at in the wheel's gesture.
    pub anchor: Option<Anchor>,
}

/// What a drawn frame applies to the cameras.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraStep {
    /// The inputs gathered for the frame, in order.
    pub inputs: Vec<Input>,
    /// The pan keys held or tapped.
    pub held: Held,
    /// The time to apply, none when no time has passed that counts.
    pub seconds: Option<f32>,
}

/// What a frame did, as the window learns it: it drew an image or it did
/// not.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Image {
    /// The frame plan drew and the surface gave its texture.
    Drawn,
    /// The frame plan did not draw, or the surface gave no texture:
    /// occluded, outdated or lost, retried, or failed.
    None,
}

/// What a frame at `now` seconds does to the cameras' carried state and
/// what it applies to them (REN-154, REN-160): a drawn frame steps with the
/// inputs gathered, the keys held, and the time since the last drawn frame,
/// then forgets the inputs and the taps; a frame that draws no image steps
/// nothing, is told to the clock as skipped, drops its inputs, and ends the
/// anchor, leaving the keys as they were.
#[must_use]
pub fn frame_outcome(
    mut carried: Carried,
    image: Image,
    now: f64,
) -> (Carried, Option<CameraStep>) {
    match image {
        Image::None => {
            carried.clock.skipped();
            carried.pending.clear();
            carried.anchor = None;
            (carried, None)
        }
        Image::Drawn => {
            let seconds = carried.clock.drawn(now);
            let step = CameraStep {
                inputs: std::mem::take(&mut carried.pending),
                held: carried.held,
                seconds,
            };
            carried.held = carried.held.frame_over();
            (carried, Some(step))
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
