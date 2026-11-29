//! Hermetic behaviour of `supercom-render` over maps built in code. No game
//! is needed and nothing is drawn: every test builds a synthetic heightmap
//! and checks the grid, the water plane, the camera, or the shading against
//! a computation written here independently of the crate.

mod common;

use common::{
    clip, close, cross, dot, finite_matrix, flat_map, frame, grid_map, length, ok, pan_to,
    peak_mesh, projects_inside, set_distance, sub, to_usize, unit, with_water,
};
use supercom_render::{
    Camera, Error, Instance, LIGHT_DIRECTION, Model, Style, TerrainMesh, WaterPlane, ZoomSpeed,
    check_instances, check_model, grid_vertex_count, instances_fit, model_fits, normalize_height,
    placement, shade, shade_lit, surface_format,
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
    set_distance(&mut camera, 200.0);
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
fn render_target_projects_to_centre_on_highest_plane() {
    let mut camera = ok(Camera::new(512.0, 256.0, 3.0, 90.0, 16.0 / 9.0));
    for (distance, x, z) in [(1e9, 0.0, 0.0), (300.0, 100.0, -50.0), (0.0, 1e9, 1e9)] {
        set_distance(&mut camera, distance);
        pan_to(&mut camera, x, z);
        let t = camera.target();
        assert!(
            close(t[1], 90.0, 1e-4),
            "target {t:?} off the highest plane"
        );
        assert!(camera.eye()[1] >= t[1]);
        assert!(close(length(sub(camera.eye(), t)), camera.distance(), 1e-2));
        let c = clip(&camera.view_projection(), t);
        assert!(c[3] > 0.0);
        assert!(
            close(c[0] / c[3], 0.0, 1e-4) && close(c[1] / c[3], 0.0, 1e-4),
            "{c:?}"
        );
    }
}

// REN-010
#[test]
fn render_zoom_range_far_end_is_the_strategic_view() {
    let tan = std::f32::consts::FRAC_PI_8.tan();
    for aspect in [1.0_f32, 16.0 / 9.0, 0.5] {
        let camera = ok(Camera::new(512.0, 256.0, 0.0, 50.0, aspect));
        let (near, far) = camera.zoom_range();
        assert!(close(near, 8.0, 1e-6), "near end {near}");
        let want = (256.0 / (tan * aspect)).max(128.0 / tan);
        assert!(close(far, want, want * 1e-4), "far end {far}, want {want}");
        assert!(
            close(camera.distance(), far, far * 1e-5),
            "starts at the strategic view"
        );
    }

    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 50.0, 1.0));
    let (near, far) = camera.zoom_range();
    let range = far - near;
    camera.zoom(-1.0, ZoomSpeed::Normal);
    assert!(close(camera.distance(), far - 0.02 * range, range * 1e-4));
    camera.zoom(-1.0, ZoomSpeed::Fast);
    assert!(close(camera.distance(), far - 0.10 * range, range * 1e-4));
    camera.zoom(0.5, ZoomSpeed::Fast);
    assert!(close(camera.distance(), far - 0.06 * range, range * 1e-4));
    camera.zoom(1000.0, ZoomSpeed::Normal);
    assert!(
        close(camera.distance(), far, far * 1e-5),
        "clamped to the far end"
    );
    camera.zoom(-1000.0, ZoomSpeed::Fast);
    assert!(
        close(camera.distance(), near, 1e-4),
        "clamped to the near end"
    );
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
            camera.zoom(-1000.0, ZoomSpeed::Fast);
            pan_to(&mut camera, corner[0], corner[2]);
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
                camera.zoom(1.0, ZoomSpeed::Normal);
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

        camera.go_strategic();
        let (_, far) = camera.zoom_range();
        let (near, _) = camera.zoom_range();
        let steps = -0.01 * far / (0.02 * (far - near));
        camera.zoom(steps, ZoomSpeed::Normal);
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
    let mut camera = ok(Camera::new(512.0, 512.0, 0.0, 100.0, 1.0));
    let (near, far) = camera.zoom_range();
    let pitch_of = |c: &Camera| (c.eye()[1] - c.target()[1]).atan2(c.eye()[2] - c.target()[2]);
    assert!(
        close(pitch_of(&camera), std::f32::consts::FRAC_PI_2, 1e-4),
        "straight down at far"
    );
    camera.zoom(-1000.0, ZoomSpeed::Normal);
    assert!(
        close(pitch_of(&camera), 35.0_f32.to_radians(), 1e-4),
        "35 degrees at near"
    );

    let mut previous = pitch_of(&camera);
    let mut seen = 0;
    for k in 0..=100_u16 {
        set_distance(&mut camera, near + (far - near) * f32::from(k) / 100.0);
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

    set_distance(&mut camera, f32::midpoint(near, far));
    assert!(
        close(camera.pitch(), 62.5_f32.to_radians(), 1e-3),
        "pitch at the middle of the range is {}",
        camera.pitch()
    );

    for d in [near, far] {
        set_distance(&mut camera, d);
        pan_to(&mut camera, 256.0, 256.0);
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
    let (near, far) = camera.zoom_range();
    pan_to(&mut camera, 1e6, 1e6);
    assert!(
        close(camera.target()[0], 256.0, 1e-3),
        "at the far end the target is the centre"
    );
    assert!(close(camera.target()[2], 128.0, 1e-3));

    camera.zoom(-1000.0, ZoomSpeed::Normal);
    pan_to(&mut camera, 256.0, 128.0);
    camera.pan(30.0, -20.0);
    let t = camera.target();
    assert!(
        close(t[0], 286.0, 1e-3) && close(t[2], 108.0, 1e-3),
        "plain move {t:?}"
    );
    camera.pan(1e6, 1e6);
    let t = camera.target();
    assert!(
        close(t[0], 512.0, 1e-3) && close(t[2], 256.0, 1e-3),
        "clamped to the corner {t:?}"
    );
    camera.pan(-1e7, -1e7);
    let t = camera.target();
    assert!(
        close(t[0], 0.0, 1e-3) && close(t[2], 0.0, 1e-3),
        "clamped to the origin {t:?}"
    );

    let mut checked = 0;
    for k in 0..=20_u16 {
        set_distance(&mut camera, near + (far - near) * f32::from(k) / 20.0);
        for (x, z) in [(0.0, 0.0), (512.0, 256.0), (512.0, 0.0), (0.0, 256.0)] {
            pan_to(&mut camera, x, z);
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
                set_distance(&mut camera, near + (far - near) * fraction);
                pan_to(&mut camera, target[0], target[1]);
                let f = frame(&camera, aspect);
                let (clip_near, clip_far) = camera.clip_planes();
                assert!(
                    f.eye[1] > mesh.highest,
                    "eye {:?} not above the peak",
                    f.eye
                );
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
    ridge_camera.zoom(100.0, ZoomSpeed::Normal);
    let wanted = [
        (77.254_83, 38.627_42, 138.291_5),
        // At the near end the pitch is 35 degrees: near = 8 sin p / (sin p +
        // tan 22.5 cos p) / 2 = 2.51326 and far = 1.1 hypot(90.5097 + 8 cos p,
        // 8 sin p + 10) = 107.9684.
        (8.0, 2.513_26, 107.968_4),
    ];
    for (k, (distance, want_near, want_far)) in wanted.into_iter().enumerate() {
        if k == 1 {
            ridge_camera.zoom(-100.0, ZoomSpeed::Normal);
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
fn render_aspect_change_recomputes_range_and_reclamps() {
    let tan = std::f32::consts::FRAC_PI_8.tan();
    let mut camera = ok(Camera::new(512.0, 256.0, 0.0, 50.0, 1.0));
    let far_at = |aspect: f32| (256.0 / (tan * aspect)).max(128.0 / tan);
    let (_, far_square) = camera.zoom_range();
    assert!(close(far_square, far_at(1.0), far_square * 1e-4));

    assert!(camera.set_aspect(4.0).is_ok());
    let (near, far_wide) = camera.zoom_range();
    assert!(
        far_wide < far_square,
        "a wider screen needs a shorter far end"
    );
    assert!(close(far_wide, far_at(4.0), far_wide * 1e-4));
    assert!(close(near, 8.0, 1e-6));
    assert!(
        close(camera.distance(), far_wide, far_wide * 1e-5),
        "distance re-clamped to the new far end"
    );

    // On a square extent, aspect 2 leaves the vertical half-extent binding,
    // so the distance stays 32 / tan(22.5 degrees) and the stored aspect
    // alone puts the east edge's midpoint at half the screen's half-width.
    let square = flat_map(64, 64, 64.0, 64.0, 0);
    let mut stretched = ok(Camera::for_mesh(&ok(TerrainMesh::build(&square)), 1.0));
    stretched.zoom(100.0, ZoomSpeed::Normal);
    assert!(stretched.set_aspect(2.0).is_ok());
    assert!(
        close(stretched.distance(), 77.254_83, 77.254_83 * TOL),
        "distance {}",
        stretched.distance()
    );
    let m = stretched.view_projection();
    let east = clip(&m, [64.0, 0.0, 32.0]);
    let north = clip(&m, [32.0, 0.0, 0.0]);
    assert!(
        close(east[0] / east[3], 0.5, 1e-4),
        "east edge at {}",
        east[0] / east[3]
    );
    assert!(
        close(north[1] / north[3], 1.0, 1e-4),
        "north edge at {}",
        north[1] / north[3]
    );

    // An aspect at which the strategic view would be no farther than the
    // near end (8) is refused and leaves the camera as it was: 7.24 at aspect
    // 100 (3 / tan 22.5 degrees) against 618.04 at aspect 1.
    let mut tall = ok(Camera::new(512.0, 6.0, 0.0, 0.0, 1.0));
    let kept = tall;
    assert!(matches!(
        tall.set_aspect(100.0),
        Err(Error::ExtentTooSmall { .. })
    ));
    assert_eq!(tall, kept, "a refused aspect ratio changes nothing");

    let mut narrowed = ok(Camera::new(512.0, 256.0, 0.0, 50.0, 1.0));
    set_distance(&mut narrowed, 200.0);
    pan_to(&mut narrowed, 512.0, 256.0);
    let offset_before = narrowed.target()[0] - 256.0;
    assert!(narrowed.set_aspect(4.0).is_ok());
    let (narrow_near, narrow_far) = narrowed.zoom_range();
    let share = (narrow_far - 200.0) / (narrow_far - narrow_near);
    let t = narrowed.target();
    assert!(
        256.0 * share < offset_before,
        "the change must narrow the reach"
    );
    assert!(
        (t[0] - 256.0).abs() <= 256.0 * share + 1e-2
            && (t[2] - 128.0).abs() <= 128.0 * share + 1e-2,
        "target {t:?} re-clamped to the narrowed reach {share}"
    );

    camera.zoom(-1000.0, ZoomSpeed::Normal);
    pan_to(&mut camera, 512.0, 256.0);
    assert!(camera.set_aspect(0.5).is_ok());
    let (_, far_tall) = camera.zoom_range();
    assert!(close(far_tall, far_at(0.5), far_tall * 1e-4));
    assert!(
        close(camera.distance(), near, 1e-4),
        "an in-range distance stays"
    );
    assert!(close(camera.target()[0], 512.0, 1e-3));

    camera.zoom(1000.0, ZoomSpeed::Normal);
    assert!(
        close(camera.target()[0], 256.0, 1e-2),
        "far end re-centres the target"
    );
    let before = camera;
    for bad in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        assert!(
            matches!(camera.set_aspect(bad), Err(Error::BadAspect { .. })),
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
        // A strategic view of 3 / tan 22.5 = 7.24 is no farther than 8.
        (6.0, 6.0, 0.0, 1.0, 1.0),
    ] {
        assert!(
            Camera::new(w, h, lo, hi, a).is_err(),
            "accepted extent {w} by {h}, elevations {lo}..{hi}, aspect {a}"
        );
    }
    assert!(
        Camera::new(10.0, 10.0, 0.0, 1.0, 1.0).is_ok(),
        "a strategic view of 5 / tan 22.5 = 12.07 is farther than the near end 8"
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
    camera.zoom(-10.0, Normal);
    camera.pan(30.0, -12.0);
    let before = camera;
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        for speed in [Normal, Fast] {
            camera.zoom(bad, speed);
            assert_eq!(camera, before, "zoom by {bad} changed the camera");
        }
        for (dx, dz) in [(bad, 1.0), (1.0, bad), (bad, bad)] {
            camera.pan(dx, dz);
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
    // One instance is 76 bytes: sixteen floats of transform, three of colour.
    assert!(instances_fit(0, 0).is_ok());
    assert!(instances_fit(1, 76).is_ok());
    assert!(matches!(
        instances_fit(1, 75),
        Err(Error::InstancesTooLarge {
            count: 1,
            bytes: 76,
            limit: 75
        })
    ));
    assert!(instances_fit(3, 228).is_ok());
    assert!(instances_fit(3, 227).is_err());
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
