use super::*;
use winit::dpi::PhysicalPosition;

fn wheel(lines: f32, fast: bool) -> Input {
    Input::Wheel {
        lines,
        fast,
        cursor: None,
    }
}

/// The wheel's pixel and line deltas, the cursor it carries, and the keys
/// (the frame step that applies them is in `motion`).
#[test]
fn supercom_input_drives_the_camera() {
    // A pixel-delta wheel is 40 pixels to the line, fractionally.
    assert_eq!(
        wheel_input(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, 40.0)),
            false,
            None
        ),
        wheel(1.0, false)
    );
    assert_eq!(
        wheel_input(
            MouseScrollDelta::PixelDelta(PhysicalPosition::new(0.0, -10.0)),
            true,
            None
        ),
        wheel(-0.25, true)
    );
    assert_eq!(
        wheel_input(MouseScrollDelta::LineDelta(0.0, 2.0), false, None),
        wheel(2.0, false)
    );
    assert_eq!(
        wheel_input(MouseScrollDelta::LineDelta(3.0, 0.0), false, None),
        wheel(0.0, false),
        "only the vertical delta zooms"
    );
    // The cursor's pixel travels with the wheel.
    assert_eq!(
        wheel_input(
            MouseScrollDelta::LineDelta(0.0, 1.0),
            false,
            Some([12.0, 34.5])
        ),
        Input::Wheel {
            lines: 1.0,
            fast: false,
            cursor: Some([12.0, 34.5])
        }
    );
    assert_eq!(
        cursor_pixel(PhysicalPosition::new(640.0, 359.5)),
        [640.0, 359.5]
    );

    // WASD and the arrows are the pan keys, Home the strategic view,
    // Escape closes, and any other key is nothing.
    for (code, key) in [
        (KeyCode::KeyW, Key::Pan(Direction::North)),
        (KeyCode::ArrowUp, Key::Pan(Direction::North)),
        (KeyCode::KeyS, Key::Pan(Direction::South)),
        (KeyCode::ArrowDown, Key::Pan(Direction::South)),
        (KeyCode::KeyA, Key::Pan(Direction::West)),
        (KeyCode::ArrowLeft, Key::Pan(Direction::West)),
        (KeyCode::KeyD, Key::Pan(Direction::East)),
        (KeyCode::ArrowRight, Key::Pan(Direction::East)),
        (KeyCode::Home, Key::Strategic),
        (KeyCode::Escape, Key::Close),
    ] {
        assert_eq!(key_input(code), Some(key), "{code:?}");
    }
    assert_eq!(key_input(KeyCode::KeyQ), None);
}
