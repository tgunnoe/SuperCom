//! Hermetic behaviour of `supercom-render` over maps built in code. No game
//! is needed and nothing is drawn: every test builds a synthetic heightmap
//! and checks the grid, the water plane, the camera, or the shading against
//! a computation written here independently of the crate.

mod common;

use common::{
    clip, close, cross, dot, finite_matrix, flat_map, frame, grid_map, length, mesh_over, ok,
    pan_to, peak_mesh, projects_inside, set_distance, sub, to_usize, unit, with_water,
};
use supercom_render::{
    Anchor, Camera, Error, Instance, LIGHT_DIRECTION, Model, Style, TerrainMesh, WaterPlane,
    ZoomSpeed, check_instances, check_model, grid_vertex_count, instances_fit, model_fits,
    normalize_height, placement, shade, shade_lit, surface_format,
};

/// The relative tolerance the camera clauses state for inside-the-view tests.
const TOL: f32 = 1e-4;

fn triangles(mesh: &TerrainMesh) -> Vec<[[f32; 3]; 3]> {
    mesh.indices
        .chunks_exact(3)
        .map(|t| {
            [
                mesh.positions[to_usize(t[0])],
                mesh.positions[to_usize(t[1])],
                mesh.positions[to_usize(t[2])],
            ]
        })
        .collect()
}

fn triangle_normal(t: &[[f32; 3]; 3]) -> [f32; 3] {
    cross(sub(t[1], t[0]), sub(t[2], t[0]))
}

// REN-001
#[test]
fn render_elevation_is_sample_times_scale() {
    let samples: [i16; 9] = [0, 1, 2, 3, -4, 5, 100, 200, 32767];
    let map = grid_map(2, 2, 2.0, 2.0, 0.5, |i, j| {
        samples[usize::from(j) * 3 + usize::from(i)]
    });
    let mesh = ok(TerrainMesh::build(&map));
    assert_eq!(mesh.positions.len(), 9);
    for (position, sample) in mesh.positions.iter().zip(samples) {
        assert!(
            close(position[1], f32::from(sample) * 0.5, 1e-3),
            "{position:?} for sample {sample}"
        );
    }
    assert!(close(mesh.lowest, -2.0, 1e-6));
    assert!(close(mesh.highest, 16383.5, 1e-3));
}

// REN-002
#[test]
fn render_grid_has_one_vertex_per_sample() {
    let map = grid_map(4, 2, 64.0, 40.0, 1.0, |i, j| {
        i16::from(i) + 10 * i16::from(j)
    });
    let mesh = ok(TerrainMesh::build(&map));
    assert_eq!(mesh.positions.len(), 15);
    assert_eq!(mesh.normals.len(), 15);
    for j in 0..=2_u16 {
        for i in 0..=4_u16 {
            let v = mesh.positions[usize::from(j) * 5 + usize::from(i)];
            assert!(
                close(v[0], f32::from(i) * 16.0, 1e-4),
                "x of ({i},{j}): {v:?}"
            );
            assert!(
                close(v[2], f32::from(j) * 20.0, 1e-4),
                "z of ({i},{j}): {v:?}"
            );
        }
    }
    let last = mesh.positions[14];
    assert!(close(last[0], 64.0, 1e-4) && close(last[2], 40.0, 1e-4));
}

// REN-003
#[test]
fn render_indices_form_two_upward_triangles_per_cell() {
    let mesh = ok(TerrainMesh::build(&flat_map(3, 2, 96.0, 64.0, 5)));
    assert_eq!(mesh.indices.len(), 36);
    assert!(mesh.indices.iter().all(|&i| to_usize(i) < 12));
    let tris = triangles(&mesh);
    assert_eq!(tris.len(), 12);
    let mut area = 0.0;
    for t in &tris {
        let n = triangle_normal(t);
        assert!(n[1] > 0.0, "triangle {t:?} does not face up");
        area += n[1] / 2.0;
    }
    assert!(close(area, 96.0 * 64.0, 1e-1), "triangles cover {area}");
    // Both triangles of every cell share its north-east and south-west
    // vertices: the cell is split along that diagonal.
    for j in 0..2_u32 {
        for i in 0..3_u32 {
            let cell = to_usize(j * 3 + i);
            let north_east = j * 4 + i + 1;
            let south_west = (j + 1) * 4 + i;
            for half in mesh.indices[cell * 6..cell * 6 + 6].chunks_exact(3) {
                assert!(
                    half.contains(&north_east) && half.contains(&south_west),
                    "triangle {half:?} of cell ({i},{j}) misses the diagonal {north_east}-{south_west}"
                );
            }
        }
    }
}

// REN-004
#[test]
fn render_malformed_maps_are_errors() {
    assert!(TerrainMesh::build(&flat_map(2, 2, 8.0, 8.0, 0)).is_ok());

    let mut short = flat_map(2, 2, 8.0, 8.0, 0);
    short.heightmap.samples.pop();
    assert!(matches!(
        TerrainMesh::build(&short),
        Err(Error::SampleCount {
            expected: 9,
            found: 8
        })
    ));

    let mut zero = flat_map(2, 2, 8.0, 8.0, 0);
    zero.heightmap.width = 0;
    zero.heightmap.samples.truncate(3);
    assert!(matches!(
        TerrainMesh::build(&zero),
        Err(Error::ZeroCells {
            columns: 0,
            rows: 2
        })
    ));

    for scale in [f32::NAN, f32::INFINITY] {
        let mut bad = flat_map(2, 2, 8.0, 8.0, 0);
        bad.heightmap.scale = scale;
        assert!(matches!(
            TerrainMesh::build(&bad),
            Err(Error::NonFiniteScale { .. })
        ));
    }

    let mut huge = flat_map(2, 2, 8.0, 8.0, 100);
    huge.heightmap.scale = f32::MAX;
    assert!(matches!(
        TerrainMesh::build(&huge),
        Err(Error::NonFiniteElevation)
    ));

    for (w, h) in [
        (0.0, 8.0),
        (8.0, -1.0),
        (f32::NAN, 8.0),
        (8.0, f32::INFINITY),
    ] {
        let bad = flat_map(2, 2, w, h, 0);
        assert!(
            matches!(TerrainMesh::build(&bad), Err(Error::BadExtent { .. })),
            "extent {w} by {h}"
        );
    }
}

// REN-005
#[test]
fn render_vertex_count_bound_is_32_bits() {
    assert_eq!(grid_vertex_count(4096, 4096), Ok(16_785_409));
    assert_eq!(grid_vertex_count(2, 3), Ok(12));
    assert_eq!(grid_vertex_count(65_534, 65_535), Ok(4_294_901_760));
    for (columns, rows) in [(65_535, 65_535), (u32::MAX, 1), (u32::MAX, u32::MAX)] {
        assert_eq!(
            grid_vertex_count(columns, rows),
            Err(Error::TooManyVertices { columns, rows })
        );
    }
}

// REN-006
#[test]
fn render_normals_are_unit_length_and_up_on_flat_terrain() {
    let flat = ok(TerrainMesh::build(&flat_map(4, 3, 40.0, 30.0, 7)));
    assert_eq!(flat.normals.len(), 20);
    for n in &flat.normals {
        assert!(close(n[0], 0.0, 1e-6) && close(n[1], 1.0, 1e-6) && close(n[2], 0.0, 1e-6));
    }

    // A plane rising 0.5 per world unit along x: central differences are
    // exact on it, so every normal is (-0.5, 1, 0) normalized, edges included.
    let ramp = ok(TerrainMesh::build(&grid_map(
        4,
        3,
        40.0,
        30.0,
        1.0,
        |i, _| i16::from(i) * 5,
    )));
    assert_eq!(ramp.normals.len(), 20);
    let want = unit([-0.5, 1.0, 0.0]);
    for n in &ramp.normals {
        assert!(close(length(*n), 1.0, 1e-5));
        assert!(
            close(n[0], want[0], 1e-5) && close(n[1], want[1], 1e-5) && close(n[2], want[2], 1e-5),
            "{n:?} against {want:?}"
        );
    }

    // The same plane rising along z: the row differences are exact too, at
    // the edge rows as well as inside.
    let rise = ok(TerrainMesh::build(&grid_map(
        4,
        3,
        40.0,
        30.0,
        1.0,
        |_, j| i16::from(j) * 5,
    )));
    assert_eq!(rise.normals.len(), 20);
    let want = unit([0.0, 1.0, -0.5]);
    for n in &rise.normals {
        assert!(
            close(n[0], want[0], 1e-5) && close(n[1], want[1], 1e-5) && close(n[2], want[2], 1e-5),
            "{n:?} against {want:?}"
        );
    }

    // A parabola along x, elevation i^2 / 16 at column i over cells one
    // world unit wide: the slopes are 0.0625 and 0.4375 one-sided at the
    // edges, and 0.125, 0.25, and 0.375 across the vertex inside, where a
    // central difference is exact on a quadratic and a forward one is not.
    let parabola = ok(TerrainMesh::build(&grid_map(
        4,
        4,
        4.0,
        4.0,
        1.0 / 128.0,
        |i, _| 8 * i16::from(i) * i16::from(i),
    )));
    assert_eq!(parabola.normals.len(), 25);
    let wanted = [
        [-0.062_378, 0.998_053, 0.0],
        [-0.124_035, 0.992_278, 0.0],
        [-0.242_536, 0.970_143, 0.0],
        [-0.351_123, 0.936_329, 0.0],
        [-0.400_819, 0.916_157, 0.0],
    ];
    for j in 0..5 {
        for (i, want) in wanted.iter().enumerate() {
            let n = parabola.normals[j * 5 + i];
            assert!(
                close(n[0], want[0], 1e-5)
                    && close(n[1], want[1], 1e-5)
                    && close(n[2], want[2], 1e-5),
                "normal of column {i}, row {j}: {n:?} against {want:?}"
            );
        }
    }

    let rough = peak_mesh();
    assert_eq!(rough.normals.len(), 49);
    assert!(
        rough
            .normals
            .iter()
            .all(|n| close(length(*n), 1.0, 1e-5) && n[1] > 0.0)
    );
}

// REN-007
#[test]
fn render_water_plane_matches_stored_elevation() {
    let dry = flat_map(2, 2, 256.0, 128.0, 0);
    assert!(WaterPlane::from_map(&dry).is_none());

    for elevation in [f32::NAN, f32::INFINITY] {
        let unbounded = with_water(flat_map(2, 2, 256.0, 128.0, 0), elevation);
        assert!(
            WaterPlane::from_map(&unbounded).is_none(),
            "a stored elevation of {elevation} gives no plane"
        );
    }

    for (width, height) in [(0.0, 128.0), (256.0, f32::NAN)] {
        let flat = with_water(flat_map(2, 2, width, height, 0), 17.5);
        assert!(
            WaterPlane::from_map(&flat).is_none(),
            "an extent of {width} by {height} gives no plane"
        );
    }

    let wet = with_water(dry, 17.5);
    let plane = WaterPlane::from_map(&wet);
    assert!(plane.is_some(), "a map with water has a plane");
    let corners = plane.map(|p| p.corners).unwrap_or_default();
    assert_eq!(corners.len(), 4);
    assert!(corners.iter().all(|c| close(c[1], 17.5, 1e-6)));
    let xs: Vec<f32> = corners.iter().map(|c| c[0]).collect();
    let zs: Vec<f32> = corners.iter().map(|c| c[2]).collect();
    assert!(close(
        xs.iter().copied().fold(f32::MAX, f32::min),
        0.0,
        1e-6
    ));
    assert!(close(
        xs.iter().copied().fold(f32::MIN, f32::max),
        256.0,
        1e-6
    ));
    assert!(close(
        zs.iter().copied().fold(f32::MAX, f32::min),
        0.0,
        1e-6
    ));
    assert!(close(
        zs.iter().copied().fold(f32::MIN, f32::max),
        128.0,
        1e-6
    ));
    for t in [
        [corners[0], corners[1], corners[2]],
        [corners[0], corners[2], corners[3]],
    ] {
        assert!(triangle_normal(&t)[1] > 0.0, "{t:?} faces down");
    }
}

// REN-008
#[test]
fn render_matrices_are_column_major_with_depth_zero_to_one() {
    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 200.0, 1.5));
    let ground = mesh_over(512.0, 256.0, 0, 200);
    set_distance(&mut camera, &ground, 200.0);
    let m = camera.view_projection();
    let f = frame(&camera, 1.5);
    let (near, far) = camera.clip_planes();
    assert!(near > 0.0 && far > near);
    let at = |depth: f32| {
        let p = [
            f.eye[0] + f.forward[0] * depth,
            f.eye[1] + f.forward[1] * depth,
            f.eye[2] + f.forward[2] * depth,
        ];
        clip(&m, p)
    };
    let (n, fr) = (at(near), at(far));
    assert!(close(n[2] / n[3], 0.0, 1e-4), "near depth {}", n[2] / n[3]);
    assert!(
        close(fr[2] / fr[3], 1.0, 1e-4),
        "far depth {}",
        fr[2] / fr[3]
    );
    // The last row of a perspective projection copies the view depth to w.
    assert!(close(n[3], near, 1e-2) && close(fr[3], far, far * 1e-4));
}

// REN-009
#[test]
fn render_target_projects_to_centre_with_clearance_over_the_ground() {
    let ground = peak_mesh();
    let mut camera = ok(Camera::for_mesh(&ground, 16.0 / 9.0));
    for (distance, x, z) in [
        (1e9, 0.0, 0.0),
        (300.0, 100.0, -50.0),
        (0.0, 1e9, 1e9),
        (60.0, 256.0, 128.0),
    ] {
        set_distance(&mut camera, &ground, distance);
        pan_to(&mut camera, &ground, x, z);
        let t = camera.target();
        let eye = camera.eye();
        assert!(
            t[1] >= ground.lowest - 1e-4 && t[1] <= ground.highest + 1e-4,
            "target {t:?} outside the map's elevations"
        );
        assert!(eye[1] >= t[1]);
        assert!(close(length(sub(eye, t)), camera.distance(), 1e-2));
        let c = clip(&camera.view_projection(), t);
        assert!(c[3] > 0.0);
        assert!(
            close(c[0] / c[3], 0.0, 1e-4) && close(c[1] / c[3], 0.0, 1e-4),
            "{c:?}"
        );
        // The eye keeps a world unit over every vertex within its distance.
        for p in &ground.positions {
            if (p[0] - eye[0]).hypot(p[2] - eye[2]) <= camera.distance() {
                assert!(
                    eye[1] - p[1] >= 1.0 - 1e-3,
                    "eye {eye:?} within a unit of vertex {p:?} at distance {distance}"
                );
            }
        }
    }

    // The lens is 65 degrees wide on every screen and at every zoom: the
    // point east of the target by its distance times tan 32.5 degrees is at
    // the screen's right edge, and the point up the screen by that over the
    // aspect ratio is at its top edge.
    for aspect in [1.0_f32, 16.0 / 9.0, 3440.0 / 1440.0, 0.5] {
        for distance in [0.0_f32, 30.0, 1e9] {
            let mut camera = ok(Camera::for_mesh(&ground, aspect));
            set_distance(&mut camera, &ground, distance);
            let reach = camera.distance() * common::TAN_HALF_LENS;
            let (target, seen) = (camera.target(), frame(&camera, aspect));
            let matrix = camera.view_projection();
            let east = clip(&matrix, [target[0] + reach, target[1], target[2]]);
            assert!(
                close(east[0] / east[3], 1.0, 1e-4) && close(east[1] / east[3], 0.0, 1e-4),
                "aspect {aspect}, distance {distance}: the right edge is at {east:?}"
            );
            let lift = reach / aspect;
            let up = seen.up;
            let top = clip(
                &matrix,
                [
                    target[0] + up[0] * lift,
                    target[1] + up[1] * lift,
                    target[2] + up[2] * lift,
                ],
            );
            assert!(
                close(top[1] / top[3], 1.0, 1e-4) && close(top[0] / top[3], 0.0, 1e-4),
                "aspect {aspect}, distance {distance}: the top edge is at {top:?}"
            );
        }
    }
}

// REN-010
#[test]
fn render_zoom_range_far_end_is_the_strategic_view() {
    let tan = common::TAN_HALF_LENS;
    // The far end is the smaller distance at which the extent fits across
    // the view's width and down its height: half the width over tan 32.5
    // degrees, and half the height times the aspect over it. At 3440 by 1440
    // the height binds on this map; at the others the width does.
    for aspect in [1.0_f32, 16.0 / 9.0, 0.5, 3440.0 / 1440.0] {
        let camera = ok(Camera::new(512.0, 256.0, 0.0, 50.0, aspect));
        let (near, far) = camera.zoom_range();
        assert!(close(near, 3.924_21, 1e-4), "near end {near}");
        let want = (256.0 / tan).max(128.0 * aspect / tan);
        assert!(close(far, want, want * 1e-4), "far end {far}, want {want}");
        assert!(
            close(camera.distance(), far, far * 1e-5),
            "starts at the strategic view"
        );
    }

    // A square map 256 units a side at aspect 1: the far end 200.920 and the
    // near end 3.92421; one line multiplies the distance by 2 to the power
    // -0.4 toward the near end and 0.4 toward the far end.
    let ground = mesh_over(256.0, 256.0, 0, 50);
    let fresh = || ok(Camera::new(256.0, 256.0, 0.0, 50.0, 1.0));
    let mut camera = fresh();
    let (near, far) = camera.zoom_range();
    assert!(close(far, 200.920, 1e-3), "far end {far}");
    assert!(close(near, 3.92421, 1e-4), "near end {near}");
    camera.zoom(&ground, -1.0, ZoomSpeed::Normal);
    assert!(
        close(camera.distance(), 152.269, 1e-3),
        "one line in: {}",
        camera.distance()
    );
    camera.zoom(&ground, 1.0, ZoomSpeed::Normal);
    assert!(
        close(camera.distance(), 200.920, 1e-3),
        "one line out: {}",
        camera.distance()
    );
    // Half a line in multiplies by 2 to the power -0.2; a fast line in by
    // four lines' worth, 2 to the power -1.6 = 0.329877.
    let mut half = fresh();
    half.zoom(&ground, -0.5, ZoomSpeed::Normal);
    let want = far * 2.0_f32.powf(-0.2);
    assert!(
        close(half.distance(), want, want * 1e-5),
        "half a line in: {} against {want}",
        half.distance()
    );
    let mut fast = fresh();
    fast.zoom(&ground, -1.0, ZoomSpeed::Fast);
    assert!(
        close(fast.distance(), far * 0.329_877, far * 1e-5),
        "a fast line in: {}",
        fast.distance()
    );

    // From the far end the near end is reached in 15 lines on this map, the
    // 15th cut short.
    let mut walker = fresh();
    for line in 1..=14_u8 {
        walker.zoom(&ground, -1.0, ZoomSpeed::Normal);
        let want = far * 0.757_858_f32.powi(i32::from(line));
        assert!(
            close(walker.distance(), want, want * 1e-4),
            "line {line}: {} against {want}",
            walker.distance()
        );
        assert!(walker.distance() > near, "line {line} is not cut short");
    }
    walker.zoom(&ground, -1.0, ZoomSpeed::Normal);
    assert!(
        close(walker.distance(), 3.92421, 1e-4),
        "the 15th line is cut short at the near end: {}",
        walker.distance()
    );

    // The ends hold: a line out at the far end and a line in at the near end
    // change nothing, and a step count past the range clamps.
    let mut at_far = fresh();
    at_far.zoom(&ground, 1.0, ZoomSpeed::Normal);
    assert_eq!(at_far, fresh(), "a line out at the far end changes nothing");
    walker.zoom(&ground, -1.0, ZoomSpeed::Normal);
    assert!(
        close(walker.distance(), near, 1e-6),
        "a line in at the near end"
    );
    let mut out = walker;
    out.zoom(&ground, 1000.0, ZoomSpeed::Normal);
    assert!(
        close(out.distance(), far, far * 1e-5),
        "clamped to the far end"
    );
    out.zoom(&ground, -1000.0, ZoomSpeed::Fast);
    assert!(close(out.distance(), near, 1e-4), "clamped to the near end");

    // A count that is not a number, or is infinite, changes nothing.
    let mut between = fresh();
    between.zoom(&ground, -3.0, ZoomSpeed::Normal);
    for steps in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut same = between;
        same.zoom(&ground, steps, ZoomSpeed::Normal);
        assert_eq!(same, between, "{steps} steps changed the camera");
    }
}

// REN-011
#[test]
fn render_zoom_out_from_a_corner_shows_the_whole_extent() {
    for aspect in [1.0_f32, 16.0 / 9.0] {
        let mesh = peak_mesh();
        let mut camera = ok(Camera::for_mesh(&mesh, aspect));
        let (near, far) = camera.zoom_range();
        let corners = [
            [0.0, 200.0, 0.0],
            [512.0, 200.0, 0.0],
            [0.0, 200.0, 256.0],
            [512.0, 200.0, 256.0],
        ];
        for corner in corners {
            camera.zoom(&mesh, -1000.0, ZoomSpeed::Fast);
            pan_to(&mut camera, &mesh, corner[0], corner[2]);
            let t = camera.target();
            assert!(close(camera.distance(), near, 1e-4));
            assert!(
                close(t[0], corner[0], 1e-3) && close(t[2], corner[2], 1e-3),
                "{t:?}"
            );
            for _ in 0..400 {
                if camera.distance() >= far {
                    break;
                }
                camera.zoom(&mesh, 1.0, ZoomSpeed::Normal);
            }
            assert!(close(camera.distance(), far, far * 1e-5));
            let m = camera.view_projection();
            for c in corners {
                assert!(
                    projects_inside(&m, c, TOL),
                    "corner {c:?} off screen at aspect {aspect}"
                );
            }
        }

        camera.go_strategic(&mesh);
        let (_, far) = camera.zoom_range();
        // One percent inside the far end: 2 to the power 0.4 times the steps
        // is 0.99.
        let steps = 0.99_f32.log2() / 0.4;
        camera.zoom(&mesh, steps, ZoomSpeed::Normal);
        assert!(close(camera.distance(), 0.99 * far, far * 1e-4));
        let t = camera.target();
        assert!(
            close(t[0], 256.0, 1e-2) && close(t[2], 128.0, 1e-2),
            "centre target {t:?}"
        );
        let m = camera.view_projection();
        assert!(
            corners.iter().any(|c| !projects_inside(&m, *c, TOL)),
            "a corner must leave the screen one percent inside the far end"
        );
    }
}

// REN-012
#[test]
fn render_pitch_tilts_continuously_with_north_up_east_right() {
    let mut camera = ok(Camera::new(256.0, 256.0, 0.0, 100.0, 1.0));
    let ground = mesh_over(256.0, 256.0, 0, 100);
    let (near, far) = camera.zoom_range();
    let pitch_of = |c: &Camera| (c.eye()[1] - c.target()[1]).atan2(c.eye()[2] - c.target()[2]);
    assert!(
        close(pitch_of(&camera), std::f32::consts::FRAC_PI_2, 1e-4),
        "straight down at far"
    );
    // 40 degrees at 3.92421, 90 at 200.920, 65 at their geometric mean
    // 28.0794, and 86.4777 one line in from the far end, at 152.269: the
    // pitch is 40 + 50 ln(d / near) / ln(far / near) degrees.
    let pins = [
        (3.924_21_f32, 40.0_f32),
        (200.920, 90.0),
        (28.079_4, 65.0),
        (152.269, 86.477_7),
    ];
    for (distance, degrees) in pins {
        set_distance(&mut camera, &ground, distance);
        // The accessor to 1e-4 degrees, the pitch the eye and the target
        // stand at to 1e-3 (their elevations are single precision).
        for (pitch, tolerance) in [(camera.pitch(), 1e-4), (pitch_of(&camera), 1e-3)] {
            assert!(
                close(pitch.to_degrees(), degrees, tolerance),
                "pitch {} degrees at distance {distance}, want {degrees}",
                pitch.to_degrees()
            );
        }
    }
    camera.zoom(&ground, -1000.0, ZoomSpeed::Normal);
    assert!(
        close(pitch_of(&camera), 40.0_f32.to_radians(), 1e-4),
        "40 degrees at near"
    );

    // Over the distances in geometric steps the pitch never falls as the
    // view zooms out, and no step jumps by more than 0.02 radians.
    let mut previous = pitch_of(&camera);
    let mut seen = 0;
    for k in 0..=100_u16 {
        set_distance(
            &mut camera,
            &ground,
            near * (far / near).powf(f32::from(k) / 100.0),
        );
        let pitch = pitch_of(&camera);
        assert!(
            close(pitch, camera.pitch(), 1e-4),
            "pitch accessor {} against {pitch}",
            camera.pitch()
        );
        assert!(
            pitch >= previous - 1e-5,
            "pitch must not fall as the view zooms out"
        );
        assert!(
            pitch - previous < 0.02,
            "pitch jumps from {previous} to {pitch}"
        );
        assert!(finite_matrix(&camera.view_projection()));
        previous = pitch;
        seen += 1;
    }
    assert_eq!(seen, 101);

    // Each of the 15 lines in from the far end lowers the pitch by the same
    // amount, 50 * 0.4 ln 2 / ln(far / near) = 3.5217 degrees, until the
    // clamp cuts the last.
    camera.go_strategic(&ground);
    let mut before = camera.pitch().to_degrees();
    let mut falls = Vec::new();
    for _ in 0..15 {
        camera.zoom(&ground, -1.0, ZoomSpeed::Normal);
        let now = camera.pitch().to_degrees();
        falls.push(before - now);
        before = now;
    }
    for (k, fall) in falls.iter().take(14).enumerate() {
        assert!(
            close(*fall, 3.521_7, 1e-3),
            "line {}: the pitch falls by {fall} degrees",
            k + 1
        );
    }
    assert!(
        falls[14] > 0.0 && falls[14] < 3.5,
        "the 15th line is cut short: {}",
        falls[14]
    );
    assert!(
        close(before, 40.0, 1e-3),
        "the last line ends at 40 degrees"
    );

    for d in [near, far] {
        set_distance(&mut camera, &ground, d);
        pan_to(&mut camera, &ground, 256.0, 256.0);
        let m = camera.view_projection();
        let t = camera.target();
        let here = clip(&m, t);
        let east = clip(&m, [t[0] + 10.0, t[1], t[2]]);
        let north = clip(&m, [t[0], t[1], t[2] - 10.0]);
        assert!(
            east[0] / east[3] > here[0] / here[3],
            "east is right at distance {d}"
        );
        assert!(
            north[1] / north[3] > here[1] / here[3],
            "north is up at distance {d}"
        );
        assert!(dot(sub(camera.eye(), t), [0.0, 1.0, 0.0]) > 0.0);
    }
}

// REN-013
#[test]
fn render_pan_clamps_target_inside_narrowed_extent() {
    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 100.0, 1.0));
    let ground = mesh_over(512.0, 256.0, 0, 100);
    let (near, far) = camera.zoom_range();
    pan_to(&mut camera, &ground, 1e6, 1e6);
    assert!(
        close(camera.target()[0], 256.0, 1e-3),
        "at the far end the target is the centre"
    );
    assert!(close(camera.target()[2], 128.0, 1e-3));

    camera.zoom(&ground, -1000.0, ZoomSpeed::Normal);
    pan_to(&mut camera, &ground, 256.0, 128.0);
    camera.pan(&ground, 30.0, -20.0);
    let t = camera.target();
    assert!(
        close(t[0], 286.0, 1e-3) && close(t[2], 108.0, 1e-3),
        "plain move {t:?}"
    );
    camera.pan(&ground, 1e6, 1e6);
    let t = camera.target();
    assert!(
        close(t[0], 512.0, 1e-3) && close(t[2], 256.0, 1e-3),
        "clamped to the corner {t:?}"
    );
    camera.pan(&ground, -1e7, -1e7);
    let t = camera.target();
    assert!(
        close(t[0], 0.0, 1e-3) && close(t[2], 0.0, 1e-3),
        "clamped to the origin {t:?}"
    );

    let mut checked = 0;
    for k in 0..=20_u16 {
        set_distance(
            &mut camera,
            &ground,
            near + (far - near) * f32::from(k) / 20.0,
        );
        for (x, z) in [(0.0, 0.0), (512.0, 256.0), (512.0, 0.0), (0.0, 256.0)] {
            pan_to(&mut camera, &ground, x, z);
            let narrowing = (far - camera.distance()) / (far - near);
            let t = camera.target();
            assert!(
                (t[0] - 256.0).abs() <= 256.0 * narrowing + 1e-2,
                "x {t:?} at {narrowing}"
            );
            assert!(
                (t[2] - 128.0).abs() <= 128.0 * narrowing + 1e-2,
                "z {t:?} at {narrowing}"
            );
            assert!(
                close((t[0] - 256.0).abs(), 256.0 * narrowing, 1e-2)
                    && close((t[2] - 128.0).abs(), 128.0 * narrowing, 1e-2),
                "corner pan reaches the narrowed edge: {t:?} at {narrowing}"
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 84);
}

// REN-014
#[test]
fn render_clip_planes_bound_every_visible_vertex() {
    let mesh = peak_mesh();
    assert!(
        mesh.highest - mesh.lowest > 40.0,
        "the relief must exceed the near end"
    );
    let peak = mesh.positions[to_usize(7 + 4)];
    assert!(close(peak[1], 200.0, 1e-4));
    let targets = [
        [256.0, 128.0],
        [0.0, 0.0],
        [512.0, 0.0],
        [0.0, 256.0],
        [512.0, 256.0],
        [peak[0], peak[2]],
    ];
    for aspect in [1.0_f32, 16.0 / 9.0] {
        let probe = ok(Camera::for_mesh(&mesh, aspect));
        let (near, far) = probe.zoom_range();
        for fraction in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
            for target in targets {
                let mut camera = ok(Camera::for_mesh(&mesh, aspect));
                set_distance(&mut camera, &mesh, near + (far - near) * fraction);
                pan_to(&mut camera, &mesh, target[0], target[1]);
                let f = frame(&camera, aspect);
                let (clip_near, clip_far) = camera.clip_planes();
                for p in &mesh.positions {
                    if (p[0] - f.eye[0]).hypot(p[2] - f.eye[2]) <= camera.distance() {
                        assert!(
                            f.eye[1] - p[1] >= 1.0 - 1e-3,
                            "eye {:?} within a unit of vertex {p:?}",
                            f.eye
                        );
                    }
                }
                let mut checked = 0;
                for p in &mesh.positions {
                    if let Some(depth) = f.depth_inside(*p, TOL) {
                        checked += 1;
                        assert!(
                            depth >= clip_near && depth <= clip_far,
                            "vertex {p:?} at depth {depth} outside {clip_near}..{clip_far} \
                             (fraction {fraction}, target {target:?}, aspect {aspect})"
                        );
                    }
                }
                assert!(
                    checked > 0,
                    "no vertex inside the view (fraction {fraction}, target {target:?})"
                );
            }
        }
    }

    // Numbers from the clauses, computed in f64 outside the crate: a flat map
    // of 64 by 64 world units with one sample at 10, seen at the far end of
    // the zoom range and at the near end.
    let ridge = grid_map(64, 64, 64.0, 64.0, 1.0 / 128.0, |i, j| {
        if (i, j) == (20, 30) { 1280 } else { 0 }
    });
    let ridge_mesh = ok(TerrainMesh::build(&ridge));
    assert!(close(ridge_mesh.lowest, 0.0, 1e-6) && close(ridge_mesh.highest, 10.0, 1e-5));
    let mut ridge_camera = ok(Camera::for_mesh(&ridge_mesh, 1.0));
    ridge_camera.zoom(&ridge_mesh, 100.0, ZoomSpeed::Normal);
    let wanted = [
        // At the far end the eye is 50.2299 over the highest vertex, within
        // reach of the ridge's 10, so its clearance is its distance, and
        // near = cos t / 2 times it, where cos t = 1 / sqrt(1 + tan^2 32.5
        // (1 + 1 / aspect^2)) = 0.742942 at aspect 1: 18.6590; far = 1.1
        // hypot(90.5097, 50.2299 + 10) = 119.5900.
        (50.229_94, 18.659, 119.59),
        // At the near end the target stands on the ground at 0 and the eye
        // 3.92421 sin 40 = 2.52244 above it, clear of the ridge, so near =
        // 0.5 * 0.742942 * 2.52244 = 0.937012; far = 1.1 hypot(90.5097 +
        // 3.92421 cos 40, 3.92421 sin 40 + 10) = 103.7855.
        (3.924_21, 0.937_012, 103.785_5),
    ];
    for (k, (distance, want_near, want_far)) in wanted.into_iter().enumerate() {
        if k == 1 {
            ridge_camera.zoom(&ridge_mesh, -100.0, ZoomSpeed::Normal);
        }
        let (clip_near, clip_far) = ridge_camera.clip_planes();
        assert!(
            close(ridge_camera.distance(), distance, distance * TOL),
            "distance {}",
            ridge_camera.distance()
        );
        assert!(
            close(clip_near, want_near, want_near * TOL),
            "near plane {clip_near} against {want_near} at distance {distance}"
        );
        assert!(
            close(clip_far, want_far, want_far * TOL),
            "far plane {clip_far} against {want_far} at distance {distance}"
        );
    }

    // A deep pit far below the target's plane, seen from the far end.
    let pit = grid_map(4, 4, 128.0, 128.0, 1.0, |i, j| {
        if (i, j) == (2, 2) { -3000 } else { 0 }
    });
    let pit_mesh = ok(TerrainMesh::build(&pit));
    let pit_camera = ok(Camera::for_mesh(&pit_mesh, 1.0));
    let pit_frame = frame(&pit_camera, 1.0);
    let (pit_near, pit_far) = pit_camera.clip_planes();
    let mut pit_checked = 0;
    for p in &pit_mesh.positions {
        if let Some(depth) = pit_frame.depth_inside(*p, TOL) {
            pit_checked += 1;
            assert!(
                depth >= pit_near && depth <= pit_far,
                "pit vertex {p:?} at depth {depth} outside {pit_near}..{pit_far}"
            );
        }
    }
    assert!(pit_checked > 0, "no pit vertex inside the view");
}

// REN-015
#[test]
fn render_height_normalization_and_shading() {
    assert!(close(normalize_height(5.0, 5.0, 25.0), 0.0, 1e-6));
    assert!(close(normalize_height(25.0, 5.0, 25.0), 1.0, 1e-6));
    assert!(close(normalize_height(10.0, 5.0, 25.0), 0.25, 1e-6));
    assert!(close(normalize_height(-3.0, -3.0, -3.0), 0.0, 0.0));
    assert!(close(normalize_height(7.5, 7.5, 7.5), 0.0, 0.0));

    assert!(close(LIGHT_DIRECTION[0], -0.36, 1e-6));
    assert!(close(LIGHT_DIRECTION[1], 0.8, 1e-6));
    assert!(close(LIGHT_DIRECTION[2], -0.48, 1e-6));
    assert!(close(length(LIGHT_DIRECTION), 1.0, 1e-6));

    let luminance = |c: [f32; 3]| c[0] + c[1] + c[2];
    let tilt = |angle: f32| {
        // Rotate the light direction away from itself toward +x/-z along a
        // great circle: the dot with the light falls as the angle grows.
        let side = unit(cross(LIGHT_DIRECTION, [0.0, 1.0, 0.0]));
        let (s, c) = angle.sin_cos();
        [
            LIGHT_DIRECTION[0] * c + side[0] * s,
            LIGHT_DIRECTION[1] * c + side[1] * s,
            LIGHT_DIRECTION[2] * c + side[2] * s,
        ]
    };
    for height in [0.0_f32, 0.25, 0.5, 0.75, 1.0] {
        let mut previous = f32::MAX;
        let mut strict = 0;
        for k in 0..=12_u16 {
            let n = tilt(f32::from(k) * std::f32::consts::PI / 12.0);
            assert!(close(length(n), 1.0, 1e-5));
            let colour = shade(height, n);
            assert!(colour.iter().all(|c| (0.0..=1.0).contains(c)), "{colour:?}");
            let l = luminance(colour);
            assert!(l <= previous + 1e-6, "darker toward the light at step {k}");
            if l < previous - 1e-4 {
                strict += 1;
            }
            previous = l;
        }
        assert!(
            strict >= 3,
            "shading barely depends on the normal at height {height}"
        );
    }
    // The ramp's stops times the light factor 0.3 + 0.7 max(0, n.l), which
    // is 1 facing the light, 0.3 facing away, and 0.86 straight up.
    let light = [-0.36, 0.8, -0.48];
    let away = [0.36, -0.8, 0.48];
    for (got, want, what) in [
        (shade(0.0, light), [0.18, 0.30, 0.12], "valley, lit"),
        (shade(0.5, light), [0.50, 0.42, 0.28], "middle, lit"),
        (shade(1.0, light), [0.92, 0.90, 0.86], "summit, lit"),
        (shade(0.0, away), [0.054, 0.090, 0.036], "valley, unlit"),
        (
            shade(1.0, [0.0, 1.0, 0.0]),
            [0.7912, 0.7740, 0.7396],
            "summit, up",
        ),
    ] {
        assert!(
            close(got[0], want[0], 1e-5)
                && close(got[1], want[1], 1e-5)
                && close(got[2], want[2], 1e-5),
            "{what}: {got:?} against {want:?}"
        );
    }

    let lit = luminance(shade(0.5, LIGHT_DIRECTION));
    let unlit = luminance(shade(0.5, [0.0, -1.0, 0.0]));
    assert!(lit > unlit + 0.1, "lit {lit} against unlit {unlit}");
    let (valley, summit) = (shade(0.0, [0.0, 1.0, 0.0]), shade(1.0, [0.0, 1.0, 0.0]));
    assert!(
        luminance(summit) > luminance(valley) + 0.1,
        "colour follows height: {valley:?} against {summit:?}"
    );
}

// REN-016
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one test pins the range, the re-clamp, and the refusal on every extent its clause names"
)]
fn render_aspect_change_recomputes_range_and_reclamps() {
    let tan = common::TAN_HALF_LENS;
    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 50.0, 1.0));
    let ground = mesh_over(512.0, 256.0, 0, 50);
    let far_at = |aspect: f32| (256.0 / tan).max(128.0 * aspect / tan);
    let (_, far_square) = camera.zoom_range();
    assert!(close(far_square, far_at(1.0), far_square * 1e-4));

    // The horizontal field is held, so a wider screen is shorter in the
    // view and needs a longer far end to fit the extent's height.
    assert!(camera.set_aspect(&ground, 4.0).is_ok());
    let (near, far_wide) = camera.zoom_range();
    assert!(
        far_wide > far_square,
        "a wider screen needs a longer far end"
    );
    assert!(close(far_wide, far_at(4.0), far_wide * 1e-4));
    assert!(close(near, 3.924_21, 1e-4));
    assert!(
        close(camera.distance(), far_square, far_square * 1e-5),
        "a distance still in the range stays"
    );

    // A distance past the new far end is re-clamped to it: a map 256 wide
    // and 512 high at its far end on a screen of aspect 1, then aspect 0.5.
    let upright = mesh_over(256.0, 512.0, 0, 50);
    let mut shrunk = ok(Camera::new(256.0, 512.0, 0.0, 50.0, 1.0));
    assert!(shrunk.set_aspect(&upright, 0.5).is_ok());
    let (_, far_narrow) = shrunk.zoom_range();
    assert!(
        close(shrunk.distance(), far_narrow, far_narrow * 1e-5),
        "distance re-clamped to the new far end"
    );

    // On a square extent, aspect 0.5 leaves the horizontal half-extent
    // binding, so the distance stays 32 / tan(32.5 degrees) and the stored
    // aspect alone puts the north edge's midpoint at half the screen's
    // half-height.
    let square = flat_map(64, 64, 64.0, 64.0, 0);
    let square_mesh = ok(TerrainMesh::build(&square));
    let mut stretched = ok(Camera::for_mesh(&square_mesh, 1.0));
    stretched.zoom(&square_mesh, 100.0, ZoomSpeed::Normal);
    assert!(stretched.set_aspect(&square_mesh, 0.5).is_ok());
    assert!(
        close(stretched.distance(), 50.229_94, 50.229_94 * TOL),
        "distance {}",
        stretched.distance()
    );
    let m = stretched.view_projection();
    let east = clip(&m, [64.0, 0.0, 32.0]);
    let north = clip(&m, [32.0, 0.0, 0.0]);
    assert!(
        close(east[0] / east[3], 1.0, 1e-4),
        "east edge at {}",
        east[0] / east[3]
    );
    assert!(
        close(north[1] / north[3], 0.5, 1e-4),
        "north edge at {}",
        north[1] / north[3]
    );

    // An extent wider than 5 world units (2 * 3.92421 * tan 32.5 degrees) is
    // never refused for its aspect ratio, because its width alone puts the
    // far end past the near end: a screen 100 times as wide as high over a
    // map 512 by 6 is accepted, and its far end is the height's, 3 * 100 /
    // tan 32.5 degrees = 470.9 against 401.8 at aspect 1.
    let mut tall = ok(Camera::new(512.0, 6.0, 0.0, 0.0, 1.0));
    let tall_ground = mesh_over(512.0, 6.0, 0, 0);
    assert!(tall.set_aspect(&tall_ground, 100.0).is_ok());
    assert!(
        close(tall.zoom_range().1, 3.0 * 100.0 / tan, 470.9 * 1e-4),
        "far end {}",
        tall.zoom_range().1
    );

    // A narrower extent is still refused: a map 4 wide and 512 high has the
    // height's far end, 256 / tan 32.5 degrees = 401.84, at aspect 1, but at
    // aspect 0.005 the larger of 2 / tan 32.5 = 3.1394 and 256 * 0.005 / tan
    // 32.5 = 2.0092, no farther than the near end 3.92421, so the aspect
    // ratio is refused and the camera is as it was.
    let sliver = mesh_over(4.0, 512.0, 0, 0);
    let mut thin = ok(Camera::new(4.0, 512.0, 0.0, 0.0, 1.0));
    assert!(close(thin.zoom_range().1, 256.0 / tan, 401.84 * 1e-4));
    let kept = thin;
    assert!(matches!(
        thin.set_aspect(&sliver, 0.005),
        Err(Error::ExtentTooSmall { .. })
    ));
    assert_eq!(thin, kept, "a refused aspect ratio changes nothing");

    // A map 256 wide and 512 high on a screen of aspect 1 has its far end
    // set by its height; at aspect 0.5 the far end falls and the reach with
    // it, so the target is re-clamped.
    let mut narrowed = ok(Camera::new(256.0, 512.0, 0.0, 50.0, 1.0));
    set_distance(&mut narrowed, &upright, 150.0);
    pan_to(&mut narrowed, &upright, 256.0, 512.0);
    let offset_before = narrowed.target()[0] - 128.0;
    assert!(narrowed.set_aspect(&upright, 0.5).is_ok());
    let (narrow_near, narrow_far) = narrowed.zoom_range();
    let share = (narrow_far - 150.0) / (narrow_far - narrow_near);
    let t = narrowed.target();
    assert!(
        128.0 * share < offset_before,
        "the change must narrow the reach"
    );
    assert!(
        (t[0] - 128.0).abs() <= 128.0 * share + 1e-2
            && (t[2] - 256.0).abs() <= 256.0 * share + 1e-2,
        "target {t:?} re-clamped to the narrowed reach {share}"
    );

    camera.zoom(&ground, -1000.0, ZoomSpeed::Normal);
    pan_to(&mut camera, &ground, 512.0, 256.0);
    assert!(camera.set_aspect(&ground, 0.5).is_ok());
    let (_, far_tall) = camera.zoom_range();
    assert!(close(far_tall, far_at(0.5), far_tall * 1e-4));
    assert!(
        close(camera.distance(), near, 1e-4),
        "an in-range distance stays"
    );
    assert!(close(camera.target()[0], 512.0, 1e-3));

    camera.zoom(&ground, 1000.0, ZoomSpeed::Normal);
    assert!(
        close(camera.target()[0], 256.0, 1e-2),
        "far end re-centres the target"
    );
    let before = camera;
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(
            matches!(
                camera.set_aspect(&ground, bad),
                Err(Error::BadAspect { .. })
            ),
            "aspect {bad}"
        );
        assert_eq!(camera, before, "a refused aspect changes nothing");
    }
}

// REN-017
#[test]
fn render_camera_rejects_bad_inputs() {
    assert!(Camera::new(512.0, 256.0, 0.0, 50.0, 1.5).is_ok());
    let flat = ok(Camera::new(512.0, 256.0, 7.0, 7.0, 1.5));
    assert!(finite_matrix(&flat.view_projection()));
    assert!(close(flat.target()[1], 7.0, 1e-6));

    let nan = f32::NAN;
    let inf = f32::INFINITY;
    for (w, h, lo, hi, a) in [
        (0.0, 256.0, 0.0, 1.0, 1.0),
        (-5.0, 256.0, 0.0, 1.0, 1.0),
        (nan, 256.0, 0.0, 1.0, 1.0),
        (512.0, inf, 0.0, 1.0, 1.0),
        (512.0, 0.0, 0.0, 1.0, 1.0),
        (512.0, 256.0, nan, 1.0, 1.0),
        (512.0, 256.0, 0.0, inf, 1.0),
        (512.0, 256.0, 5.0, 4.0, 1.0),
        (512.0, 256.0, 0.0, 1.0, 0.0),
        (512.0, 256.0, 0.0, 1.0, nan),
        (512.0, 256.0, 0.0, 1.0, -2.0),
        // A strategic view of 2 / tan 32.5 = 3.14 is no farther than 3.92421.
        (4.0, 4.0, 0.0, 1.0, 1.0),
    ] {
        assert!(
            Camera::new(w, h, lo, hi, a).is_err(),
            "accepted extent {w} by {h}, elevations {lo}..{hi}, aspect {a}"
        );
    }
    assert!(
        Camera::new(10.0, 10.0, 0.0, 1.0, 1.0).is_ok(),
        "a strategic view of 5 / tan 32.5 = 7.85 is farther than the near end 3.92421"
    );
    assert!(matches!(
        Camera::new(512.0, 256.0, 5.0, 4.0, 1.0),
        Err(Error::BadElevationRange { .. })
    ));
    // Both elevations are finite, but their difference, 6e38, is past the
    // largest finite f32, 3.4028e38.
    assert!(matches!(
        Camera::new(64.0, 64.0, -3.0e38, 3.0e38, 1.0),
        Err(Error::BadElevationRange { .. })
    ));
}

/// A guard, passing at the commit that adds it because the camera's guards
/// already exist: zoom and pan leave the camera exactly as it was for input
/// that is not finite.
#[test]
fn render_camera_ignores_non_finite_input() {
    use supercom_render::ZoomSpeed::{Fast, Normal};
    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 20.0, 1.5));
    let ground = mesh_over(512.0, 256.0, 0, 20);
    camera.zoom(&ground, -10.0, Normal);
    camera.pan(&ground, 30.0, -12.0);
    let before = camera;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for speed in [Normal, Fast] {
            camera.zoom(&ground, bad, speed);
            assert_eq!(camera, before, "zoom by {bad} changed the camera");
        }
        for (dx, dz) in [(bad, 1.0), (1.0, bad), (bad, bad)] {
            camera.pan(&ground, dx, dz);
            assert_eq!(camera, before, "pan by ({dx}, {dz}) changed the camera");
        }
    }
}

#[test]
fn render_surface_format_prefers_srgb_then_first() {
    use supercom_render::wgpu::TextureFormat::{
        Bgra8Unorm, Bgra8UnormSrgb, Rgba8Unorm, Rgba8UnormSrgb,
    };
    assert_eq!(
        surface_format(&[Bgra8Unorm, Bgra8UnormSrgb, Rgba8UnormSrgb]),
        Ok(Bgra8UnormSrgb),
        "the first sRGB format wins over an earlier non-sRGB one"
    );
    assert_eq!(
        surface_format(&[Rgba8UnormSrgb, Bgra8UnormSrgb]),
        Ok(Rgba8UnormSrgb)
    );
    assert_eq!(
        surface_format(&[Bgra8Unorm, Rgba8Unorm]),
        Ok(Bgra8Unorm),
        "with no sRGB format the first is chosen"
    );
    assert!(
        matches!(surface_format(&[]), Err(Error::Surface { .. })),
        "a surface that offers no format is an error"
    );
}

#[test]
fn render_steep_terrain_is_an_error() {
    // Samples 0 and 1 times a scale of 1e30 are finite elevations, but the
    // slope between neighbours is 1e30 per world unit, whose square
    // overflows an f32: the normal would have length zero.
    let steep = grid_map(4, 4, 4.0, 4.0, 1e30, |i, j| i16::from((i + j) % 2));
    let built = TerrainMesh::build(&steep);
    assert_eq!(
        built.as_ref().err(),
        Some(&Error::NonFiniteNormal),
        "a slope whose square overflows is refused"
    );
    // A cell size so small that the slope overflows, over modest relief.
    let tiny = grid_map(4, 4, 1e-30, 1e-30, 1.0, |i, j| {
        i16::from((i + j) % 2) * 1000
    });
    assert_eq!(
        TerrainMesh::build(&tiny).as_ref().err(),
        Some(&Error::NonFiniteNormal),
        "a cell so small that the slope overflows is refused"
    );
    let mild = grid_map(4, 4, 4.0, 4.0, 1.0, |i, j| i16::from((i + j) % 2));
    assert!(
        TerrainMesh::build(&mild).is_ok(),
        "a gentle map still builds"
    );
}

// ---- models and instances ----------------------------------------------

/// One up-facing triangle: a model that passes every check.
fn triangle() -> Model {
    Model {
        coordinates: Vec::new(),
        positions: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        indices: vec![0, 1, 2],
    }
}

// REN-043
#[test]
fn render_model_check_refuses_each_malformed_model() {
    assert_eq!(check_model(0, &triangle()), Ok(()));
    let no_vertices = Model {
        coordinates: Vec::new(),
        positions: Vec::new(),
        normals: Vec::new(),
        indices: Vec::new(),
    };
    assert_eq!(
        check_model(4, &no_vertices),
        Err(Error::EmptyModel { model: 4 })
    );
    let no_indices = Model {
        indices: Vec::new(),
        ..triangle()
    };
    assert_eq!(
        check_model(5, &no_indices),
        Err(Error::EmptyModel { model: 5 })
    );
    let mut unequal = triangle();
    unequal.normals.pop();
    assert_eq!(
        check_model(1, &unequal),
        Err(Error::ModelNormalCount {
            model: 1,
            positions: 3,
            normals: 2
        })
    );
    for count in [2_usize, 4] {
        let ragged = Model {
            indices: [0, 1, 2, 0].into_iter().take(count).collect(),
            ..triangle()
        };
        assert_eq!(
            check_model(2, &ragged),
            Err(Error::ModelIndexCount {
                model: 2,
                indices: count
            }),
            "{count} indices"
        );
    }
    for bad in [3, u32::MAX] {
        let wild = Model {
            indices: vec![0, 1, bad],
            ..triangle()
        };
        assert_eq!(
            check_model(3, &wild),
            Err(Error::ModelIndexRange {
                model: 3,
                index: bad,
                vertices: 3
            }),
            "index {bad}"
        );
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut position = triangle();
        position.positions[1][2] = bad;
        assert_eq!(
            check_model(6, &position),
            Err(Error::ModelNonFinite {
                model: 6,
                vertex: 1
            }),
            "position {bad}"
        );
        let mut normal = triangle();
        normal.normals[2][0] = bad;
        assert_eq!(
            check_model(6, &normal),
            Err(Error::ModelNonFinite {
                model: 6,
                vertex: 2
            }),
            "normal {bad}"
        );
    }
}

// REN-086
#[test]
fn render_model_check_refuses_a_short_normal() {
    // Squared lengths of 0.98e-12 and 1.02e-12 around the bound of 1e-12.
    let with_normal = |normal: [f32; 3]| {
        let mut model = triangle();
        model.normals[1] = normal;
        model
    };
    assert_eq!(
        check_model(7, &with_normal([0.99e-6, 0.0, 0.0])),
        Err(Error::ModelShortNormal {
            model: 7,
            vertex: 1
        })
    );
    assert_eq!(check_model(7, &with_normal([0.0, 1.01e-6, 0.0])), Ok(()));
    assert_eq!(
        check_model(2, &with_normal([0.0; 3])),
        Err(Error::ModelShortNormal {
            model: 2,
            vertex: 1
        }),
        "a zero normal is the shortest"
    );
    // The refusal comes after every refusal of REN-043.
    let mut ranged = with_normal([0.0; 3]);
    ranged.indices = vec![0, 1, 3];
    assert_eq!(
        check_model(3, &ranged),
        Err(Error::ModelIndexRange {
            model: 3,
            index: 3,
            vertices: 3
        })
    );
    let mut non_finite = with_normal([0.0; 3]);
    non_finite.positions[2][0] = f32::NAN;
    assert_eq!(
        check_model(4, &non_finite),
        Err(Error::ModelNonFinite {
            model: 4,
            vertex: 2
        })
    );
    let text = Error::ModelShortNormal {
        model: 7,
        vertex: 1,
    }
    .to_string();
    assert!(
        text.contains("model 7") && text.contains("vertex 1"),
        "{text}"
    );
}

// REN-045
#[test]
fn render_model_and_instance_fit_is_a_pure_function_of_counts_and_limits() {
    // Four vertices of 24 bytes and six indices of 4: 96 and 24 bytes.
    assert!(model_fits(4, 6, 96).is_ok());
    assert!(matches!(
        model_fits(4, 6, 95),
        Err(Error::ModelTooLarge {
            vertices: 4,
            indices: 6,
            buffer: "vertex",
            bytes: 96,
            limit: 95
        })
    ));
    assert!(model_fits(1, 6, 24).is_ok());
    assert!(matches!(
        model_fits(1, 7, 24),
        Err(Error::ModelTooLarge {
            buffer: "index",
            bytes: 28,
            limit: 24,
            ..
        })
    ));
    assert!(model_fits(usize::MAX, 3, u64::MAX).is_err());
    assert!(model_fits(3, usize::MAX, u64::MAX).is_err());
    // One instance is 80 bytes: sixteen floats of transform, three of
    // colour, and one of the dimming factor.
    assert!(instances_fit(0, 0).is_ok());
    assert!(instances_fit(1, 80).is_ok());
    assert!(matches!(
        instances_fit(1, 79),
        Err(Error::InstancesTooLarge {
            count: 1,
            bytes: 80,
            limit: 79
        })
    ));
    assert!(instances_fit(3, 240).is_ok());
    assert!(instances_fit(3, 239).is_err());
    assert!(instances_fit(usize::MAX, u64::MAX).is_err());
}

fn identity() -> [[f32; 4]; 4] {
    [
        [1.0, 0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ]
}

fn placed(model: usize) -> Instance {
    Instance {
        model,
        transform: identity(),
        color: [0.5, 0.25, 1.0],
        style: Style::Lit,
        dimming: 1.0,
    }
}

// REN-046
#[test]
fn render_instance_check_refuses_each_bad_instance() {
    assert_eq!(check_instances(&[], 0), Ok(()));
    assert_eq!(check_instances(&[placed(0), placed(1)], 2), Ok(()));
    assert_eq!(
        check_instances(&[placed(0), placed(2)], 2),
        Err(Error::InstanceModel {
            instance: 1,
            model: 2,
            models: 2
        })
    );
    assert_eq!(
        check_instances(&[placed(0)], 0),
        Err(Error::InstanceModel {
            instance: 0,
            model: 0,
            models: 0
        })
    );
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for column in 0..4 {
            for row in 0..4 {
                let mut skewed = placed(0);
                skewed.transform[column][row] = bad;
                assert_eq!(
                    check_instances(&[placed(0), skewed], 1),
                    Err(Error::InstanceTransform { instance: 1 }),
                    "transform entry [{column}][{row}] is {bad}"
                );
            }
        }
    }
    for bad in [f32::NAN, f32::INFINITY, -0.1, 1.1, -1.0e-30] {
        let mut tinted = placed(0);
        tinted.color[2] = bad;
        assert_eq!(
            check_instances(&[tinted], 1),
            Err(Error::InstanceColor { instance: 0 }),
            "colour channel {bad}"
        );
    }
    let mut edge = placed(0);
    edge.color = [0.0, 1.0, 0.0];
    assert_eq!(check_instances(&[edge], 1), Ok(()), "0 and 1 are in range");
    // The dimming factor is finite, above 0, and at most 1.
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -0.0,
        -0.4,
        1.000_001,
        2.0,
    ] {
        let mut dimmed = placed(0);
        dimmed.dimming = bad;
        assert_eq!(
            check_instances(&[placed(0), dimmed], 1),
            Err(Error::InstanceDimming { instance: 1 }),
            "dimming factor {bad}"
        );
    }
    for good in [1.0, 0.4, 0.7, f32::MIN_POSITIVE] {
        let mut dimmed = placed(0);
        dimmed.dimming = good;
        assert_eq!(check_instances(&[dimmed], 1), Ok(()), "factor {good}");
    }
    // Within one instance the colour is checked before the dimming.
    let mut both = placed(0);
    both.color[0] = 2.0;
    both.dimming = 0.0;
    assert_eq!(
        check_instances(&[both], 1),
        Err(Error::InstanceColor { instance: 0 })
    );
    let mut first = placed(0);
    first.color[0] = 2.0;
    let mut second = placed(0);
    second.color[0] = -2.0;
    assert_eq!(
        check_instances(&[placed(0), first, second], 1),
        Err(Error::InstanceColor { instance: 1 }),
        "the first offender in list order is reported"
    );
}

/// A point under a column-major matrix, written here and not read from the
/// crate: the sum of its columns scaled by the point's coordinates.
fn transformed(m: &[[f32; 4]; 4], p: [f32; 3]) -> [f32; 3] {
    let mut out = [0.0; 3];
    for (r, slot) in out.iter_mut().enumerate() {
        *slot = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
    }
    out
}

fn assert_point(got: [f32; 3], want: [f32; 3], what: &str) {
    assert!(
        got.iter().zip(want).all(|(g, w)| close(*g, w, 1e-5)),
        "{what}: {got:?}, want {want:?}"
    );
}

// REN-050
#[test]
fn render_placement_scales_then_turns_then_translates() {
    use std::f32::consts::FRAC_PI_2;
    // Heading 0 leaves the model's +x along +x; a quarter turn takes it to
    // +z; with a forward yaw of a quarter turn the model's +z lies along +x.
    let origin = [0.0, 0.0, 0.0];
    let at = |heading, yaw| ok(placement(origin, heading, 1.0, yaw));
    assert_point(
        transformed(&at(0.0, 0.0), [1.0, 0.0, 0.0]),
        [1.0, 0.0, 0.0],
        "yaw 0, heading 0: +x",
    );
    assert_point(
        transformed(&at(FRAC_PI_2, 0.0), [1.0, 0.0, 0.0]),
        [0.0, 0.0, 1.0],
        "yaw 0, heading a quarter turn: +x",
    );
    assert_point(
        transformed(&at(0.0, FRAC_PI_2), [0.0, 0.0, 1.0]),
        [1.0, 0.0, 0.0],
        "yaw a quarter turn, heading 0: +z",
    );
    assert_point(
        transformed(&at(FRAC_PI_2, 0.0), [0.0, 3.0, 0.0]),
        [0.0, 3.0, 0.0],
        "the y axis is left alone",
    );
    // The model point (1, 0, 0) under scale 2, a quarter turn, and position
    // (10, 5, 20): scaled to (2, 0, 0), turned to (0, 0, 2), moved.
    let composite = ok(placement([10.0, 5.0, 20.0], FRAC_PI_2, 2.0, 0.0));
    assert_point(
        transformed(&composite, [1.0, 0.0, 0.0]),
        [10.0, 5.0, 22.0],
        "scale, then turn, then translate",
    );
}

// REN-051
#[test]
fn render_placement_refuses_what_could_reverse_a_winding() {
    let good = [1.0, 2.0, 3.0];
    assert!(placement(good, 0.5, 1.0, 0.25).is_ok());
    for scale in [0.0, -1.0, -0.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(
            matches!(
                placement(good, 0.0, scale, 0.0),
                Err(Error::BadPlacement { what: "scale" })
            ),
            "scale {scale}"
        );
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert!(
            matches!(
                placement(good, bad, 1.0, 0.0),
                Err(Error::BadPlacement { what: "heading" })
            ),
            "heading {bad}"
        );
        assert!(
            matches!(
                placement(good, 0.0, 1.0, bad),
                Err(Error::BadPlacement { what: "yaw" })
            ),
            "yaw {bad}"
        );
        for axis in 0..3 {
            let mut position = good;
            position[axis] = bad;
            assert!(
                matches!(
                    placement(position, 0.0, 1.0, 0.0),
                    Err(Error::BadPlacement { what: "position" })
                ),
                "position {position:?}"
            );
        }
    }
    // What it does return keeps winding: the determinant of the upper-left
    // three by three, worked out by cofactors here, is positive.
    for (heading, scale, yaw) in [(0.0, 1.0, 0.0), (2.5, 0.25, -1.0), (-7.0, 40.0, 3.0)] {
        let m = ok(placement(good, heading, scale, yaw));
        let det = m[0][0] * (m[1][1] * m[2][2] - m[2][1] * m[1][2])
            - m[1][0] * (m[0][1] * m[2][2] - m[2][1] * m[0][2])
            + m[2][0] * (m[0][1] * m[1][2] - m[1][1] * m[0][2]);
        assert!(det > 0.0, "determinant {det} for {heading}, {scale}, {yaw}");
    }
}

// REN-052
#[test]
fn render_lit_shading_is_ambient_plus_the_light_share() {
    let half = [0.5; 3];
    // The light direction is (-0.36, 0.8, -0.48), a unit vector, and the
    // ambient share is 0.3: a normal along the light keeps the colour; a
    // normal perpendicular to it, or turned away from it, gets 0.3 of it.
    for (normal, share) in [
        ([-0.36, 0.8, -0.48], 1.0),
        ([0.8, 0.0, -0.6], 0.3),
        ([0.36, -0.8, 0.48], 0.3),
    ] {
        for channel in shade_lit(half, normal) {
            assert!(
                close(channel, 0.5 * share, 1e-6),
                "normal {normal:?}: {channel}, want {}",
                0.5 * share
            );
        }
    }
    // Straight up: 0.3 + 0.7 * 0.8 = 0.86 of each channel.
    let up = shade_lit([1.0, 0.5, 0.0], [0.0, 1.0, 0.0]);
    assert_point(up, [0.86, 0.43, 0.0], "a normal straight up");
}
// REN-043 and REN-045 state the order of their refusals: a model with no
// vertex is empty whatever else is wrong with it, a count mismatch comes
// before a ragged index list, that before an index past the end, that before
// a value that is not finite, and a model's vertex buffer is refused before
// its index buffer. Each case below breaks two rules so the order shows.
#[test]
fn render_model_check_and_fit_refuse_in_their_stated_order() {
    let indices_only = Model {
        coordinates: Vec::new(),
        positions: Vec::new(),
        normals: Vec::new(),
        indices: vec![0, 1, 2],
    };
    assert_eq!(
        check_model(7, &indices_only),
        Err(Error::EmptyModel { model: 7 })
    );
    let empty_and_unequal = Model {
        coordinates: Vec::new(),
        positions: Vec::new(),
        normals: vec![[0.0, 1.0, 0.0]],
        indices: vec![0, 1, 2],
    };
    assert_eq!(
        check_model(7, &empty_and_unequal),
        Err(Error::EmptyModel { model: 7 })
    );
    let unequal_and_ragged = Model {
        coordinates: Vec::new(),
        positions: vec![[0.0; 3]; 3],
        normals: vec![[0.0, 1.0, 0.0]; 2],
        indices: vec![0, 1],
    };
    assert_eq!(
        check_model(8, &unequal_and_ragged),
        Err(Error::ModelNormalCount {
            model: 8,
            positions: 3,
            normals: 2
        })
    );
    let ragged_and_wild = Model {
        coordinates: Vec::new(),
        positions: vec![[0.0; 3]; 3],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        indices: vec![0, 1, 2, 9],
    };
    assert_eq!(
        check_model(8, &ragged_and_wild),
        Err(Error::ModelIndexCount {
            model: 8,
            indices: 4
        })
    );
    let wild_and_infinite = Model {
        coordinates: Vec::new(),
        positions: vec![[f32::NAN; 3]; 3],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        indices: vec![0, 1, 9],
    };
    assert_eq!(
        check_model(8, &wild_and_infinite),
        Err(Error::ModelIndexRange {
            model: 8,
            index: 9,
            vertices: 3
        })
    );
    // 4 vertices of 24 bytes and 30 indices of 4: 96 and 120 bytes over 95.
    assert!(matches!(
        model_fits(4, 30, 95),
        Err(Error::ModelTooLarge {
            buffer: "vertex",
            bytes: 96,
            ..
        })
    ));
}

// REN-069
#[test]
fn render_terrain_height_follows_the_split_of_a_cell() {
    // Two by two cells of 4 by 4 world units. The first cell's corners are
    // north-west 0, north-east 4, south-west 8, and south-east 20, which no
    // plane holds, so the split decides every height inside it.
    let map = grid_map(2, 2, 8.0, 8.0, 1.0, |i, j| match (i, j) {
        (1, 0) => 4,
        (0, 1) => 8,
        (1, 1) => 20,
        _ => 0,
    });
    let mesh = ok(TerrainMesh::build(&map));
    let expect = |x: f32, z: f32, want: f32| {
        let got = mesh.height_at(x, z);
        assert!(
            got.is_some_and(|h| close(h, want, 1e-4)),
            "height at ({x}, {z}) is {got:?}, expected {want}"
        );
    };
    // North-west of the diagonal: 4u + 8v with u and v the cell fractions.
    expect(1.0, 1.0, 3.0);
    expect(1.0, 2.0, 5.0);
    // South-east of it: 20 - 12(1 - u) - 16(1 - v).
    expect(3.0, 3.0, 13.0);
    expect(3.0, 2.0, 9.0);
    // On the diagonal both triangles agree.
    expect(2.0, 2.0, 6.0);
    // At a vertex, on the far edges, and at the corner of the extent.
    expect(0.0, 0.0, 0.0);
    expect(4.0, 4.0, 20.0);
    expect(8.0, 0.0, 0.0);
    expect(8.0, 8.0, 0.0);
    // Outside the extent, or not finite, there is no height.
    for (x, z) in [
        (-0.1, 1.0),
        (1.0, -0.1),
        (8.1, 1.0),
        (1.0, 8.1),
        (f32::NAN, 1.0),
        (1.0, f32::INFINITY),
        (f32::NEG_INFINITY, 1.0),
    ] {
        assert_eq!(mesh.height_at(x, z), None, "({x}, {z}) is outside");
    }
}

// REN-069
#[test]
fn render_terrain_height_over_a_grid_that_is_not_square() {
    // Two columns by four rows of cells over 8 by 16 world units, so a cell
    // is 4 by 4. The vertex at column i and row j stands at 10 i + j * j,
    // which differs along both axes and is not a plane.
    let map = grid_map(2, 4, 8.0, 16.0, 1.0, |i, j| {
        i16::from(i) * 10 + i16::from(j) * i16::from(j)
    });
    let mesh = ok(TerrainMesh::build(&map));
    let expect = |x: f32, z: f32, want: f32| {
        let got = mesh.height_at(x, z);
        assert!(
            got.is_some_and(|h| close(h, want, 1e-4)),
            "height at ({x}, {z}) is {got:?}, expected {want}"
        );
    };
    // Cell column 0, row 0: corners 0, 10, 1, 11; on the split, where both triangles give it.
    expect(1.0, 3.0, 3.25);
    // Cell column 1, row 2: corners 14, 24, 19, 29, on each side of the split.
    expect(5.0, 9.0, 17.75);
    expect(7.0, 11.0, 25.25);
    // Cell column 0, row 3: corners 9, 19, 16, 26, on the split.
    expect(3.0, 13.0, 18.25);
    // The far edge along z is inside, and so is its middle.
    expect(2.0, 16.0, 21.0);
    expect(8.0, 16.0, 36.0);
    // Past the far edge along x at a z inside the extent, there is none, and
    // none past the far edge along z.
    for (x, z) in [(8.5, 4.0), (8.1, 15.0), (2.0, 16.1), (4.0, 20.0)] {
        assert_eq!(mesh.height_at(x, z), None, "({x}, {z}) is outside");
    }
}

// ---- the camera on the ground (REN-141 to REN-149) ------------------------

/// The tolerance of the literals that the clauses state to four places.
const LITERAL: f32 = 1e-3;

/// The sine of 40 degrees times 3.92421, the height of the eye over the
/// target at the near end.
const NEAR_RISE: f32 = 2.522_44;

/// A square map of 16 by 16 cells over 128 by 128 world units (8 a cell),
/// flat at `base`, with its north-west corner vertex at `peak`, and
/// `with(i, j)` returning another elevation for a vertex when it is `Some`.
fn map_with(base: i16, peak: i16, with: impl Fn(u8, u8) -> Option<i16>) -> TerrainMesh {
    ok(TerrainMesh::build(&grid_map(
        16,
        16,
        128.0,
        128.0,
        1.0,
        |i, j| {
            if let Some(h) = with(i, j) {
                h
            } else if (i, j) == (0, 0) {
                peak
            } else {
                base
            }
        },
    )))
}

/// A camera over `mesh` at distance `d` with its target requested at
/// `(x, z)`.
fn camera_at(mesh: &TerrainMesh, aspect: f32, d: f32, x: f32, z: f32) -> Camera {
    let mut camera = ok(Camera::for_mesh(mesh, aspect));
    set_distance(&mut camera, mesh, d);
    pan_to(&mut camera, mesh, x, z);
    camera
}

// REN-141
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one test pins both sides of the query on every literal grid its clause names"
)]
fn render_highest_within_bounds_the_surface_by_the_cells_touched() {
    // 4 by 4 cells of 10 units; the centre vertex (2, 2) at 30, the corner
    // (0, 0) at 7, every other vertex at 0.
    let mesh = ok(TerrainMesh::build(&grid_map(
        4,
        4,
        40.0,
        40.0,
        1.0,
        |i, j| match (i, j) {
            (2, 2) => 30,
            (0, 0) => 7,
            _ => 0,
        },
    )));
    let answer = |x: f32, z: f32, r: f32| mesh.highest_within(x, z, r);
    // A point on a vertex: the four cells around it hold that vertex.
    assert_eq!(answer(20.0, 20.0, 0.0), Some(30.0), "on the centre vertex");
    // One cell touched, its corner vertex at 7 the highest of its four.
    assert_eq!(answer(5.0, 5.0, 1.0), Some(7.0), "inside the corner cell");
    // Cells that hold no high vertex.
    assert_eq!(answer(35.0, 35.0, 3.0), Some(0.0), "inside the far cell");
    // The disc reaches the cell whose far corner is the 30 vertex, though
    // the surface there stays below it: the answer is the vertex's, never
    // lower than the surface and never higher than the cells' vertices.
    assert_eq!(answer(5.0, 5.0, 15.0), Some(30.0), "touching the 30 cell");
    // A radius of 5 reaches the neighbouring cells' edges but not the cell
    // between (10, 10) and (20, 20), 7.07 away.
    assert_eq!(answer(5.0, 5.0, 5.0), Some(7.0), "short of the 30 cell");
    // The whole map within reach is the map's highest vertex.
    assert_eq!(answer(20.0, 20.0, 1000.0), Some(mesh.highest));
    assert_eq!(answer(-500.0, 900.0, 5000.0), Some(30.0));
    // A disc that meets no part of the extent has no ground.
    assert_eq!(answer(100.0, 100.0, 10.0), None, "beyond the extent");
    assert_eq!(answer(-5.0, 20.0, 4.0), None, "short of the west edge");
    assert_eq!(answer(-5.0, 20.0, 6.0), Some(0.0), "across the west edge");
    // Input that is not a place and a reach is no answer.
    assert_eq!(answer(f32::NAN, 5.0, 1.0), None);
    assert_eq!(answer(5.0, f32::INFINITY, 1.0), None);
    assert_eq!(answer(5.0, 5.0, f32::NAN), None);
    assert_eq!(answer(5.0, 5.0, -1.0), None);
    assert_eq!(answer(5.0, 5.0, f32::INFINITY), None);

    // Never below the surface: dense samples of the drawn surface inside
    // the disc stay at or under the answer, over a ring of discs.
    for (x, z, r) in [
        (5.0, 5.0, 4.0),
        (14.0, 14.0, 6.0),
        (18.0, 18.0, 3.0),
        (22.0, 19.0, 9.0),
        (30.0, 8.0, 12.0),
        (0.0, 40.0, 11.0),
    ] {
        let bound = answer(x, z, r);
        assert!(
            bound.is_some(),
            "disc ({x}, {z}) radius {r} touches the map"
        );
        let bound = bound.unwrap_or(f32::NEG_INFINITY);
        for a in 0..=80_u16 {
            for b in 0..=80_u16 {
                let px = x - r + 2.0 * r * f32::from(a) / 80.0;
                let pz = z - r + 2.0 * r * f32::from(b) / 80.0;
                if (px - x).hypot(pz - z) > r {
                    continue;
                }
                if let Some(h) = mesh.height_at(px, pz) {
                    assert!(
                        h <= bound + 1e-4,
                        "surface {h} at ({px}, {pz}) above the answer {bound}"
                    );
                }
            }
        }
    }

    // The reach along the centre's row is the disc's half-chord: with the
    // highest vertex of the row at (3, 0), 30 units east, a disc of radius 9
    // about (15, 5) reaches the cell between x = 20 and 30 (its edge is at
    // x = 24) and so answers 50; a disc of 4.4 does not reach it; and the
    // same on the west edge about (25, 5) with a vertex at (0, 0).
    let edge = ok(TerrainMesh::build(&grid_map(
        4,
        4,
        40.0,
        40.0,
        1.0,
        |i, j| match (i, j) {
            (3, 0) => 50,
            (0, 0) => 40,
            _ => 0,
        },
    )));
    assert_eq!(edge.highest_within(15.0, 5.0, 9.0), Some(50.0), "east edge");
    assert_eq!(
        edge.highest_within(15.0, 5.0, 4.4),
        Some(0.0),
        "short of it"
    );
    assert_eq!(edge.highest_within(5.0, 5.0, 4.0), Some(40.0));
    assert_eq!(edge.highest_within(25.0, 5.0, 9.0), Some(50.0));
    let west = ok(TerrainMesh::build(&grid_map(
        4,
        4,
        40.0,
        40.0,
        1.0,
        |i, j| {
            if (i, j) == (1, 0) { 50 } else { 0 }
        },
    )));
    assert_eq!(west.highest_within(25.0, 5.0, 9.0), Some(50.0), "west edge");

    // A cell the disc meets only on its west or north edge counts: on 4 by 1
    // cells of one unit with the vertex column 1 at 10, the disc of 0.5 about
    // (2.5, 0.5) reaches x = 2 and so the cell from 1 to 2; and on 1 by 4
    // cells with the vertex row 1 at 10, the disc about (0.5, 2.5) reaches
    // z = 2 and so the cell from 1 to 2.
    let along_x = ok(TerrainMesh::build(&grid_map(
        4,
        1,
        4.0,
        1.0,
        1.0,
        |i, _| {
            if i == 1 { 10 } else { 0 }
        },
    )));
    assert_eq!(
        along_x.highest_within(2.5, 0.5, 0.5),
        Some(10.0),
        "west edge"
    );
    let along_z = ok(TerrainMesh::build(&grid_map(
        1,
        4,
        1.0,
        4.0,
        1.0,
        |_, j| {
            if j == 1 { 10 } else { 0 }
        },
    )));
    assert_eq!(
        along_z.highest_within(0.5, 2.5, 0.5),
        Some(10.0),
        "north edge"
    );
}

// REN-142
#[test]
fn render_target_elevation_falls_with_the_zoom_to_the_ground() {
    // Flat at 2, one vertex at 20 in the north-west corner, far from the
    // target. The map is 128 units a side, so the far end is 100.46 and the
    // near end 3.92421.
    let flat = map_with(2, 20, |_, _| None);
    let mut camera = ok(Camera::for_mesh(&flat, 1.0));
    let (near, far) = camera.zoom_range();
    assert!(
        close(camera.target()[1], 20.0, 1e-4),
        "the far end stands on the highest elevation"
    );
    // Nearness one half: the target between the highest, 20, and the
    // ground, 2.
    set_distance(&mut camera, &flat, f32::midpoint(near, far));
    assert!(
        close(camera.target()[1], 11.0, LITERAL),
        "half way: {}",
        camera.target()[1]
    );
    // The near end over the flat: the target on the ground, the eye 3.92421
    // sin 40 degrees = 2.52244 over it.
    set_distance(&mut camera, &flat, near);
    let (t, e) = (camera.target(), camera.eye());
    assert!(close(t[1], 2.0, 1e-4), "target elevation {}", t[1]);
    assert!(
        close(e[1], 2.0 + NEAR_RISE, 1e-4),
        "eye elevation {} against 4.5224",
        e[1]
    );
    // Back at the far end.
    set_distance(&mut camera, &flat, far);
    assert!(close(camera.target()[1], 20.0, 1e-4));
    camera.go_strategic(&flat);
    assert!(close(camera.target()[1], 20.0, 1e-4));

    // A ridge of 6 under the eye at the near end, south of a target over the
    // flat at 2: the eye is raised to a unit over it, 7, and the target
    // with it, to 7 - 2.52244 = 4.4776; the eye's x and z, the distance,
    // and the pitch are as they were.
    let ridge = map_with(2, 20, |i, j| (matches!(i, 7..=9) && j == 9).then_some(6));
    let mut over_flat = ok(Camera::for_mesh(&ridge, 1.0));
    set_distance(&mut over_flat, &ridge, near);
    pan_to(&mut over_flat, &ridge, 64.0, 64.0);
    let (t, e) = (over_flat.target(), over_flat.eye());
    assert!(close(e[1], 7.0, 1e-4), "eye elevation {}", e[1]);
    assert!(close(t[1], 7.0 - NEAR_RISE, 1e-4), "target {}", t[1]);
    assert!(close(e[0], 64.0, 1e-4) && close(e[2], 64.0 + 3.924_21 * 0.766_044_4, 1e-3));
    assert!(close(over_flat.distance(), 3.924_21, 1e-5));
    assert!(close(over_flat.pitch(), 40.0_f32.to_radians(), 1e-5));
    // Panning the eye off the ridge lets the target fall back to the ground.
    pan_to(&mut over_flat, &ridge, 64.0, 24.0);
    assert!(
        close(over_flat.target()[1], 2.0, 1e-4),
        "target {} off the ridge",
        over_flat.target()[1]
    );

    // The ground searched is the eye's disc and not the target's. The
    // target stands at z = 60 over the flat 2 and the eye 3.92421 cos(40
    // degrees) = 3.0063 south of it, at z = 63.0063; ground of 6 along the
    // row of vertices at z = 72 lies inside the cells the eye's disc of
    // radius 3.92421 reaches (to z = 66.93, so the cells from 64 to 72) and
    // outside those the same disc about the target reaches (to z = 63.92,
    // so the cells to 64 only), so only a search about the eye raises it:
    // the eye to 7 and the target to 4.4776.
    let south = map_with(2, 2, |i, j| (matches!(i, 7..=9) && j == 9).then_some(6));
    let eye_ground = camera_at(&south, 1.0, 3.924_21, 64.0, 60.0);
    assert!(
        close(eye_ground.eye()[1], 7.0, 1e-4),
        "eye elevation {} over ground south of the target",
        eye_ground.eye()[1]
    );
    assert!(close(eye_ground.target()[1], 7.0 - NEAR_RISE, 1e-4));
}

/// The highest vertex among the cells whose closed rectangle meets the
/// closed disc, scanning every cell, written here from the clause alone:
/// vertex `(i, j)` of the mesh is at `positions[j * (columns + 1) + i]`, and
/// cell `(i, j)` spans `i * width / columns` to `(i + 1) * width / columns`
/// along x and likewise along z.
fn scanned_highest(mesh: &TerrainMesh, x: f32, z: f32, radius: f32) -> Option<f32> {
    if !(x.is_finite() && z.is_finite() && radius.is_finite()) || radius < 0.0 {
        return None;
    }
    let (columns, rows) = (mesh.columns, mesh.rows);
    let edge = |k: u32, cells: u32, extent: f32| {
        if k == cells {
            extent
        } else {
            f32::from(u16::try_from(k).unwrap_or(u16::MAX)) * extent
                / f32::from(u16::try_from(cells).unwrap_or(u16::MAX))
        }
    };
    let vertex = |i: u32, j: u32| mesh.positions[to_usize(j * (columns + 1) + i)][1];
    let mut highest: Option<f32> = None;
    for j in 0..rows {
        let (z0, z1) = (edge(j, rows, mesh.height), edge(j + 1, rows, mesh.height));
        let along_z = (z0 - z).max(z - z1).max(0.0);
        for i in 0..columns {
            let (x0, x1) = (
                edge(i, columns, mesh.width),
                edge(i + 1, columns, mesh.width),
            );
            let along_x = (x0 - x).max(x - x1).max(0.0);
            if along_x * along_x + along_z * along_z <= radius * radius {
                let top = vertex(i, j)
                    .max(vertex(i + 1, j))
                    .max(vertex(i, j + 1))
                    .max(vertex(i + 1, j + 1));
                highest = Some(highest.map_or(top, |h| h.max(top)));
            }
        }
    }
    highest
}

/// The query's answer against a scan of every cell at every centre of a
/// lattice about the extent, outside it included, and every radius of
/// `radii`.
fn query_equals_scan(mesh: &TerrainMesh, step: f32, radii: &[f32]) {
    let steps = |extent: f32| {
        let mut at = -3.0 * step;
        let mut out = Vec::new();
        while at <= extent + 3.0 * step {
            out.push(at);
            at += step;
        }
        out
    };
    for x in steps(mesh.width) {
        for z in steps(mesh.height) {
            for &r in radii {
                assert_eq!(
                    mesh.highest_within(x, z, r),
                    scanned_highest(mesh, x, z, r),
                    "centre ({x}, {z}), radius {r}"
                );
            }
        }
    }
}

// REN-159
#[test]
fn render_highest_within_equals_a_scan_of_every_cell_and_opens_few() {
    // The literal grids of REN-141 and REN-143: the 4 by 4 grid of cells of
    // 10 with a centre vertex at 30 and a corner at 7; a 12 by 7 grid of
    // cells of 10 with a ridge band across its middle rows, a pit, and a
    // peak over a floor of 4; and the 6 by 6 grid of peaks. Every centre
    // and radius puts a cell edge exactly on the disc's edge somewhere, a
    // disc wholly outside the map, a disc covering all of it, or a radius
    // of 0.
    let four = ok(TerrainMesh::build(&grid_map(
        4,
        4,
        40.0,
        40.0,
        1.0,
        |i, j| match (i, j) {
            (2, 2) => 30,
            (0, 0) => 7,
            _ => 0,
        },
    )));
    let ridge = ok(TerrainMesh::build(&grid_map(
        12,
        7,
        120.0,
        70.0,
        1.0,
        |i, j| match (i, j) {
            (_, 3 | 4) => 40,
            (9, 1) => -6,
            (2, 5) => 90,
            _ => 4,
        },
    )));
    let integer_radii = [0.0, 2.5, 5.0, 10.0, 15.0, 25.0, 50.0, 100.0, 500.0];
    query_equals_scan(&four, 5.0, &integer_radii);
    query_equals_scan(&ridge, 5.0, &integer_radii);
    query_equals_scan(&four, 3.7, &[0.0, 1.3, 7.07, 14.14, 33.3, 90.0]);
    query_equals_scan(&peak_mesh(), 31.1, &[0.0, 12.5, 60.0, 130.0, 300.0, 800.0]);
    highest_vertex_on_an_edge();
    grids_of_three_shapes();
    // A radius below 0 and a centre or radius that is not finite have no
    // answer.
    for (x, z, r) in [
        (5.0, 5.0, -0.5),
        (f32::NAN, 5.0, 1.0),
        (5.0, f32::INFINITY, 1.0),
        (5.0, 5.0, f32::NAN),
    ] {
        assert_eq!(four.highest_within(x, z, r), None, "({x}, {z}) {r}");
    }

    // A grid of 1,024 cells a side, a disc covering most of it opens a
    // number of blocks and cells far below the grid's million cells.
    let samples = (0..=1024_i16)
        .flat_map(|j| (0..=1024_i16).map(move |i| (i * 7 + j * 13) % 41))
        .collect();
    let big = ok(TerrainMesh::build(&supercom_scmap::Map {
        width: 1024.0,
        height: 1024.0,
        version: 60,
        preview: Vec::new(),
        heightmap: supercom_scmap::Heightmap {
            width: 1024,
            height: 1024,
            scale: 1.0,
            samples,
        },
        strata: Vec::new(),
        water: None,
        terrain_program: String::new(),
        low_mask: Vec::new(),
        high_mask: Vec::new(),
    }));
    for (x, z, r, count) in [(512.0, 512.0, 500.0, 15_957), (300.0, 700.0, 450.0, 7_097)] {
        let (answer, opened) = big.highest_within_opened(x, z, r);
        assert_eq!(
            opened, count,
            "({x}, {z}) {r} opens {opened} blocks and cells"
        );
        assert_eq!(answer, scanned_highest(&big, x, z, r), "({x}, {z}) {r}");
        assert!(
            opened <= OPENED_BOUND,
            "({x}, {z}) {r} opened {opened}, bound {OPENED_BOUND}"
        );
    }
}

/// Grids whose single highest vertex, 50 over a floor of 0, stands on the
/// south edge, on the east edge, and at the south-east corner, each with a
/// disc that covers the whole grid and one that covers only the last block of
/// 2 by 2 cells, which a maximum taken without the last vertices of a block
/// would miss.
fn highest_vertex_on_an_edge() {
    for (column, row) in [(4_u8, 8_u8), (8, 3), (8, 8)] {
        let mesh = ok(TerrainMesh::build(&grid_map(
            8,
            8,
            80.0,
            80.0,
            1.0,
            |i, j| if (i, j) == (column, row) { 50 } else { 0 },
        )));
        let (x, z) = (f32::from(column) * 10.0, f32::from(row) * 10.0);
        assert_eq!(
            mesh.highest_within(40.0, 40.0, 200.0),
            Some(50.0),
            "the disc over the whole grid, vertex ({column}, {row})"
        );
        // The last block holds the cells 6 and 7 along each axis; a disc
        // of 9 about its middle stays inside it.
        let last = (70.0_f32, 70.0_f32);
        let answer = mesh.highest_within(last.0, last.1, 9.0);
        assert_eq!(answer, scanned_highest(&mesh, last.0, last.1, 9.0));
        assert_eq!(
            answer,
            (x >= 60.0 && z >= 60.0).then_some(50.0).or(Some(0.0)),
            "the disc over the last block, vertex ({column}, {row})"
        );
        query_equals_scan(&mesh, 5.0, &[0.0, 5.0, 10.0, 25.0, 100.0]);
    }
}

/// Grids of three shapes, one of them not square and two with an odd count of
/// cells along an axis, whose heights follow a fixed arithmetic sequence.
fn grids_of_three_shapes() {
    for (columns, rows) in [(8_u8, 8_u8), (13, 6), (5, 11)] {
        let mesh = ok(TerrainMesh::build(&grid_map(
            columns,
            rows,
            f32::from(columns) * 10.0,
            f32::from(rows) * 10.0,
            1.0,
            |i, j| {
                let (i, j) = (i16::from(i), i16::from(j));
                ((i * 7 + j * 13 + i * j * 3) % 29) * 5 - 40
            },
        )));
        query_equals_scan(&mesh, 5.0, &[0.0, 2.5, 5.0, 10.0, 15.0, 25.0, 50.0, 500.0]);
    }
}

/// The most blocks and cells a disc covering most of a grid of 1,024 cells a
/// side may open: under 2 percent of the grid's 1,048,576 cells.
const OPENED_BOUND: usize = 20_000;

// REN-143
#[test]
fn render_clearance_and_clip_planes_hold_over_ridge_and_pit() {
    // A ridge band of 12 across the middle rows, a pit of -30 and a peak of
    // 40 at a corner, over a floor of 4.
    let band = map_with(4, 40, |i, j| match (i, j) {
        (3, 11) => Some(-30),
        (_, 7 | 8) => Some(12),
        _ => None,
    });
    let mut checked = 0;
    for (mesh, label) in [(&band, "band"), (&peak_mesh(), "peaks")] {
        for aspect in [1.0_f32, 16.0 / 9.0] {
            let probe = ok(Camera::for_mesh(mesh, aspect));
            let (near, far) = probe.zoom_range();
            let (width, height) = (mesh.width, mesh.height);
            let targets = [
                (width / 2.0, height / 2.0),
                (0.0, 0.0),
                (width, 0.0),
                (0.0, height),
                (width, height),
            ];
            for k in 0..7_u16 {
                let d = near + (far - near) * f32::from(k) / 6.0;
                for (x, z) in targets {
                    let camera = camera_at(mesh, aspect, d, x, z);
                    let f = frame(&camera, aspect);
                    let (clip_near, clip_far) = camera.clip_planes();
                    let r = camera.distance();
                    // (1) the eye is a unit over the drawn surface within
                    // its distance: the surface sampled on a lattice that
                    // always holds the vertices' own columns and rows.
                    for a in 0..=48_u16 {
                        for b in 0..=48_u16 {
                            let px = f.eye[0] - r + 2.0 * r * f32::from(a) / 48.0;
                            let pz = f.eye[2] - r + 2.0 * r * f32::from(b) / 48.0;
                            if (px - f.eye[0]).hypot(pz - f.eye[2]) > r {
                                continue;
                            }
                            if let Some(h) = mesh.height_at(px, pz) {
                                assert!(
                                    f.eye[1] - h >= 1.0 - 1e-3,
                                    "{label}: eye {:?} within a unit of the surface {h} at \
                                     ({px}, {pz}); distance {d}, target ({x}, {z}), aspect {aspect}",
                                    f.eye
                                );
                            }
                        }
                    }
                    for p in &mesh.positions {
                        if (p[0] - f.eye[0]).hypot(p[2] - f.eye[2]) <= r {
                            assert!(f.eye[1] - p[1] >= 1.0 - 1e-3, "{label}: vertex {p:?}");
                        }
                    }
                    // (2) every vertex in the view pyramid is between the
                    // planes.
                    for p in &mesh.positions {
                        if let Some(depth) = f.depth_inside(*p, 1e-4) {
                            checked += 1;
                            assert!(
                                depth >= clip_near && depth <= clip_far,
                                "{label}: vertex {p:?} at depth {depth} outside \
                                 {clip_near}..{clip_far}; distance {d}, target ({x}, {z}), \
                                 aspect {aspect}"
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(checked > 1000, "only {checked} vertices were in view");
}

// REN-144
#[test]
fn render_near_plane_is_half_cos_t_times_the_clearance() {
    // cos t = 1 / sqrt(1 + tan^2 32.5 (1 + 1 / aspect^2)) is 0.742942 at
    // aspect 1, 0.807325 at 16:9, and 0.822836 at 3440 by 1440.
    let aspects = [
        (1.0_f32, 0.742_942_f32),
        (16.0 / 9.0, 0.807_325),
        (3440.0 / 1440.0, 0.822_836),
    ];
    // A flat map seen at the near end: the eye's clearance is 3.92421 sin 40
    // = 2.52244 < 3.92421; near = cos t / 2 times it.
    let flat = map_with(2, 2, |_, _| None);
    for (aspect, cos_t) in aspects {
        let camera = camera_at(&flat, aspect, 3.924_21, 64.0, 64.0);
        let (near, _) = camera.clip_planes();
        let want = 0.5 * cos_t * NEAR_RISE;
        assert!(
            close(near, want, want * 1e-4),
            "aspect {aspect}: near plane {near} against {want}"
        );
    }
    // The eye is raised to a clearance of exactly 1 over a ridge of 6, so
    // the clearance in the plane's rule is 1 (less than the radius).
    let ridge = map_with(2, 2, |i, j| (matches!(i, 7..=9) && j == 9).then_some(6));
    for (aspect, cos_t) in aspects {
        let camera = camera_at(&ridge, aspect, 3.924_21, 64.0, 64.0);
        let (near, _) = camera.clip_planes();
        assert!(
            close(near, 0.5 * cos_t, 0.5 * cos_t * 1e-4),
            "aspect {aspect}: near plane {near} over the ridge"
        );
    }
    // Far from any ground the radius is the lesser: at the far end the eye
    // is its distance over the highest vertex.
    for (aspect, cos_t) in aspects {
        let far_camera = ok(Camera::for_mesh(&flat, aspect));
        let (near, _) = far_camera.clip_planes();
        let want = 0.5 * cos_t * far_camera.distance();
        assert!(
            close(near, want, want * 1e-4),
            "aspect {aspect}: far end near plane {near}"
        );
    }

    // The clearance is capped at the radius: at a zoom between the ends
    // (distance 40 over a 128-unit map) the target stands high above the low
    // flat ground, so the eye's actual clearance far exceeds its distance,
    // with the one vertex of 300 out of the eye's disc; the near plane is
    // half of cos(t) times the distance, 0.5 cos t * 40.
    let high = map_with(2, 300, |_, _| None);
    for (aspect, cos_t) in aspects {
        let between = camera_at(&high, aspect, 40.0, 64.0, 64.0);
        assert!(close(between.distance(), 40.0, 1e-3));
        let (near_plane, _) = between.clip_planes();
        let want = 0.5 * cos_t * 40.0;
        assert!(
            close(near_plane, want, want * 1e-4),
            "aspect {aspect}: near plane {near_plane} against {want} at distance 40"
        );
    }
}

// REN-146
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one test pins the ray over every frame and surface the clause names"
)]
fn render_cursor_ray_meets_the_drawn_surface_within_a_hundredth() {
    let flat = map_with(2, 2, |_, _| None);
    let camera = camera_at(&flat, 1.0, 8.0, 64.0, 64.0);
    let frame_size = (200, 200);

    // The centre pixel meets the ground under the target.
    let hit = camera.cursor_ground(&flat, [100.0, 100.0], frame_size);
    assert!(hit.is_some(), "the centre pixel meets the ground");
    let hit = hit.unwrap_or([0.0; 3]);
    assert!(
        close(hit[0], 64.0, 0.01) && close(hit[1], 2.0, 0.01) && close(hit[2], 64.0, 0.01),
        "centre pixel met {hit:?}, want (64, 2, 64)"
    );

    // Other pixels meet the plane the ground lies in where an independent
    // construction of the ray puts them.
    let f = frame(&camera, 1.0);
    for (px, py) in [(150.0_f32, 100.0_f32), (60.0, 140.0), (100.0, 30.0)] {
        let ndc = (px / 100.0 - 1.0, 1.0 - py / 100.0);
        let t = common::TAN_HALF_LENS;
        let dir = unit([
            f.forward[0] + f.right[0] * ndc.0 * t + f.up[0] * ndc.1 * t,
            f.forward[1] + f.right[1] * ndc.0 * t + f.up[1] * ndc.1 * t,
            f.forward[2] + f.right[2] * ndc.0 * t + f.up[2] * ndc.1 * t,
        ]);
        let along = (2.0 - f.eye[1]) / dir[1];
        let want = [f.eye[0] + along * dir[0], 2.0, f.eye[2] + along * dir[2]];
        let got = camera.cursor_ground(&flat, [px, py], frame_size);
        assert!(got.is_some(), "pixel ({px}, {py}) meets the ground");
        let got = got.unwrap_or([0.0; 3]);
        assert!(
            length_of(sub(got, want)) <= 0.01,
            "pixel ({px}, {py}) met {got:?}, want {want:?}"
        );
    }
    assert!(dot(f.forward, [0.0, 1.0, 0.0]) < 0.0);

    // A ray toward the flank of a step stops at the flank, not at the
    // plane behind it. North of z = 64 the ground stands at 10, with the
    // flank between rows at z = 56 (10) and z = 64 (0): its height there is
    // 1.25 (64 - z).
    let step = map_with(0, 0, |_, j| Some(if j <= 7 { 10 } else { 0 }));
    let near_step = camera_at(&step, 1.0, 8.0, 64.0, 70.0);
    let f = frame(&near_step, 1.0);
    let mut flank = None;
    for k in 1..=19_u8 {
        let ndc_y = f32::from(k) * 0.05;
        let t = common::TAN_HALF_LENS;
        let dir = unit([
            f.forward[0] + f.up[0] * ndc_y * t,
            f.forward[1] + f.up[1] * ndc_y * t,
            f.forward[2] + f.up[2] * ndc_y * t,
        ]);
        let along = (1.25 * (64.0 - f.eye[2]) - f.eye[1]) / (dir[1] + 1.25 * dir[2]);
        let z = f.eye[2] + along * dir[2];
        if (57.0..=63.0).contains(&z) {
            flank = Some((ndc_y, along, dir));
            break;
        }
    }
    assert!(
        flank.is_some(),
        "some pixel of the frame looks at the flank"
    );
    let (ndc_y, along, dir) = flank.unwrap_or_default();
    let want = [
        f.eye[0] + along * dir[0],
        f.eye[1] + along * dir[1],
        f.eye[2] + along * dir[2],
    ];
    let py = 100.0 - ndc_y * 100.0;
    let got = near_step.cursor_ground(&step, [100.0, py], frame_size);
    assert!(got.is_some(), "the flank pixel meets the surface");
    let got = got.unwrap_or([0.0; 3]);
    assert!(
        length_of(sub(got, want)) <= 0.01,
        "met {got:?}, the flank is at {want:?}"
    );
    let plane = f.eye[1] / -dir[1];
    assert!(
        (plane - along).abs() > 1.0,
        "the plane behind the flank is a different point"
    );

    // A pixel whose ray leaves the extent before meeting the surface meets
    // nothing: the target at the west edge, the left of the frame beyond it.
    let at_edge = camera_at(&flat, 1.0, 8.0, 0.0, 64.0);
    assert_eq!(at_edge.cursor_ground(&flat, [0.0, 100.0], frame_size), None);
    // A pixel that is not a place in the frame meets nothing.
    for pixel in [
        [f32::NAN, 10.0],
        [10.0, f32::INFINITY],
        [-1.0, 10.0],
        [10.0, 201.0],
        [201.0, 10.0],
    ] {
        assert_eq!(
            camera.cursor_ground(&flat, pixel, frame_size),
            None,
            "{pixel:?}"
        );
    }
    assert_eq!(camera.cursor_ground(&flat, [1.0, 1.0], (0, 200)), None);
    assert_eq!(camera.cursor_ground(&flat, [1.0, 1.0], (200, 0)), None);

    // A frame that is not square, three times as wide as it is tall, with
    // the camera's aspect ratio 3: the pixel (250, 50) is at 2 * 250 / 300 -
    // 1 = 2/3 across, so its ray leans 2/3 * tan(32.5 degrees) to the
    // right, and 1 - 2 * 50 / 100 = 0 up; it meets the flat ground at 2
    // where an independent construction puts it.
    let wide = camera_at(&flat, 3.0, 8.0, 64.0, 64.0);
    let f = frame(&wide, 3.0);
    let t = common::TAN_HALF_LENS;
    let across = (2.0 * 250.0 / 300.0 - 1.0) * t;
    let dir = unit([
        f.forward[0] + f.right[0] * across,
        f.forward[1] + f.right[1] * across,
        f.forward[2] + f.right[2] * across,
    ]);
    let along = (2.0 - f.eye[1]) / dir[1];
    let want = [f.eye[0] + along * dir[0], 2.0, f.eye[2] + along * dir[2]];
    let got = wide.cursor_ground(&flat, [250.0, 50.0], (300, 100));
    assert!(got.is_some(), "the pixel of a wide frame meets the ground");
    let got = got.unwrap_or([0.0; 3]);
    assert!(
        length_of(sub(got, want)) <= 0.01,
        "wide frame: met {got:?}, want {want:?}"
    );
    assert!(
        got[0] > 64.0 + 3.0,
        "east of the target by the aspect: {got:?}"
    );

    // Every pixel of the column above the centre whose ray meets the step's
    // flank, at whatever phase the ray's march falls in, lands within 0.01
    // along the ray of the meeting worked by hand, 1.25 (64 - z) = y.
    let f = frame(&near_step, 1.0);
    let mut flanks = 0;
    for k in 1..=19_u8 {
        let ndc_y = f32::from(k) * 0.05;
        let tan = common::TAN_HALF_LENS;
        let dir = unit([
            f.forward[0] + f.up[0] * ndc_y * tan,
            f.forward[1] + f.up[1] * ndc_y * tan,
            f.forward[2] + f.up[2] * ndc_y * tan,
        ]);
        let along = (1.25 * (64.0 - f.eye[2]) - f.eye[1]) / (dir[1] + 1.25 * dir[2]);
        let z = f.eye[2] + along * dir[2];
        if !(56.5..=63.5).contains(&z) {
            continue;
        }
        flanks += 1;
        let want = [f.eye[0] + along * dir[0], f.eye[1] + along * dir[1], z];
        let got = near_step.cursor_ground(&step, [100.0, 100.0 - ndc_y * 100.0], frame_size);
        let got = got.unwrap_or([0.0; 3]);
        let off = length_of(sub(got, [want[0], want[1], want[2]]));
        assert!(
            off <= 0.01,
            "pixel row {k}: met {got:?}, the flank is at {want:?}"
        );
    }
    assert!(flanks >= 3, "only {flanks} pixels look at the flank");

    // The march and the bisection end for any extent: on a map 200000 units
    // a side, where neighbouring f32 values far along the ray are farther
    // apart than the bisection's threshold, the strategic camera answers
    // the centre pixel within 0.05 of the ground under the target, in a
    // thread that is awaited for at most 10 seconds.
    let huge = flat_map(2, 2, 200_000.0, 200_000.0, 0);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mesh = ok(TerrainMesh::build(&huge));
    std::thread::spawn(move || {
        let camera = ok(Camera::for_mesh(&mesh, 1.0));
        let _ = sender.send(camera.cursor_ground(&mesh, [50.0, 50.0], (100, 100)));
    });
    let answered = receiver.recv_timeout(std::time::Duration::from_secs(10));
    assert!(
        answered.is_ok(),
        "the cursor ray did not end within 10 seconds on a map 200000 units wide"
    );
    let point = answered.ok().flatten().unwrap_or([0.0; 3]);
    assert!(
        length_of(sub(point, [100_000.0, 0.0, 100_000.0])) <= 0.05,
        "the centre pixel met {point:?}, want (100000, 0, 100000)"
    );

    // A ray that enters the extent below the drawn surface has no point and
    // one that enters above it keeps the meeting it finds: on a map 64 units
    // a side at 0 with its first vertex at -50, the camera at the near end
    // over the south edge has its eye beyond the extent; the bottom pixel's
    // ray reaches the extent under the ground, and a pixel higher up
    // enters over it and meets it at z = 63.0829: the eye stands 3.92421 sin
    // 40 = 2.52244 over the edge at z = 64 + 3.92421 cos 40 = 67.0063, the
    // pixel's ray falls 0.545 for each 0.84795 it runs north, so it meets
    // the ground 4.6268 along it.
    let edge = ok(TerrainMesh::build(&grid_map(
        64,
        64,
        64.0,
        64.0,
        1.0,
        |i, j| {
            if (i, j) == (0, 0) { -50 } else { 0 }
        },
    )));
    let mut south = ok(Camera::for_mesh(&edge, 1.0));
    south.zoom(&edge, -1000.0, ZoomSpeed::Fast);
    south.pan(&edge, 0.0, 1000.0);
    assert_eq!(
        south.cursor_ground(&edge, [50.0, 99.0], (100, 100)),
        None,
        "a ray that enters below the surface has no point"
    );
    let entered_over = south.cursor_ground(&edge, [50.0, 40.0], (100, 100));
    assert!(
        entered_over.is_some(),
        "a ray that enters over the surface meets it"
    );
    let entered_over = entered_over.unwrap_or([0.0; 3]);
    assert!(
        length_of(sub(entered_over, [32.0, 0.0, 63.0829])) <= 0.02,
        "met {entered_over:?}, want (32, 0, 63.0829)"
    );
}

fn length_of(a: [f32; 3]) -> f32 {
    length(a)
}

/// The point where the goal's ray through `pixel` of `frame` meets the
/// horizontal plane at height `y`, worked here from the camera's eye and
/// pitch alone: the view direction plus the pixel's share of the half-width
/// and half-height of the view at unit depth, tan 32.5 degrees and that over
/// the frame's aspect ratio.
fn plane_meeting(camera: &Camera, pixel: [f32; 2], frame: (f32, f32), y: f32) -> Option<[f32; 2]> {
    let (sin, cos) = camera.pitch().sin_cos();
    let tan_half = common::TAN_HALF_LENS;
    let aspect = frame.0 / frame.1;
    let across = (2.0 * pixel[0] / frame.0 - 1.0) * tan_half;
    let up = (1.0 - 2.0 * pixel[1] / frame.1) * tan_half / aspect;
    let direction = [across, -sin + up * cos, -cos - up * sin];
    let eye = camera.eye();
    let t = (y - eye[1]) / direction[1];
    (direction[1] < 0.0 && t.is_finite())
        .then(|| [eye[0] + t * direction[0], eye[2] + t * direction[2]])
}

/// The pixel of `frame` a point of the world projects to for `camera`.
fn pixel_over(camera: &Camera, place: [f32; 3], frame: (f32, f32)) -> [f32; 2] {
    let c = clip(&camera.view_projection(), place);
    [
        f32::midpoint(c[0] / c[3], 1.0) * frame.0,
        f32::midpoint(1.0, -c[1] / c[3]) * frame.1,
    ]
}

/// Whether the target stands strictly inside the region REN-013 allows at
/// the camera's distance, so the clamp does not bind.
fn clamp_is_free(camera: &Camera, width: f32) -> bool {
    let (near, far) = camera.zoom_range();
    let reach = ((far - camera.distance()) / (far - near)).clamp(0.0, 1.0);
    let half = width / 2.0;
    let t = camera.target();
    [t[0], t[2]].iter().all(|c| {
        (c - (half - half * reach)).abs() > 1e-3 && (c - (half + half * reach)).abs() > 1e-3
    })
}

/// The anchor a drawn camera at the far end takes over `place`.
fn anchor_over(
    drawn: &Camera,
    ground: &TerrainMesh,
    place: [f32; 3],
    frame: (u32, u32),
    frame_f: (f32, f32),
) -> Anchor {
    let pixel = pixel_over(drawn, place, frame_f);
    let met = drawn.cursor_ground(ground, pixel, frame);
    assert!(met.is_some(), "the cursor at {pixel:?} is over the ground");
    Anchor {
        place: met.unwrap_or([0.0; 3]),
        pixel,
        frame,
    }
}

const HELD_FRAME: (u32, u32) = (1600, 900);
const HELD_FRAME_F: (f32, f32) = (1600.0, 900.0);
const HELD_ASPECT: f32 = 16.0 / 9.0;

/// The six cases of REN-147: three places on each of two maps, held from
/// the far end to the near end.
fn held_over_six_cases() {
    let (frame, frame_f, aspect) = (HELD_FRAME, HELD_FRAME_F, HELD_ASPECT);
    // Six cases: three places, as fractions of the side, on maps 256 and
    // 1,024 units a side, over ground flat at 2.
    for side in [256.0_f32, 1024.0] {
        let ground = mesh_over(side, side, 2, 2);
        let drawn = ok(Camera::for_mesh(&ground, aspect));
        for (label, (fx, fz), binds) in [
            ("north-west corner", (0.03, 0.03), false),
            ("midway", (0.75, 0.65), false),
            ("south edge", (0.5, 0.99), true),
        ] {
            let place = [fx * side, 2.0, fz * side];
            let anchor = anchor_over(&drawn, &ground, place, frame, frame_f);
            let mut goal = drawn;
            let mut clamp_bound = false;
            for step in 0..60 {
                goal.zoom_toward(&ground, -1.0, ZoomSpeed::Normal, Some(anchor));
                clamp_bound |= !clamp_is_free(&goal, side);
                if clamp_is_free(&goal, side) {
                    let met = plane_meeting(&goal, anchor.pixel, frame_f, anchor.place[1]);
                    let met = met.unwrap_or([f32::NAN; 2]);
                    assert!(
                        (met[0] - anchor.place[0]).abs() <= 0.01
                            && (met[1] - anchor.place[2]).abs() <= 0.01,
                        "{side} {label} step {step}: meets {met:?}, place {place:?}"
                    );
                }
            }
            assert!(
                close(goal.distance(), goal.zoom_range().0, 1e-3),
                "{side} {label}: the near end is reached"
            );
            let met = plane_meeting(&goal, anchor.pixel, frame_f, anchor.place[1]);
            let met = met.unwrap_or([f32::NAN; 2]);
            assert!(
                (met[0] - anchor.place[0]).abs() <= 0.01
                    && (met[1] - anchor.place[2]).abs() <= 0.01,
                "{side} {label} at the near end: meets {met:?}, anchor {:?}",
                anchor.place
            );
            assert_eq!(
                clamp_bound, binds,
                "{side} {label}: the clamp binds on the way only at the south edge"
            );
        }
    }
}

/// A target the extent cannot reach, and the slope's tolerance.
fn held_where_the_extent_ends_and_on_a_slope() {
    let (frame, frame_f, aspect) = (HELD_FRAME, HELD_FRAME_F, HELD_ASPECT);
    // The place at the north-west corner with the cursor at the opposite
    // corner of the screen leaves the target at the clamp's corner.
    let ground = mesh_over(256.0, 256.0, 2, 2);
    let mut goal = ok(Camera::for_mesh(&ground, aspect));
    set_distance(&mut goal, &ground, 3.924_21);
    let corner = Anchor {
        place: [0.0, 2.0, 0.0],
        pixel: [1599.0, 899.0],
        frame,
    };
    goal.zoom_toward(&ground, -1.0, ZoomSpeed::Normal, Some(corner));
    let t = goal.target();
    assert!(
        close(t[0], 0.0, 1e-3) && close(t[2], 0.0, 1e-3),
        "the target is the clamp's corner, got {t:?}"
    );

    // On a plane rising 0.1 per unit east the place is held within 0.05
    // after a step.
    let slope = ok(TerrainMesh::build(&grid_map(
        16,
        16,
        160.0,
        160.0,
        1.0,
        |i, _| i16::from(i),
    )));
    let drawn = ok(Camera::for_mesh(&slope, aspect));
    let mut goal = drawn;
    set_distance(&mut goal, &slope, 40.0);
    let anchor = {
        let pixel = [900.0, 450.0];
        let met = goal.cursor_ground(&slope, pixel, frame);
        assert!(met.is_some(), "the cursor is over the slope");
        Anchor {
            place: met.unwrap_or([0.0; 3]),
            pixel,
            frame,
        }
    };
    goal.zoom_toward(&slope, -2.0, ZoomSpeed::Normal, Some(anchor));
    let met = plane_meeting(&goal, anchor.pixel, frame_f, anchor.place[1]);
    let met = met.unwrap_or([f32::NAN; 2]);
    assert!(
        (met[0] - anchor.place[0]).abs() <= 0.05 && (met[1] - anchor.place[2]).abs() <= 0.05,
        "on the slope the ray meets {met:?}, anchor {:?}",
        anchor.place
    );
}

/// The target a step toward the near end gives on the plane y = 2048 - 2 z,
/// worked here from the clause: the new distance, one plain settle, then
/// `passes` passes that each solve the target's x and z for the elevation
/// before them, clamp, and, when `settling`, derive the elevation again from
/// the plane under the new z. Returns (x, z, elevation) and whether the eye's
/// clearance would have raised the target at any pass; on this plane the
/// highest ground within the eye's distance is the vertex row at the
/// disc's north edge.
fn plane_passes(
    start: &Camera,
    place: [f32; 3],
    pixel: [f32; 2],
    frame: (f32, f32),
    passes: usize,
    settling: bool,
) -> ([f32; 3], bool) {
    let tan_half = common::TAN_HALF_LENS;
    let (near, far) = start.zoom_range();
    let distance = (start.distance() * 2.0_f32.powf(-0.4)).max(near);
    let nearness = (far - distance) / (far - near);
    // 40 degrees at the near end and a quarter turn at the far end, linear
    // in the logarithm of the distance.
    let share = (distance / near).ln() / (far / near).ln();
    let pitch = 0.698_131_7 + (std::f32::consts::FRAC_PI_2 - 0.698_131_7) * share;
    let (sin, cos) = pitch.sin_cos();
    let height = |z: f32| 2048.0 - 2.0 * z;
    let settle = |z: f32| height(z.clamp(0.0, 1024.0)) * nearness + 2048.0 * (1.0 - nearness);
    let reach = 512.0 * nearness;
    let clamp = |v: f32| v.clamp(512.0 - reach, 512.0 + reach);
    let (mut x, mut z) = (clamp(start.target()[0]), clamp(start.target()[2]));
    let mut y = settle(z);
    let mut raised = false;
    for _ in 0..passes {
        let across = (2.0 * pixel[0] / frame.0 - 1.0) * tan_half;
        let up = (1.0 - 2.0 * pixel[1] / frame.1) * tan_half / (frame.0 / frame.1);
        let direction = [across, -sin + up * cos, -cos - up * sin];
        let along = (y + distance * sin - place[1]) / -direction[1];
        x = clamp(place[0] - along * direction[0]);
        z = clamp(place[2] - along * direction[2] - distance * cos);
        if settling {
            y = settle(z);
            // The vertex row at the north edge of the eye's disc, a row of
            // 64 units, is the highest ground within it.
            let north = ((z + distance * cos - distance).max(0.0) / 64.0).floor();
            let highest_near = height(north * 64.0);
            raised |= y + distance * sin - highest_near < 1.0;
        }
    }
    ([x, z, y], raised)
}

// REN-147
#[test]
fn render_zoom_toward_makes_exactly_four_passes_that_settle_the_elevation() {
    // A plane that falls 2 units for each unit south: 64-unit rows 128 apart.
    // The eye's clearance does not raise the target at any pass, which the
    // arithmetic below checks; a raise would be part of it otherwise.
    let ground = ok(TerrainMesh::build(&grid_map(
        16,
        16,
        1024.0,
        1024.0,
        4.0,
        |_, j| i16::from(16 - j) * 32,
    )));
    let aspect = 16.0 / 9.0;
    let frame = (1600_u32, 900_u32);
    let mut camera = ok(Camera::for_mesh(&ground, aspect));
    set_distance(&mut camera, &ground, 800.0);
    pan_to(&mut camera, &ground, 512.0, 512.0);
    let start = camera;
    let (place, pixel) = ([520.0, 2048.0 - 600.0, 300.0], [1200.0, 200.0]);
    let anchor = Anchor {
        place,
        pixel,
        frame,
    };
    camera.zoom_toward(&ground, -1.0, ZoomSpeed::Normal, Some(anchor));
    let tolerance = 1e-3;
    let frame_f = (1600.0, 900.0);
    let (four, raised) = plane_passes(&start, place, pixel, frame_f, 4, true);
    assert!(!raised, "the clearance raises the target in this case");
    let t = camera.target();
    assert!(
        (t[0] - four[0]).abs() <= tolerance
            && (t[2] - four[1]).abs() <= tolerance
            && (t[1] - four[2]).abs() <= 10.0 * tolerance,
        "target {t:?}, four passes give {four:?}"
    );
    // The case tells the neighbours apart: two passes, three, and four that
    // do not derive the elevation again each miss by ten times the tolerance.
    for (passes, settling) in [(2, true), (3, true), (4, false)] {
        let (other, _) = plane_passes(&start, place, pixel, frame_f, passes, settling);
        let miss = (other[0] - four[0]).abs().max((other[1] - four[1]).abs());
        assert!(
            miss >= 10.0 * tolerance,
            "{passes} passes, settling {settling}: {other:?} against {four:?}"
        );
    }
}

// REN-147
#[test]
fn render_zoom_toward_keeps_the_pointed_place_under_the_cursor() {
    held_over_six_cases();
    held_where_the_extent_ends_and_on_a_slope();
    let (frame, frame_f, aspect) = (HELD_FRAME, HELD_FRAME_F, HELD_ASPECT);
    // A step at the near end changes no distance and still brings a place
    // that slipped back under the cursor.
    let flat = mesh_over(256.0, 256.0, 2, 2);
    let mut closest = ok(Camera::for_mesh(&flat, aspect));
    set_distance(&mut closest, &flat, 3.924_21);
    pan_to(&mut closest, &flat, 100.0, 100.0);
    let place = Anchor {
        place: [110.0, 2.0, 105.0],
        pixel: [800.0, 450.0],
        frame,
    };
    closest.zoom_toward(&flat, -3.0, ZoomSpeed::Fast, Some(place));
    assert!(close(closest.distance(), 3.924_21, 1e-4));
    let met = plane_meeting(&closest, place.pixel, frame_f, 2.0).unwrap_or([f32::NAN; 2]);
    assert!(
        (met[0] - 110.0).abs() <= 0.01 && (met[1] - 105.0).abs() <= 0.01,
        "meets {met:?}"
    );

    // A step toward the far end ignores the anchor and goes straight back; a
    // step with no anchor, or with one that is not a place, zooms straight
    // in; a step that is not finite changes nothing.
    let mut at_50 = ok(Camera::for_mesh(&flat, aspect));
    set_distance(&mut at_50, &flat, 50.0);
    pan_to(&mut at_50, &flat, 100.0, 100.0);
    let mut out = at_50;
    out.zoom_toward(&flat, 2.0, ZoomSpeed::Normal, Some(place));
    let mut plain = at_50;
    plain.zoom(&flat, 2.0, ZoomSpeed::Normal);
    assert_eq!(out, plain, "zooming out ignores the anchor");
    let mut straight = at_50;
    straight.zoom(&flat, -2.0, ZoomSpeed::Normal);
    let mut none = at_50;
    none.zoom_toward(&flat, -2.0, ZoomSpeed::Normal, None);
    assert_eq!(none, straight, "no anchor zooms straight in");
    for bad in [
        Anchor {
            place: [f32::NAN, 2.0, 0.0],
            ..place
        },
        Anchor {
            pixel: [f32::INFINITY, 1.0],
            ..place
        },
        // A pixel outside the frame of 1600 by 900: past the width, past
        // the height, and below 0.
        Anchor {
            pixel: [1600.5, 450.0],
            ..place
        },
        Anchor {
            pixel: [800.0, 900.5],
            ..place
        },
        Anchor {
            pixel: [-0.5, 450.0],
            ..place
        },
        Anchor {
            pixel: [800.0, -0.5],
            ..place
        },
    ] {
        let mut camera = at_50;
        camera.zoom_toward(&flat, -2.0, ZoomSpeed::Normal, Some(bad));
        assert_eq!(camera, straight, "an anchor that is not a place is none");
    }
    for steps in [f32::NAN, f32::INFINITY] {
        let mut camera = at_50;
        camera.zoom_toward(&flat, steps, ZoomSpeed::Normal, Some(place));
        assert_eq!(camera, at_50, "a step that is not finite changes nothing");
    }
}

// REN-152
#[test]
fn render_glide_step_is_a_shared_fraction_of_the_remaining_difference() {
    let ground = peak_mesh();
    let mut goal = ok(Camera::for_mesh(&ground, 1.0));
    set_distance(&mut goal, &ground, 200.0);
    pan_to(&mut goal, &ground, 300.0, 120.0);
    let start = {
        let mut c = ok(Camera::for_mesh(&ground, 1.0));
        set_distance(&mut c, &ground, 300.0);
        pan_to(&mut c, &ground, 200.0, 100.0);
        c
    };
    let (d0, g0) = (start.distance(), goal.distance());
    let (from, to) = (start.target(), goal.target());

    // One time constant of 0.08 s covers 1 - 1/e = 0.632121 of the way, in
    // the distance and the target together.
    let mut one = start;
    one.approach(&ground, &goal, 0.08);
    let share = 0.632_120_6;
    assert!(
        close(one.distance(), d0 + (g0 - d0) * share, 5e-3),
        "distance {} at one constant",
        one.distance()
    );
    let moved = one.target();
    assert!(
        close(moved[0], from[0] + (to[0] - from[0]) * share, 5e-3)
            && close(moved[2], from[2] + (to[2] - from[2]) * share, 5e-3),
        "target {moved:?}"
    );

    // Two steps equal one of the sum, within 1e-5.
    for (t1, t2) in [(0.016, 0.02), (0.05, 0.001), (0.3, 0.2)] {
        let (mut two, mut sum) = (start, start);
        two.approach(&ground, &goal, t1);
        two.approach(&ground, &goal, t2);
        sum.approach(&ground, &goal, t1 + t2);
        let (a, b) = (two.target(), sum.target());
        let same = |p: f32, q: f32| close(p, q, 1e-5 * p.abs().max(q.abs()).max(1.0));
        assert!(
            same(a[0], b[0]) && same(a[2], b[2]) && same(two.distance(), sum.distance()),
            "{a:?} against {b:?} for {t1} and {t2}"
        );
        assert!(
            close(a[1], b[1], 1e-2),
            "elevations {} against {} for {t1} and {t2}",
            a[1],
            b[1]
        );
    }

    // A zero time changes nothing; a time that is not finite or is
    // negative changes nothing.
    for seconds in [0.0, -0.1, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut same = start;
        same.approach(&ground, &goal, seconds);
        assert_eq!(same, start, "a time of {seconds} changed the camera");
    }

    // The glide never passes the goal, and a long time reaches it.
    let mut walker = start;
    let mut last = (walker.distance() - g0).abs();
    for _ in 0..200 {
        walker.approach(&ground, &goal, 0.016);
        let now = (walker.distance() - g0).abs();
        assert!(now <= last + 1e-4, "the distance moved away from the goal");
        assert!(
            walker.distance() >= g0 - 1e-3 && walker.distance() <= d0 + 1e-3,
            "the distance {} passed the goal {g0}",
            walker.distance()
        );
        last = now;
    }
    walker.approach(&ground, &goal, 1e6);
    assert!(close(walker.distance(), g0, 1e-3));
    assert!(close(walker.target()[0], to[0], 1e-2) && close(walker.target()[2], to[2], 1e-2));

    // No intermediate camera needs the clamp of the target.
    let mut halfway = start;
    halfway.approach(&ground, &goal, 0.05);
    let mut clamped = halfway;
    clamped.pan(&ground, 0.0, 0.0);
    assert!(
        close(halfway.target()[0], clamped.target()[0], 1e-3)
            && close(halfway.target()[2], clamped.target()[2], 1e-3),
        "{:?} against its clamp {:?}",
        halfway.target(),
        clamped.target()
    );

    // The target's elevation is derived from the ground, never
    // interpolated: it is the elevation a camera set to the same distance
    // and target has.
    let mut glided = start;
    glided.approach(&ground, &goal, 0.05);
    let mut direct = ok(Camera::for_mesh(&ground, 1.0));
    set_distance(&mut direct, &ground, glided.distance());
    pan_to(&mut direct, &ground, glided.target()[0], glided.target()[2]);
    assert!(
        close(glided.target()[1], direct.target()[1], 1e-2),
        "elevation {} against the derived {}",
        glided.target()[1],
        direct.target()[1]
    );
}

/// The record's entries of the form `key = number` and `key = [numbers]`,
/// as lists; an array may run over several lines, as the formatter lays out
/// a long one, and lines of any other form (comments, tables, strings) are
/// skipped.
fn read_record(
    path: &std::path::Path,
) -> Result<std::collections::HashMap<String, Vec<f64>>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut numbers = std::collections::HashMap::new();
    let mut lines = text.lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, mut value) = (key.trim(), value.trim().to_string());
        if key.starts_with('#') || value.starts_with('"') || value == "true" || value == "false" {
            continue;
        }
        while value.starts_with('[') && !value.ends_with(']') {
            let (_, more) = lines
                .next()
                .ok_or_else(|| format!("line {}: {key}: the array is not closed", index + 1))?;
            value.push_str(more.trim());
        }
        let inner = value
            .strip_prefix('[')
            .and_then(|v| v.strip_suffix(']'))
            .unwrap_or(&value);
        let parsed: Result<Vec<f64>, _> = inner
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(str::parse)
            .collect();
        let list = parsed.map_err(|e| format!("line {}: {key}: {e}", index + 1))?;
        numbers.insert(key.to_string(), list);
    }
    Ok(numbers)
}

// REN-161
#[test]
fn render_camera_agrees_with_the_original_at_its_near_end_and_step() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/spec_eval/sim/observed/REN-161.toml");
    let record = ok(read_record(&path));
    let list = |key: &str| -> Vec<f64> {
        ok(record
            .get(key)
            .cloned()
            .ok_or(format!("the record has no number line {key}")))
    };
    let one = |key: &str| list(key)[0];
    let relative = |a: f64, b: f64| ((a - b) / b).abs();

    // The record's screen: 3440 by 1440 pixels, on a square map 256 units
    // a side.
    let aspect = 3440.0_f32 / 1440.0;
    let ground = mesh_over(256.0, 256.0, 0, 50);
    let mut camera = ok(Camera::new(256.0, 256.0, 0.0, 50.0, aspect));
    let (near, far) = camera.zoom_range();

    // This project's step in each direction, from inside the range.
    camera.zoom(&ground, -1.0, ZoomSpeed::Normal);
    let step_in = f64::from(camera.distance() / far);
    let middle = camera.distance();
    camera.zoom(&ground, 1.0, ZoomSpeed::Normal);
    let step_out = f64::from(camera.distance() / middle);
    assert!(
        relative(step_in, one("step_in")) < 1e-5,
        "step toward the near end {step_in} against {}",
        one("step_in")
    );
    assert!(
        relative(step_out, one("step_out")) < 1e-5,
        "step toward the far end {step_out} against {}",
        one("step_out")
    );
    for (key, ours) in [("rested_zoom_in", step_in), ("rested_zoom_out", step_out)] {
        let rests = list(key);
        assert_eq!(rests.len(), 20, "{key} holds a rest and 19 more");
        for (k, pair) in rests.windows(2).take(18).enumerate() {
            assert!(
                relative(ours, pair[1] / pair[0]) < 1e-5,
                "{key}: click {} ratio {} against ours {ours}",
                k + 1,
                pair[1] / pair[0]
            );
        }
    }

    // The near end, and the view there.
    camera.zoom(&ground, -1000.0, ZoomSpeed::Normal);
    let m = camera.view_projection();
    let tan_half = f64::from(1.0 / m[0][0]);
    let width = 2.0 * f64::from(camera.distance()) * tan_half;
    assert!(
        (width - one("near_zoom")).abs() < 1e-4,
        "the view's width at the target at the near end is {width}"
    );
    let pitch = f64::from(camera.pitch()).to_degrees();
    assert!(
        (pitch - one("near_pitch_degrees")).abs() < 1e-3,
        "the pitch at the near end is {pitch} degrees"
    );
    let lens = 2.0 * tan_half.atan().to_degrees();
    assert!(
        (lens - one("lens_width_degrees_at_near")).abs() < 0.1,
        "the horizontal lens is {lens} degrees"
    );
    assert!(
        (f64::from(near) - one("eye_distance_at_near")).abs() < 0.01,
        "the near end is {near}"
    );
}
