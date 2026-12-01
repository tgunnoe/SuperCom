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
    let (_, far) = camera.zoom_range();
    // The distance after `s` steps from the far end is far times 2 to the
    // power 0.4 s.
    camera.zoom(mesh, (d / far).log2() / 0.4, ZoomSpeed::Normal);
    let t = camera.target();
    camera.pan(mesh, x - t[0], z - t[2]);
    camera
}

fn same(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-5 * a.abs().max(b.abs()).max(1.0)
}

/// A frame applied with a fresh anchor, for the cases that do not involve
/// one.
fn apply(
    goal: &mut Camera,
    drawn: &Camera,
    ground: &TerrainMesh,
    size: (u32, u32),
    inputs: &[Input],
    held: Held,
    seconds: Option<f32>,
) {
    let mut anchor = None;
    apply_frame(
        goal,
        drawn,
        ground,
        size,
        FrameInput {
            inputs,
            held,
            seconds,
        },
        &mut anchor,
    );
}

fn wheel(lines: f32, fast: bool, cursor: Option<[f32; 2]>) -> Input {
    Input::Wheel {
        lines,
        fast,
        cursor,
    }
}

/// One line toward the near end multiplies the distance by 2 to the power
/// -0.4, four lines' worth with shift; a fractional wheel is the fraction; a
/// wheel toward the far end goes back; input that is not finite leaves both
/// cameras as they were; and Home sets the goal to the strategic view.
#[test]
fn supercom_frame_inputs_move_the_goal_camera() {
    let mesh = big();
    let drawn = camera_over(&mesh);
    let (near, far) = drawn.zoom_range();
    let range = far - near;
    let run = |input: Input| {
        let mut goal = drawn;
        apply(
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
        (wheel(1.0, false, None), far * 0.757_858),
        (wheel(1.0, true, None), far * 0.329_877),
        (wheel(2.5, false, None), far * 0.5),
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
    apply(
        &mut goal,
        &drawn,
        &mesh,
        SIZE,
        &[wheel(1.0, false, None), wheel(1.0, true, None)],
        Held::default(),
        None,
    );
    assert!((goal.distance() - far * 0.25).abs() <= range * 1e-4);

    // Input that is not finite changes neither camera.
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut goal = at(&mesh, 200.0, 300.0, 300.0);
        let (goal_before, drawn_before) = (goal, drawn);
        apply(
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
    apply(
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

/// One wheel line toward the near end, with the cursor at `cursor`, applied
/// to `goal` with `anchor` held across frames.
fn step_in(
    drawn: &Camera,
    mesh: &TerrainMesh,
    goal: &mut Camera,
    anchor: &mut Option<Anchor>,
    cursor: Option<[f32; 2]>,
) {
    apply_frame(
        goal,
        drawn,
        mesh,
        SIZE,
        FrameInput {
            inputs: &[wheel(1.0, false, cursor)],
            held: Held::default(),
            seconds: None,
        },
        anchor,
    );
}

/// The point where the goal's ray through `pixel` meets the horizontal plane
/// at height `y`, worked from the eye and the pitch alone.
fn meeting(goal: &Camera, pixel: [f32; 2], size: (f32, f32), y: f32) -> [f32; 2] {
    let (sin, cos) = goal.pitch().sin_cos();
    // The lens is 65 degrees wide: tan 32.5 degrees across, and that over
    // the aspect ratio up.
    let tan_half = 0.637_070_26_f32;
    let across = (2.0 * pixel[0] / size.0 - 1.0) * tan_half;
    let up = (1.0 - 2.0 * pixel[1] / size.1) * tan_half / (size.0 / size.1);
    let direction = [across, -sin + up * cos, -cos - up * sin];
    let eye = goal.eye();
    let t = (y - eye[1]) / direction[1];
    [eye[0] + t * direction[0], eye[2] + t * direction[2]]
}

/// The first wheel step toward the near end with a cursor over the ground
/// takes the anchor from the drawn camera's ray and holds the place under
/// the cursor on the goal's own ray, across steps; a cursor that is none,
/// outside the frame, or not finite, and a ray that meets no ground, take
/// none and zoom straight in; a wheel toward the far end ends the anchor and
/// goes straight back; a step count that is not finite leaves it; each other
/// ending of REN-148 (the cursor moving more than 2 pixels, leaving, the
/// focus lost, the size changing, Home, held pan keys moving the goal) ends
/// it, and the next step toward the near end takes a new one.
#[test]
fn supercom_wheel_zooms_toward_the_ground_under_the_cursor() {
    let mesh = mesh_with(1024.0, |_, _| 3);
    let drawn = at(&mesh, 60.0, 300.0, 300.0);
    // One line in from 60 multiplies the distance by 2 to the power -0.4.
    let step = 60.0 * (1.0 - 0.757_858);
    let size = (200.0, 200.0);
    let cursor = [150.0, 60.0];
    let under = drawn
        .cursor_ground(&mesh, cursor, SIZE)
        .unwrap_or([f32::NAN; 3]);
    assert!(under[0].is_finite(), "the cursor is over the ground");

    // The first step takes the anchor, from the drawn camera's ray, and the
    // goal's ray through its pixel meets the place.
    let mut goal = drawn;
    let mut anchor = None;
    step_in(&drawn, &mesh, &mut goal, &mut anchor, Some(cursor));
    let held = anchor.unwrap_or(Anchor {
        place: [f32::NAN; 3],
        pixel: [0.0; 2],
        frame: (0, 0),
    });
    assert_eq!(held.pixel, cursor);
    assert_eq!(held.frame, SIZE);
    assert!(
        (0..3).all(|k| (held.place[k] - under[k]).abs() <= 1e-4),
        "the anchor {:?} is the ground under the cursor {under:?}",
        held.place
    );
    assert!((goal.distance() - (60.0 - step)).abs() <= 1e-3);
    let met = meeting(&goal, cursor, size, held.place[1]);
    assert!(
        (met[0] - under[0]).abs() <= 0.01 && (met[1] - under[2]).abs() <= 0.01,
        "meets {met:?}, anchor {under:?}"
    );
    // A second step holds the same anchor, though the cursor's pixel read
    // one pixel off, and keeps the place under the cursor.
    step_in(&drawn, &mesh, &mut goal, &mut anchor, Some([151.0, 60.5]));
    assert_eq!(anchor, Some(held));
    let met = meeting(&goal, cursor, size, held.place[1]);
    assert!(
        (met[0] - under[0]).abs() <= 0.01 && (met[1] - under[2]).abs() <= 0.01,
        "meets {met:?}, anchor {under:?}"
    );

    straight_zoom_without_an_anchor(&drawn, &mesh, step);

    // A step toward the far end ends the anchor and goes straight back.
    let mut out = goal;
    let mut anchor = Some(held);
    apply_frame(
        &mut out,
        &drawn,
        &mesh,
        SIZE,
        FrameInput {
            inputs: &[wheel(-1.0, false, Some(cursor))],
            held: Held::default(),
            seconds: None,
        },
        &mut anchor,
    );
    let mut back = goal;
    back.zoom(&mesh, 1.0, ZoomSpeed::Normal);
    assert_eq!(out, back);
    assert_eq!(anchor, None, "a step out ends the anchor");

    // A step count that is not finite is no step and leaves the anchor.
    for lines in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for start in [Some(held), None] {
            for at in [cursor, [cursor[0] + 10.0, cursor[1]]] {
                let mut anchor = start;
                let mut goal = drawn;
                apply_frame(
                    &mut goal,
                    &drawn,
                    &mesh,
                    SIZE,
                    FrameInput {
                        inputs: &[wheel(lines, false, Some(at))],
                        held: Held::default(),
                        seconds: None,
                    },
                    &mut anchor,
                );
                assert_eq!(goal, drawn, "{lines} at {at:?} moved the goal");
                assert_eq!(anchor, start, "{lines} at {at:?} changed the anchor");
            }
        }
    }

    endings_of_the_anchor(held, &drawn, &mesh);
    anchor_comes_from_the_drawn_camera(&mesh);
}

/// The anchor is the drawn camera's point under the cursor, not the goal's,
/// when the two stand apart: another target and another distance.
fn anchor_comes_from_the_drawn_camera(mesh: &TerrainMesh) {
    let drawn = at(mesh, 60.0, 300.0, 300.0);
    let mut goal = at(mesh, 100.0, 700.0, 650.0);
    let cursor = [150.0, 60.0];
    let from_drawn = drawn
        .cursor_ground(mesh, cursor, SIZE)
        .unwrap_or([f32::NAN; 3]);
    let from_goal = goal
        .cursor_ground(mesh, cursor, SIZE)
        .unwrap_or([f32::NAN; 3]);
    assert!(
        (from_drawn[0] - from_goal[0]).abs() > 10.0,
        "the two cameras see different ground under the cursor"
    );
    let mut anchor = None;
    step_in(&drawn, mesh, &mut goal, &mut anchor, Some(cursor));
    let place = anchor.map_or([f32::NAN; 3], |a| a.place);
    assert!(
        (0..3).all(|k| (place[k] - from_drawn[k]).abs() <= 1e-4),
        "the anchor {place:?} is the drawn camera's {from_drawn:?}, not the goal's {from_goal:?}"
    );
}

/// The endings of the anchor that are not a wheel step: Home, held keys
/// that move the goal, and the window's events; and a new anchor after
/// each.
fn endings_of_the_anchor(held: Anchor, drawn: &Camera, mesh: &TerrainMesh) {
    // Home, and held pan keys that move the goal, end it.
    let mut anchor = Some(held);
    let mut goal = *drawn;
    apply_frame(
        &mut goal,
        drawn,
        mesh,
        SIZE,
        FrameInput {
            inputs: &[Input::Strategic],
            held: Held::default(),
            seconds: None,
        },
        &mut anchor,
    );
    assert_eq!(anchor, None, "Home ends the anchor");
    let mut anchor = Some(held);
    let mut goal = *drawn;
    apply_frame(
        &mut goal,
        drawn,
        mesh,
        SIZE,
        FrameInput {
            inputs: &[],
            held: Held::default().after(KeyChange::Press(Direction::East)),
            seconds: Some(0.1),
        },
        &mut anchor,
    );
    assert_eq!(anchor, None, "a pan key moving the goal ends the anchor");
    let mut anchor = Some(held);
    apply_frame(
        &mut goal,
        drawn,
        mesh,
        SIZE,
        FrameInput {
            inputs: &[],
            held: Held::default(),
            seconds: Some(0.1),
        },
        &mut anchor,
    );
    assert_eq!(anchor, Some(held), "no key held moves nothing");

    // The window's events: the cursor within 2 pixels keeps it, farther, or
    // leaving, or the focus lost, or another size, ends it.
    let kept = |event| anchor_after(Some(held), event);
    assert_eq!(kept(Event::CursorMoved([151.0, 61.0])), Some(held));
    assert_eq!(kept(Event::CursorMoved([152.0, 60.0])), Some(held));
    assert_eq!(kept(Event::CursorMoved([152.1, 60.0])), None);
    assert_eq!(kept(Event::CursorMoved([150.0, 57.9])), None);
    assert_eq!(kept(Event::CursorLeft), None);
    assert_eq!(kept(Event::FocusLost), None);
    assert_eq!(kept(Event::Resized((300, 200))), None);
    assert_eq!(kept(Event::Resized(SIZE)), Some(held));
    assert_eq!(anchor_after(None, Event::CursorLeft), None);

    // After each ending the next step toward the near end takes a new
    // anchor at that step's cursor.
    let elsewhere = [40.0, 100.0];
    for ended in [
        anchor_after(Some(held), Event::CursorLeft),
        anchor_after(Some(held), Event::FocusLost),
        anchor_after(Some(held), Event::Resized((300, 200))),
        anchor_after(Some(held), Event::CursorMoved([200.0, 100.0])),
    ] {
        let mut goal = *drawn;
        let mut anchor = ended;
        step_in(drawn, mesh, &mut goal, &mut anchor, Some(elsewhere));
        assert_eq!(anchor.map(|a| a.pixel), Some(elsewhere));
    }
    // A wheel whose cursor reads more than 2 pixels from the anchor's pixel
    // takes a new anchor at that step.
    let mut goal = *drawn;
    let mut anchor = Some(held);
    step_in(drawn, mesh, &mut goal, &mut anchor, Some(elsewhere));
    assert_eq!(anchor.map(|a| a.pixel), Some(elsewhere));
}
/// A cursor that is none, outside the frame, or not finite, and a ray over
/// no ground, take no anchor and zoom straight in.
fn straight_zoom_without_an_anchor(drawn: &Camera, mesh: &TerrainMesh, step: f32) {
    // No cursor, or one outside the frame, or one that is not finite, zooms
    // straight in and takes no anchor.
    let mut plain = *drawn;
    plain.zoom(mesh, 1.0, ZoomSpeed::Normal);
    for cursor in [
        None,
        Some([-5.0, 60.0]),
        Some([f32::NAN, 1.0]),
        Some([150.0, 200.5]),
    ] {
        let mut goal = *drawn;
        let mut anchor = None;
        step_in(drawn, mesh, &mut goal, &mut anchor, cursor);
        assert_eq!(anchor, None, "{cursor:?} took an anchor");
        let t = goal.target();
        assert!(
            (t[0] - 300.0).abs() <= 1e-3 && (t[2] - 300.0).abs() <= 1e-3,
            "{cursor:?} moved the target to {t:?}"
        );
        assert!((goal.distance() - (60.0 - step)).abs() <= 1e-3);
    }
    // A ray that meets no ground takes none: the top pixel from the north
    // edge looks out of the map.
    let edge = at(mesh, 60.0, 500.0, 0.0);
    assert!(edge.cursor_ground(mesh, [100.0, 0.0], SIZE).is_none());
    let mut goal = edge;
    let mut anchor = None;
    step_in(&edge, mesh, &mut goal, &mut anchor, Some([100.0, 0.0]));
    let mut straight = edge;
    straight.zoom(mesh, -1.0, ZoomSpeed::Normal);
    assert_eq!(goal, straight, "a ray over no ground zooms straight in");
    assert_eq!(anchor, None);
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
        apply(&mut goal, &drawn, &mesh, SIZE, &[], held, seconds);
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
    assert!(set_aspects(&mut a, &mut b, &mesh, 2.0).is_ok());
    assert!((a.zoom_range().1 - b.zoom_range().1).abs() <= 1e-3);
    assert!(
        (a.zoom_range().1 - 2.0 * 512.0 / 0.637_070_26).abs() <= 1.0,
        "a screen twice as wide as high needs twice the distance: {}",
        a.zoom_range().1
    );
    let (a_before, b_before) = (a, b);
    assert!(set_aspects(&mut a, &mut b, &mesh, f32::NAN).is_err());
    assert_eq!((a, b), (a_before, b_before));
}

/// What `frame_outcome` makes of one frame at `now`: whether it steps the
/// cameras and the seconds it applies, and the carried state it leaves.
fn frame_at(carried: &mut Carried, image: Image, now: f64) -> (bool, Option<f32>) {
    let (after, step) = frame_outcome(std::mem::take(carried), image, now);
    *carried = after;
    (step.is_some(), step.and_then(|step| step.seconds))
}

/// The time a drawn frame applies is the time since the previous drawn
/// frame, capped at 0.25 seconds: none for the first drawn frame, none for
/// the one after a frame that drew no image, none for a clock that went
/// backwards, and 0.25 for a frame longer than that.
#[test]
fn supercom_clock_applies_the_time_since_the_previous_drawn_frame() {
    let mut carried = Carried::default();
    assert_eq!(frame_at(&mut carried, Image::Drawn, 0.0), (true, None));
    let second = frame_at(&mut carried, Image::Drawn, 0.016);
    assert!(
        second.0 && second.1.is_some_and(|t| (t - 0.016).abs() <= 1e-6),
        "{second:?}"
    );
    // A frame whose texture was not acquired applies nothing and is told to
    // the clock as skipped: the next drawn frame has no time, and the one
    // after it has its own.
    assert_eq!(frame_at(&mut carried, Image::None, 0.5), (false, None));
    assert_eq!(frame_at(&mut carried, Image::Drawn, 1.0), (true, None));
    let after = frame_at(&mut carried, Image::Drawn, 1.016);
    assert!(
        after.0 && after.1.is_some_and(|t| (t - 0.016).abs() <= 1e-6),
        "{after:?}"
    );
    // A stall is capped, however long.
    let capped = frame_at(&mut carried, Image::Drawn, 3.0);
    assert_eq!(capped, (true, Some(0.25)), "a frame of 1.984 seconds");
    let exact = frame_at(&mut carried, Image::Drawn, 3.25);
    assert_eq!(exact, (true, Some(0.25)), "a frame of 0.25 seconds");
    // Two frames that drew no image are as one.
    assert_eq!(frame_at(&mut carried, Image::None, 4.0), (false, None));
    assert_eq!(frame_at(&mut carried, Image::None, 4.1), (false, None));
    assert_eq!(frame_at(&mut carried, Image::Drawn, 5.0), (true, None));
    // A clock that went backwards gives no time.
    assert_eq!(frame_at(&mut carried, Image::Drawn, 4.0), (true, None));

    // The clock itself: the same rule, a frame of 0.484 seconds capped.
    let mut clock = Clock::default();
    assert_eq!(clock.drawn(10.0), None);
    assert_eq!(clock.drawn(10.5), Some(0.25));
    assert!(
        clock
            .drawn(10.516)
            .is_some_and(|t| (t - 0.016).abs() <= 1e-4)
    );
    clock.skipped();
    assert_eq!(clock.drawn(60.0), None, "a window minimized does not jump");
}

/// A frame that draws no image changes neither camera: it applies no step,
/// is told to the clock as skipped, drops the inputs gathered for it, and
/// ends the anchor, while the keys held and tapped stay as they were; a
/// held key across a skipped stretch moves the goal by nothing on return
/// and then at its rate; a wheel gathered before a drawn frame is applied by
/// it, and one gathered before a frame that draws no image is not applied by
/// the next drawn frame.
#[test]
fn supercom_a_frame_that_draws_no_image_changes_neither_camera_and_drops_its_inputs() {
    let mesh = big();
    let drawn = at(&mesh, 200.0, 500.0, 500.0);
    let anchor = Anchor {
        place: [500.0, 3.0, 500.0],
        pixel: [100.0, 100.0],
        frame: SIZE,
    };
    let east = Held::default().after(KeyChange::Press(Direction::East));
    let mut carried = Carried {
        pending: vec![wheel(1.0, false, Some([100.0, 100.0])), Input::Strategic],
        held: east,
        anchor: Some(anchor),
        ..Carried::default()
    };
    // The frame draws no image: no step, the inputs dropped, the anchor
    // ended, the keys and the taps as they were.
    let (after, step) = frame_outcome(carried.clone(), Image::None, 0.5);
    assert_eq!(step, None);
    assert_eq!(after.pending, Vec::new());
    assert_eq!(after.anchor, None);
    assert_eq!(after.held, east);
    // The next drawn frame applies none of them and no time.
    let (_, step) = frame_outcome(after, Image::Drawn, 1.0);
    assert_eq!(
        step,
        Some(CameraStep {
            inputs: Vec::new(),
            held: east,
            seconds: None
        })
    );

    // A wheel gathered before a drawn frame is applied by it, and the taps
    // are ended by it.
    carried.clock = Clock::default();
    let (after, step) = frame_outcome(carried.clone(), Image::Drawn, 0.0);
    let step = step.unwrap_or(CameraStep {
        inputs: Vec::new(),
        held: Held::default(),
        seconds: None,
    });
    assert_eq!(step.inputs, carried.pending);
    assert_eq!(after.pending, Vec::new());
    assert_eq!(after.held, east.frame_over());
    assert_eq!(after.anchor, Some(anchor), "a drawn frame keeps the anchor");

    // A key held from 0.016 to 1.016 moves the goal by nothing on return,
    // and then at the rate for 0.016 seconds.
    let mut carried = Carried {
        held: east,
        ..Carried::default()
    };
    let mut goal = drawn;
    let mut taken = None;
    for (at, (image, now)) in [
        (Image::Drawn, 0.0),
        (Image::Drawn, 0.016),
        (Image::None, 0.5),
        (Image::Drawn, 1.016),
        (Image::Drawn, 1.032),
    ]
    .into_iter()
    .enumerate()
    {
        let (after, step) = frame_outcome(carried, image, now);
        carried = after;
        if let Some(step) = step {
            let mut anchor = carried.anchor;
            apply_frame(
                &mut goal,
                &drawn,
                &mesh,
                SIZE,
                FrameInput {
                    inputs: &step.inputs,
                    held: step.held,
                    seconds: step.seconds,
                },
                &mut anchor,
            );
            if at == 3 {
                taken = Some(goal.target()[0]);
            }
        }
    }
    // The return frame moved it by nothing past the first two frames'
    // 0.016 seconds (1.0 x 200 x 0.016 = 3.2 east).
    assert!(
        taken.is_some_and(|x| (x - 503.2).abs() <= 1e-3),
        "on return the goal stood at {taken:?}"
    );
    // Then 0.016 seconds more at the rate.
    assert!(
        (goal.target()[0] - 506.4).abs() <= 1e-3,
        "{:?}",
        goal.target()
    );
}
