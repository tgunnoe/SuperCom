use super::*;
use supercom_render::ZoomSpeed;
use supercom_scmap::{Heightmap, Map};

/// A map of 16 by 16 cells over `extent` world units a side whose elevation
/// at column `i`, row `j` is `height(i, j)`.
fn mesh_with(extent: f32, height: impl Fn(i16, i16) -> i16) -> TerrainMesh {
    let mut samples = Vec::new();
    for j in 0..=16_i16 {
        for i in 0..=16_i16 {
            samples.push(height(i, j));
        }
    }
    let map = Map {
        width: extent,
        height: extent,
        version: 60,
        preview: Vec::new(),
        heightmap: Heightmap {
            width: 16,
            height: 16,
            scale: 1.0,
            samples,
        },
        strata: Vec::new(),
        water: None,
        terrain_program: String::new(),
        low_mask: Vec::new(),
        high_mask: Vec::new(),
    };
    TerrainMesh::build(&map).expect("the grid builds")
}

/// A map 1024 units a side, flat at 3 except a vertex at 40.
fn big() -> TerrainMesh {
    mesh_with(1024.0, |i, j| if (i, j) == (0, 0) { 40 } else { 3 })
}

const SIZE: (u32, u32) = (200, 200);

fn camera_over(mesh: &TerrainMesh) -> Camera {
    Camera::for_mesh(mesh, 1.0).expect("the camera builds")
}

/// A camera at distance `d` with its target at `(x, z)`.
fn at(mesh: &TerrainMesh, d: f32, x: f32, z: f32) -> Camera {
    let mut camera = camera_over(mesh);
    let (near, far) = camera.zoom_range();
    camera.zoom(mesh, (d - far) / (0.02 * (far - near)), ZoomSpeed::Normal);
    let t = camera.target();
    camera.pan(mesh, x - t[0], z - t[2]);
    camera
}

fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-5 * a.abs().max(b.abs()).max(1.0)
}

fn wheel(lines: f32, fast: bool, cursor: Option<[f32; 2]>) -> Input {
    Input::Wheel {
        lines,
        fast,
        cursor,
    }
}

/// One line toward the near end is one step of 0.02 of the zoom range, 0.08
/// with shift; a fractional wheel is the fraction; a wheel toward the far end
/// goes back; input that is not finite leaves both cameras as they were; and
/// Home sets the goal to the strategic view.
#[test]
fn supercom_frame_inputs_move_the_goal_camera() {
    let mesh = big();
    let drawn = camera_over(&mesh);
    let (near, far) = drawn.zoom_range();
    let range = far - near;
    let run = |input: Input| {
        let mut goal = drawn;
        apply_frame(
            &mut goal,
            &drawn,
            &mesh,
            SIZE,
            &[input],
            Held::default(),
            None,
        );
        goal
    };
    for (input, want) in [
        (wheel(1.0, false, None), far - 0.02 * range),
        (wheel(1.0, true, None), far - 0.08 * range),
        (wheel(2.5, false, None), far - 0.05 * range),
        (wheel(-1.0, false, None), far),
    ] {
        let goal = run(input);
        assert!(
            (goal.distance() - want).abs() <= range * 1e-4,
            "{input:?}: distance {} against {want}",
            goal.distance()
        );
    }
    // Two wheel inputs of one frame apply in order.
    let mut goal = drawn;
    apply_frame(
        &mut goal,
        &drawn,
        &mesh,
        SIZE,
        &[wheel(1.0, false, None), wheel(1.0, true, None)],
        Held::default(),
        None,
    );
    assert!((goal.distance() - (far - 0.10 * range)).abs() <= range * 1e-4);

    // Input that is not finite changes neither camera.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut goal = at(&mesh, 200.0, 300.0, 300.0);
        let (goal_before, drawn_before) = (goal, drawn);
        apply_frame(
            &mut goal,
            &drawn,
            &mesh,
            SIZE,
            &[wheel(bad, false, None), wheel(bad, true, Some([1.0, 1.0]))],
            Held::default(),
            Some(bad),
        );
        assert_eq!(goal, goal_before, "a wheel of {bad} moved the goal");
        assert_eq!(drawn, drawn_before);
        let mut gliding = drawn;
        glide(&mut gliding, &goal, &mesh, Some(bad));
        assert_eq!(
            gliding, drawn_before,
            "a time of {bad} moved the drawn camera"
        );
    }

    // Home goes to the strategic view over the map's centre.
    let mut goal = at(&mesh, 100.0, 300.0, 200.0);
    apply_frame(
        &mut goal,
        &drawn,
        &mesh,
        SIZE,
        &[Input::Strategic],
        Held::default(),
        None,
    );
    assert!((goal.distance() - far).abs() <= far * 1e-5);
    assert!((goal.target()[0] - 512.0).abs() <= 1e-3);
    assert!((goal.target()[2] - 512.0).abs() <= 1e-3);
}

/// A wheel step toward the near end with the cursor over the ground moves
/// the goal's target toward the ground under the cursor, by 0.5 of the share
/// of the distance covered, the ray taken from the drawn camera; a cursor
/// that is not in the frame zooms straight in; a step out ignores it.
#[test]
fn supercom_wheel_zooms_toward_the_ground_under_the_cursor() {
    let mesh = mesh_with(1024.0, |_, _| 3);
    let drawn = at(&mesh, 60.0, 300.0, 300.0);
    let (near, far) = drawn.zoom_range();
    let step = 0.02 * (far - near);
    // The ground under the cursor, from the drawn camera's own ray.
    let under = drawn.cursor_ground(&mesh, [150.0, 60.0], SIZE);
    assert!(under.is_some(), "the cursor is over the ground");
    let under = under.unwrap_or([0.0; 3]);

    let mut goal = drawn;
    apply_frame(
        &mut goal,
        &drawn,
        &mesh,
        SIZE,
        &[wheel(1.0, false, Some([150.0, 60.0]))],
        Held::default(),
        None,
    );
    let covered = step / 60.0;
    let want = (
        300.0 + 0.5 * covered * (under[0] - 300.0),
        300.0 + 0.5 * covered * (under[2] - 300.0),
    );
    let t = goal.target();
    assert!((goal.distance() - (60.0 - step)).abs() <= 1e-3);
    assert!(
        (t[0] - want.0).abs() <= 2e-3 && (t[2] - want.1).abs() <= 2e-3,
        "target {t:?}, want {want:?}"
    );
    assert!(
        t[0] > 300.0 && t[2] < 300.0,
        "toward the cursor, north-east"
    );

    // No cursor, or one outside the frame, zooms straight in.
    for cursor in [
        None,
        Some([-5.0, 60.0]),
        Some([f32::NAN, 1.0]),
        Some([150.0, 200.5]),
    ] {
        let mut goal = drawn;
        apply_frame(
            &mut goal,
            &drawn,
            &mesh,
            SIZE,
            &[wheel(1.0, false, cursor)],
            Held::default(),
            None,
        );
        let t = goal.target();
        assert!(
            (t[0] - 300.0).abs() <= 1e-3 && (t[2] - 300.0).abs() <= 1e-3,
            "{cursor:?} moved the target to {t:?}"
        );
        assert!((goal.distance() - (60.0 - step)).abs() <= 1e-3);
    }

    // A step toward the far end ignores the cursor.
    let mut out = drawn;
    apply_frame(
        &mut out,
        &drawn,
        &mesh,
        SIZE,
        &[wheel(-1.0, false, Some([150.0, 60.0]))],
        Held::default(),
        None,
    );
    let mut straight = drawn;
    straight.zoom(&mesh, 1.0, ZoomSpeed::Normal);
    assert_eq!(out, straight);

    // The ray is the drawn camera's, not the goal's: the goal elsewhere
    // does not change which ground the cursor is over.
    let mut elsewhere = at(&mesh, 60.0, 700.0, 700.0);
    apply_frame(
        &mut elsewhere,
        &drawn,
        &mesh,
        SIZE,
        &[wheel(1.0, false, Some([150.0, 60.0]))],
        Held::default(),
        None,
    );
    assert!(
        (elsewhere.target()[0] - (700.0 + 0.5 * covered * (under[0] - 700.0))).abs() <= 2e-3,
        "{:?}",
        elsewhere.target()
    );
}

/// Which pan keys are held after a press, a release, a repeat, and a loss
/// of focus; a key tapped between two frames still counts for the next one;
/// opposite keys cancel and two directions add.
#[test]
fn supercom_held_keys_follow_press_release_repeat_and_focus() {
    use Direction::{East, North, South, West};
    let none = Held::default();
    assert_eq!(none.axes(), (0.0, 0.0));
    // A press holds; the repeats of a held key add nothing.
    let held = none.after(KeyChange::Press(East));
    assert_eq!(held.axes(), (1.0, 0.0));
    assert_eq!(
        held.after(KeyChange::Repeat(East)),
        held,
        "a repeat adds nothing"
    );
    assert_eq!(held.after(KeyChange::Repeat(East)).axes(), (1.0, 0.0));
    assert_eq!(held.after(KeyChange::Press(East)).axes(), (1.0, 0.0));
    // A repeat of a key that is not down holds nothing.
    assert_eq!(none.after(KeyChange::Repeat(North)).axes(), (0.0, 0.0));
    // A release stops the motion once the frame has used the tap.
    let released = held.after(KeyChange::Release(East));
    assert_eq!(released.axes(), (1.0, 0.0), "the tap is for the next frame");
    assert_eq!(released.frame_over().axes(), (0.0, 0.0));
    // Held across a frame, then released: nothing is left.
    assert_eq!(
        held.frame_over().axes(),
        (1.0, 0.0),
        "a key still down stays held"
    );
    assert_eq!(
        held.frame_over().after(KeyChange::Release(East)).axes(),
        (0.0, 0.0)
    );
    // Opposite keys cancel; two directions add.
    let both = none
        .after(KeyChange::Press(West))
        .after(KeyChange::Press(East));
    assert_eq!(both.axes(), (0.0, 0.0));
    let diagonal = none
        .after(KeyChange::Press(North))
        .after(KeyChange::Press(East));
    assert_eq!(diagonal.axes(), (1.0, -1.0));
    assert_eq!(
        diagonal.after(KeyChange::Press(South)).axes(),
        (1.0, 0.0),
        "north and south cancel, east stays"
    );
    // Losing the focus releases every key, taps included.
    let lost = diagonal
        .after(KeyChange::Press(West))
        .after(KeyChange::FocusLost);
    assert_eq!(lost.axes(), (0.0, 0.0));
    assert_eq!(lost.frame_over(), Held::default());

    // The window's key events as changes.
    assert_eq!(
        key_change(ElementState::Pressed, false, North),
        KeyChange::Press(North)
    );
    assert_eq!(
        key_change(ElementState::Pressed, true, North),
        KeyChange::Repeat(North)
    );
    assert_eq!(
        key_change(ElementState::Released, false, West),
        KeyChange::Release(West)
    );
    assert_eq!(
        key_change(ElementState::Released, true, West),
        KeyChange::Release(West),
        "a release is a release"
    );
}

/// A held key moves the goal's target by 1.0 times the goal's distance in
/// a second, each held direction; two steps equal one of their sum; a
/// zero time, no time, and a time that is not finite move nothing; a tap
/// moves it for one frame's time.
#[test]
fn supercom_held_pan_moves_the_goal_at_a_steady_rate() {
    use Direction::{East, North, South};
    let mesh = big();
    let drawn = camera_over(&mesh);
    let start = at(&mesh, 200.0, 500.0, 500.0);
    let run = |held: Held, seconds: Option<f32>, from: Camera| {
        let mut goal = from;
        apply_frame(&mut goal, &drawn, &mesh, SIZE, &[], held, seconds);
        goal
    };
    let east = Held::default().after(KeyChange::Press(East));
    let moved = run(east, Some(0.1), start);
    // 1.0 x 200 x 0.1 = 20 units east.
    assert!(
        (moved.target()[0] - 520.0).abs() <= 1e-3 && (moved.target()[2] - 500.0).abs() <= 1e-3,
        "{:?}",
        moved.target()
    );
    assert!((moved.distance() - 200.0).abs() <= 1e-3);
    // Two directions add, each at the full rate.
    let north_east = east.after(KeyChange::Press(North));
    let both = run(north_east, Some(0.05), start);
    assert!(
        (both.target()[0] - 510.0).abs() <= 1e-3 && (both.target()[2] - 490.0).abs() <= 1e-3,
        "{:?}",
        both.target()
    );
    // Opposite keys cancel.
    let cancelled = run(
        Held::default()
            .after(KeyChange::Press(North))
            .after(KeyChange::Press(South)),
        Some(0.5),
        start,
    );
    assert_eq!(cancelled.target(), start.target());

    // Two steps equal one step of the sum, within 1e-5.
    for (t1, t2) in [(0.016, 0.02), (0.1, 0.03), (0.002, 0.2)] {
        let twice = run(east, Some(t2), run(east, Some(t1), start));
        let once = run(east, Some(t1 + t2), start);
        assert!(
            same(twice.target()[0], once.target()[0]) && same(twice.target()[2], once.target()[2]),
            "{:?} against {:?}",
            twice.target(),
            once.target()
        );
    }

    // A zero time, no time, and a time that is not finite move nothing.
    for seconds in [
        Some(0.0),
        None,
        Some(f32::NAN),
        Some(f32::INFINITY),
        Some(-0.1),
    ] {
        assert_eq!(
            run(east, seconds, start),
            start,
            "{seconds:?} moved the goal"
        );
    }
    // Nothing held moves nothing.
    assert_eq!(run(Held::default(), Some(0.5), start), start);

    // A key pressed and released between two frames moves the goal for the
    // next frame's time, and for none when that time is none.
    let tapped = Held::default()
        .after(KeyChange::Press(East))
        .after(KeyChange::Release(East));
    let by_tap = run(tapped, Some(0.1), start);
    assert!((by_tap.target()[0] - 520.0).abs() <= 1e-3);
    assert_eq!(
        run(tapped, None, start),
        start,
        "a tap with no time moves nothing"
    );
    assert_eq!(
        run(tapped.frame_over(), Some(0.1), start),
        start,
        "the tap is used up by the frame"
    );
}

/// The drawn camera approaches the goal by one shared fraction of the
/// difference, 1 - exp(-dt / 0.08), in a drawn frame's time and not
/// without one.
#[test]
fn supercom_glide_brings_the_drawn_camera_to_the_goal() {
    let mesh = big();
    let start = at(&mesh, 300.0, 400.0, 400.0);
    let goal = at(&mesh, 200.0, 500.0, 450.0);
    // No time: the drawn camera stays.
    let mut stays = start;
    glide(&mut stays, &goal, &mesh, None);
    assert_eq!(stays, start);
    // One time constant covers 0.632121 of the way.
    let mut one = start;
    glide(&mut one, &goal, &mesh, Some(0.08));
    assert!((one.distance() - (300.0 - 100.0 * 0.632_120_6)).abs() <= 0.05);
    assert!((one.target()[0] - (400.0 + 100.0 * 0.632_120_6)).abs() <= 0.05);
    assert!((one.target()[2] - (400.0 + 50.0 * 0.632_120_6)).abs() <= 0.05);
    // Two steps equal one of the sum.
    let (mut two, mut sum) = (start, start);
    glide(&mut two, &goal, &mesh, Some(0.03));
    glide(&mut two, &goal, &mesh, Some(0.05));
    glide(&mut sum, &goal, &mesh, Some(0.08));
    assert!(same(two.distance(), sum.distance()));
    assert!(same(two.target()[0], sum.target()[0]) && same(two.target()[2], sum.target()[2]));
    // A zero time changes nothing and a long one arrives.
    let mut zero = start;
    glide(&mut zero, &goal, &mesh, Some(0.0));
    assert_eq!(zero, start);
    let mut long = start;
    glide(&mut long, &goal, &mesh, Some(1000.0));
    assert!((long.distance() - 200.0).abs() <= 1e-3);
    assert!((long.target()[0] - 500.0).abs() <= 1e-2);

    // Both cameras take a new aspect ratio together; a refusal leaves
    // both as they were.
    let (mut a, mut b) = (goal, start);
    assert!(set_aspects(&mut a, &mut b, &mesh, 0.5).is_ok());
    assert!((a.zoom_range().1 - b.zoom_range().1).abs() <= 1e-3);
    assert!(
        (a.zoom_range().1 - 2.0 * 512.0 / 0.414_213_57).abs() <= 1.0,
        "a tall screen needs twice the distance: {}",
        a.zoom_range().1
    );
    let (a_before, b_before) = (a, b);
    assert!(set_aspects(&mut a, &mut b, &mesh, f32::NAN).is_err());
    assert_eq!((a, b), (a_before, b_before));
}

/// A frame that draws nothing changes neither camera and the time applied
/// in a drawn frame is the time since the previous drawn frame, none for
/// the first and for the one after a frame that drew nothing.
#[test]
fn supercom_clock_applies_the_time_since_the_previous_drawn_frame() {
    let mut clock = Clock::default();
    assert_eq!(clock.drawn(10.0), None, "the first drawn frame has no time");
    let second = clock.drawn(10.016);
    assert!(
        second.is_some_and(|t| (t - 0.016).abs() <= 1e-4),
        "{second:?}"
    );
    let third = clock.drawn(10.5);
    assert!(
        third.is_some_and(|t| (t - 0.484).abs() <= 1e-4),
        "{third:?}"
    );
    // A frame not drawn: the next drawn frame has no time, and the one
    // after it has its own.
    clock.skipped();
    assert_eq!(clock.drawn(60.0), None, "a window minimized does not jump");
    let after = clock.drawn(60.01);
    assert!(after.is_some_and(|t| (t - 0.01).abs() <= 1e-4), "{after:?}");
    // Two skipped frames are as one.
    clock.skipped();
    clock.skipped();
    assert_eq!(clock.drawn(61.0), None);
    // A clock that went backwards gives no time.
    assert_eq!(clock.drawn(60.0), None);
}
