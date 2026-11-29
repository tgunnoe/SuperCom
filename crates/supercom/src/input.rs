//! Window input as the binary's own small types: the inputs the cameras act on, and what a physical key stands for.

use winit::event::MouseScrollDelta;
use winit::keyboard::KeyCode;

/// Pixels of a pixel-delta wheel that make one line.
pub const PIXELS_PER_LINE: f32 = 40.0;

/// A pan direction on the map.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Direction {
    /// Decreasing z.
    North,
    /// Increasing z.
    South,
    /// Decreasing x.
    West,
    /// Increasing x.
    East,
}

/// One input the cameras act on, applied in a drawn frame's step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// The wheel turned; a positive line count means away from the user.
    Wheel {
        /// Lines turned, fractional for a pixel-delta wheel.
        lines: f32,
        /// Whether shift was held.
        fast: bool,
        /// The cursor's pixel in the frame when the wheel turned, or none
        /// when the window knew no cursor position.
        cursor: Option<[f32; 2]>,
    },
    /// The strategic view key.
    Strategic,
}

/// What a physical key stands for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Key {
    /// A pan key, held to move the goal.
    Pan(Direction),
    /// The strategic view key.
    Strategic,
    /// The close key.
    Close,
}

/// The input for a wheel event with the cursor at `cursor`.
#[must_use]
pub fn wheel_input(delta: MouseScrollDelta, fast: bool, cursor: Option<[f32; 2]>) -> Input {
    let lines = match delta {
        MouseScrollDelta::LineDelta(_, y) => y,
        MouseScrollDelta::PixelDelta(position) => narrow(position.y) / PIXELS_PER_LINE,
    };
    Input::Wheel {
        lines,
        fast,
        cursor,
    }
}

/// A cursor position in physical pixels as the pair the cameras take.
#[must_use]
pub fn cursor_pixel(position: winit::dpi::PhysicalPosition<f64>) -> [f32; 2] {
    [narrow(position.x), narrow(position.y)]
}

/// A pixel offset as `f32`; a touchpad's offsets are far inside its range.
#[expect(
    clippy::cast_possible_truncation,
    reason = "a pixel offset is a few thousand at most"
)]
fn narrow(pixels: f64) -> f32 {
    pixels as f32
}

/// What a physical key stands for, if anything.
#[must_use]
pub fn key_input(code: KeyCode) -> Option<Key> {
    Some(match code {
        KeyCode::KeyW | KeyCode::ArrowUp => Key::Pan(Direction::North),
        KeyCode::KeyS | KeyCode::ArrowDown => Key::Pan(Direction::South),
        KeyCode::KeyA | KeyCode::ArrowLeft => Key::Pan(Direction::West),
        KeyCode::KeyD | KeyCode::ArrowRight => Key::Pan(Direction::East),
        KeyCode::Home => Key::Strategic,
        KeyCode::Escape => Key::Close,
        _ => return None,
    })
}

#[cfg(test)]
mod tests;
