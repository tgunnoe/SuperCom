//! The GPU side against the crate's pure functions. The `conformance_gpu_`
//! tests draw offscreen and read the frame back; they depend on an adapter,
//! not on the install (the two that also read the install call
//! `require_game` first). With no adapter they print `SKIP: <reason>` and
//! pass; with `SUPERCOM_REQUIRE_GPU=1` they fail instead. When
//! `SUPERCOM_RENDER_DUMP` names an absolute directory outside the
//! repository, each frame read back is also written there as a binary PPM.

use std::ffi::OsString;
use std::fmt::Debug;
use std::path::{Path, PathBuf};
use std::{env, fs, sync::mpsc};
use supercom_render::{
    AMBIENT, Blend, CLEAR_COLOR, Camera, Error, Filtering, GpuGate, Instance, LIGHT_DIRECTION,
    Layer, Model, ModelTextures, RAMP, Renderer, Style, TerrainMesh, TerrainTextures, TextureFault,
    TextureItem, TextureLevel, WATER_COLOR, WaterPlane, ZoomSpeed, gpu_gate, grid_fits,
    model_shader_source, normalize_height, placement, shade, shader_source,
    textured_model_shader_source, textured_shader_source,
};
use supercom_scmap::{Heightmap, Map, Water};
use wgpu::{
    Backends, BufferDescriptor, BufferUsages, Extent3d, MapMode, Origin3d, PollType,
    TexelCopyBufferInfo, TexelCopyBufferLayout, TexelCopyTextureInfo, TextureAspect,
    TextureDescriptor, TextureDimension, TextureFormat, TextureUsages, TextureViewDescriptor,
};

type Rgb = [u8; 3];

/// Per-channel tolerance in 255ths: a cell of rounding to 8 bits plus the
/// GPU's arithmetic against the CPU's.
const TOLERANCE: f64 = 2.0;

/// The default maximum buffer size wgpu requests: 256 MiB.
const DEFAULT_MAX_BUFFER: u64 = 256 << 20;

#[expect(
    clippy::panic,
    reason = "test support; clippy.toml exempts only #[test] functions"
)]
fn fail(message: &str) -> ! {
    panic!("{message}")
}

#[expect(
    clippy::expect_used,
    reason = "test support; clippy.toml exempts only #[test] functions"
)]
#[track_caller]
fn must<T, E: Debug>(result: Result<T, E>, what: &str) -> T {
    result.expect(what)
}

fn to_usize(n: u32) -> usize {
    must(usize::try_from(n), "a u32 fits usize")
}

/// A pixel coordinate from a non-negative real, clamped to `0..limit`.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the value is clamped to the pixel range before the cast"
)]
fn pixel_index(v: f64, limit: u32) -> u32 {
    (v.floor().max(0.0) as u32).min(limit - 1)
}

// ---- the adapter and the skip rule ------------------------------------

fn require_gpu() -> bool {
    env::var("SUPERCOM_REQUIRE_GPU").is_ok_and(|value| value == "1")
}

/// A renderer for `format`, or `None` after printing `SKIP: <reason>` when
/// no adapter exists and none is required. Prints the adapter when one runs.
fn gpu(format: TextureFormat) -> Option<Renderer> {
    let made = Renderer::new(format);
    let found = !matches!(made, Err(Error::NoAdapter { .. }));
    match gpu_gate(found, require_gpu()) {
        GpuGate::Skip(reason) => {
            eprintln!("SKIP: {reason}");
            None
        }
        GpuGate::Fail(reason) => fail(&reason),
        GpuGate::Run => {
            let renderer = must(made, "the renderer is built on the adapter found");
            println!(
                "adapter: {} ({:?}), format {format:?}",
                renderer.adapter_name(),
                renderer.backend()
            );
            Some(renderer)
        }
    }
}

// ---- colours -----------------------------------------------------------

/// The 0-to-255 value a linear channel reads back as in a format with or
/// without the sRGB transfer function.
fn encode(linear: f32, srgb: bool) -> f64 {
    let l = f64::from(linear).clamp(0.0, 1.0);
    let v = if srgb {
        if l <= 0.003_130_8 {
            l * 12.92
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        }
    } else {
        l
    };
    v * 255.0
}

fn expected(color: [f32; 3], format: TextureFormat) -> [f64; 3] {
    color.map(|c| encode(c, format.is_srgb()))
}

fn near(pixel: Rgb, want: [f64; 3]) -> bool {
    pixel
        .iter()
        .zip(want)
        .all(|(&got, want)| (f64::from(got) - want).abs() <= TOLERANCE)
}

fn luminance(pixel: Rgb) -> i32 {
    pixel.iter().map(|&c| i32::from(c)).sum()
}

// ---- frames ------------------------------------------------------------

struct Frame {
    format: TextureFormat,
    width: u32,
    height: u32,
    pixels: Vec<Rgb>,
}

impl Frame {
    fn at(&self, x: u32, y: u32) -> Rgb {
        self.pixels[to_usize(y * self.width + x)]
    }

    fn is_clear(&self, x: u32, y: u32) -> bool {
        near(self.at(x, y), expected(CLEAR_COLOR, self.format))
    }

    fn is_water(&self, x: u32, y: u32) -> bool {
        near(self.at(x, y), expected(WATER_COLOR, self.format))
    }

    fn is_terrain(&self, x: u32, y: u32) -> bool {
        !self.is_clear(x, y) && !self.is_water(x, y)
    }

    /// The first row from the top, and the last from the bottom, in column
    /// `x` that is not the clear colour.
    fn column_span(&self, x: u32) -> Option<(u32, u32)> {
        let first = (0..self.height).find(|&y| !self.is_clear(x, y))?;
        let last = (0..self.height).rev().find(|&y| !self.is_clear(x, y))?;
        Some((first, last))
    }

    /// The first column from the left, and the last from the right, in row
    /// `y` that is not the clear colour.
    fn row_span(&self, y: u32) -> Option<(u32, u32)> {
        let first = (0..self.width).find(|&x| !self.is_clear(x, y))?;
        let last = (0..self.width).rev().find(|&x| !self.is_clear(x, y))?;
        Some((first, last))
    }

    fn count(&self, test: impl Fn(&Self, u32, u32) -> bool) -> usize {
        let mut n = 0;
        for y in 0..self.height {
            for x in 0..self.width {
                n += usize::from(test(self, x, y));
            }
        }
        n
    }
}

/// Draws one frame into a fresh offscreen texture of the renderer's format
/// and reads it back with row 0 at the top.
fn draw_frame(
    renderer: &mut Renderer,
    camera: &Camera,
    (width, height): (u32, u32),
    label: &str,
) -> Frame {
    let format = renderer.format();
    let device = renderer.device().clone();
    let size = Extent3d {
        width,
        height,
        depth_or_array_layers: 1,
    };
    let texture = device.create_texture(&TextureDescriptor {
        label: Some("offscreen"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    must(
        renderer.draw(camera, &view, (width, height)),
        "the draw call accepts a well-formed target",
    );

    let row_bytes = (width * 4).next_multiple_of(256);
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("readback"),
        size: u64::from(row_bytes) * u64::from(height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: &texture,
            mip_level: 0,
            origin: Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row_bytes),
                rows_per_image: Some(height),
            },
        },
        size,
    );
    renderer.queue().submit([encoder.finish()]);
    let (sender, receiver) = mpsc::channel();
    buffer.map_async(MapMode::Read, .., move |result| {
        // The receiver outlives the wait below; a failed send only means
        // the test already failed.
        drop(sender.send(result));
    });
    must(
        device.poll(PollType::wait_indefinitely()),
        "the device finishes the copy",
    );
    must(
        must(receiver.recv(), "the map callback runs"),
        "the readback buffer maps",
    );
    let swap = matches!(
        format,
        TextureFormat::Bgra8Unorm | TextureFormat::Bgra8UnormSrgb
    );
    let mapped = must(buffer.get_mapped_range(..), "the buffer is mapped");
    let mut pixels = Vec::new();
    for y in 0..height {
        let start = to_usize(y * row_bytes);
        for x in 0..width {
            let at = start + to_usize(x) * 4;
            let (a, b, c) = (mapped[at], mapped[at + 1], mapped[at + 2]);
            pixels.push(if swap { [c, b, a] } else { [a, b, c] });
        }
    }
    drop(mapped);
    let frame = Frame {
        format,
        width,
        height,
        pixels,
    };
    dump(&frame, label);
    frame
}

/// The directory `SUPERCOM_RENDER_DUMP` names, or `None` when unset; an
/// error when it is not absolute or lies inside the repository.
fn dump_directory(var: Option<OsString>, root: &Path) -> Result<Option<PathBuf>, String> {
    let Some(var) = var.filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let dir = PathBuf::from(var);
    if !dir.is_absolute() {
        return Err(format!(
            "SUPERCOM_RENDER_DUMP {} is not an absolute directory",
            dir.display()
        ));
    }
    if dir.starts_with(root) {
        return Err(format!(
            "SUPERCOM_RENDER_DUMP {} lies inside the repository {}; a dumped frame must never be tracked",
            dir.display(),
            root.display()
        ));
    }
    Ok(Some(dir))
}

/// Writes `frame` as a binary PPM named for `label` when the dump variable
/// is set; writes nothing when it is not.
fn dump(frame: &Frame, label: &str) {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .map_or_else(
            || fail("the crate sits two levels below the root"),
            Path::to_path_buf,
        );
    let dir = match dump_directory(env::var_os("SUPERCOM_RENDER_DUMP"), &root) {
        Ok(Some(dir)) => dir,
        Ok(None) => return,
        Err(why) => fail(&why),
    };
    must(fs::create_dir_all(&dir), "the dump directory is created");
    let mut bytes = format!("P{}\n{} {}\n255\n", 6, frame.width, frame.height).into_bytes();
    bytes.extend(frame.pixels.iter().flatten());
    let name = label.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_");
    must(
        fs::write(dir.join(format!("{name}.ppm")), bytes),
        "the frame is written",
    );
}

// ---- synthetic maps ----------------------------------------------------

/// A square map of `cells` by `cells` over `extent` world units.
fn map_of(cells: u32, extent: f32, scale: f32, sample: impl Fn(u32, u32) -> i16) -> Map {
    let mut samples = Vec::new();
    for j in 0..=cells {
        for i in 0..=cells {
            samples.push(sample(i, j));
        }
    }
    Map {
        width: extent,
        height: extent,
        version: 60,
        preview: Vec::new(),
        heightmap: Heightmap {
            width: cells,
            height: cells,
            scale,
            samples,
        },
        strata: Vec::new(),
        water: None,
        terrain_program: String::new(),
        low_mask: Vec::new(),
        high_mask: Vec::new(),
    }
}

fn with_water(mut map: Map, elevation: f32) -> Map {
    map.water = Some(Water {
        elevation,
        deep: elevation - 2.0,
        abyss: elevation - 4.0,
    });
    map
}

fn mesh_of(map: &Map) -> TerrainMesh {
    must(TerrainMesh::build(map), "the synthetic map builds")
}

fn scene(renderer: &mut Renderer, map: &Map, with_plane: bool) -> TerrainMesh {
    let mesh = mesh_of(map);
    let plane = if with_plane {
        WaterPlane::from_map(map)
    } else {
        None
    };
    must(renderer.upload(&mesh, plane.as_ref()), "the mesh uploads");
    mesh
}

// ---- projecting by the camera's own matrix, in f64 ---------------------

type Matrix = [[f32; 4]; 4];

/// Normalized device x and y of a world point: the matrix times the column
/// vector, `m[c][r]` being row `r` of column `c`.
fn project(matrix: &Matrix, point: [f64; 3]) -> [f64; 2] {
    let row = |r: usize| {
        f64::from(matrix[0][r]) * point[0]
            + f64::from(matrix[1][r]) * point[1]
            + f64::from(matrix[2][r]) * point[2]
            + f64::from(matrix[3][r])
    };
    [row(0) / row(3), row(1) / row(3)]
}

/// The normalized device position of the centre of pixel `(x, y)`.
fn centre_ndc(x: u32, y: u32, (width, height): (u32, u32)) -> [f64; 2] {
    [
        (f64::from(x) + 0.5) / f64::from(width) * 2.0 - 1.0,
        1.0 - (f64::from(y) + 0.5) / f64::from(height) * 2.0,
    ]
}

/// The pixel a world point falls in.
fn pixel_of(matrix: &Matrix, point: [f64; 3], (width, height): (u32, u32)) -> (u32, u32) {
    let [nx, ny] = project(matrix, point);
    (
        pixel_index(f64::midpoint(nx, 1.0) * f64::from(width), width),
        pixel_index(f64::midpoint(1.0, -ny) * f64::from(height), height),
    )
}

/// The `(x, z)` of the point of the surface `y = surface(x, z)` that the
/// centre of pixel `(px, py)` sees, found by Newton's method from `guess`
/// with a finite-difference Jacobian.
fn surface_under(
    matrix: &Matrix,
    target: [f64; 2],
    surface: &dyn Fn(f64, f64) -> f64,
    guess: (f64, f64),
) -> (f64, f64) {
    let miss = |at: (f64, f64)| {
        let ndc = project(matrix, [at.0, surface(at.0, at.1), at.1]);
        [ndc[0] - target[0], ndc[1] - target[1]]
    };
    let mut at = guess;
    let step = 1e-3;
    for _ in 0..8 {
        let f0 = miss(at);
        let (fx, fz) = (miss((at.0 + step, at.1)), miss((at.0, at.1 + step)));
        let (j00, j01) = ((fx[0] - f0[0]) / step, (fz[0] - f0[0]) / step);
        let (j10, j11) = ((fx[1] - f0[1]) / step, (fz[1] - f0[1]) / step);
        let det = j00 * j11 - j01 * j10;
        at.0 -= (f0[0] * j11 - j01 * f0[1]) / det;
        at.1 -= (j00 * f0[1] - j10 * f0[0]) / det;
    }
    at
}

/// The pixel a point on the surface at fractions `(u, v)` of the extent
/// falls in, and the colour the pure shading function gives the surface
/// point that pixel's centre sees: the normalized height from the mesh's
/// range, the normal from the mesh (exact on a plane).
fn expected_on_plane(
    mesh: &TerrainMesh,
    matrix: &Matrix,
    size: (u32, u32),
    surface: &dyn Fn(f64, f64) -> f64,
    (across, down): (f64, f64),
) -> ((u32, u32), [f32; 3], f32) {
    let nominal = (
        across * f64::from(mesh.width),
        down * f64::from(mesh.height),
    );
    let at = pixel_of(
        matrix,
        [nominal.0, surface(nominal.0, nominal.1), nominal.1],
        size,
    );
    let (x, z) = surface_under(matrix, centre_ndc(at.0, at.1, size), surface, nominal);
    #[expect(
        clippy::cast_possible_truncation,
        reason = "the shading function takes f32"
    )]
    let elevation = surface(x, z) as f32;
    let height = normalize_height(elevation, mesh.lowest, mesh.highest);
    let normal = mesh.normals[mesh.normals.len() / 2];
    (at, shade(height, normal), height)
}

// ---- REN-019 -----------------------------------------------------------

/// A plane rising east: 0.5 world units per unit of x.
fn east_ramp() -> Map {
    map_of(8, 64.0, 1.0, |i, _| 4 * i16::try_from(i).unwrap_or(0))
}

#[test]
fn conformance_gpu_one_draw_function_fills_views_of_any_size() {
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let mesh = scene(&mut renderer, &east_ramp(), false);
    for size in [(96, 72), (200, 120)] {
        let aspect = f32::from(u16::try_from(size.0).unwrap_or(1))
            / f32::from(u16::try_from(size.1).unwrap_or(1));
        let camera = must(Camera::for_mesh(&mesh, aspect), "the camera builds");
        let frame = draw_frame(
            &mut renderer,
            &camera,
            size,
            &format!("one-draw-{}x{}", size.0, size.1),
        );
        assert!(
            frame.is_terrain(size.0 / 2, size.1 / 2),
            "the centre of the {size:?} view is terrain, not {:?}",
            frame.at(size.0 / 2, size.1 / 2)
        );
        let terrain = frame.count(Frame::is_terrain);
        let all = to_usize(size.0 * size.1);
        assert!(
            terrain * 4 > all,
            "terrain covers {terrain} of {all} pixels of the {size:?} view"
        );
    }
}

// ---- REN-020 -----------------------------------------------------------

#[test]
fn conformance_gpu_empty_margins_hold_the_clear_colour() {
    assert_eq!(CLEAR_COLOR, [0.01, 0.01, 0.02]);
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let mesh = scene(&mut renderer, &east_ramp(), false);
    let size = (200, 100);
    let camera = must(Camera::for_mesh(&mesh, 2.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, size, "clear-margins");
    assert!(
        frame.is_terrain(100, 50),
        "the centre is terrain, not {:?}",
        frame.at(100, 50)
    );
    let want = expected(CLEAR_COLOR, frame.format);
    for (x, y) in [(0, 0), (0, 99), (199, 0), (199, 99), (5, 50), (194, 50)] {
        assert!(
            near(frame.at(x, y), want),
            "pixel ({x}, {y}) of the square map's margin is {:?}, want {want:?}",
            frame.at(x, y)
        );
    }
}

// ---- REN-021 -----------------------------------------------------------

/// A plane: its map, its height as a function of the world position, and
/// the sampled fractions of the extent.
struct Plane {
    name: &'static str,
    map: Map,
    surface: fn(f64, f64) -> f64,
}

fn planes() -> Vec<Plane> {
    let at = |n: u32| i16::try_from(n).unwrap_or(0);
    vec![
        Plane {
            name: "east",
            map: map_of(8, 64.0, 1.0, |i, _| 4 * at(i)),
            surface: |x, _| 0.5 * x,
        },
        Plane {
            name: "south",
            map: map_of(8, 64.0, 1.0, |_, j| 4 * at(j)),
            surface: |_, z| 0.5 * z,
        },
        Plane {
            name: "diagonal",
            map: map_of(8, 64.0, 1.0, |i, j| 2 * (at(i) + at(j))),
            surface: |x, z| 0.25 * (x + z),
        },
        Plane {
            name: "flat",
            map: map_of(8, 64.0, 1.0, |_, _| 7),
            surface: |_, _| 7.0,
        },
    ]
}

const FRACTIONS: [f64; 5] = [0.08, 0.25, 0.5, 0.75, 0.92];

#[test]
fn conformance_gpu_terrain_pixels_match_the_shading_function() {
    for format in [
        TextureFormat::Rgba8UnormSrgb,
        TextureFormat::Bgra8UnormSrgb,
        TextureFormat::Rgba8Unorm,
    ] {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        for plane in planes() {
            let mesh = scene(&mut renderer, &plane.map, false);
            let size = (192, 192);
            let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
            let label = format!("shading-{format:?}-{}", plane.name);
            let frame = draw_frame(&mut renderer, &camera, size, &label);
            let matrix = camera.view_projection();
            let mut heights = Vec::new();
            for u in FRACTIONS {
                for v in [0.08, 0.5, 0.92] {
                    let ((x, y), color, height) =
                        expected_on_plane(&mesh, &matrix, size, &plane.surface, (u, v));
                    heights.push(height);
                    assert!(
                        frame.is_terrain(x, y),
                        "{label}: ({x}, {y}) is terrain, not {:?}",
                        frame.at(x, y)
                    );
                    let want = expected(color, format);
                    assert!(
                        near(frame.at(x, y), want),
                        "{label}: ({x}, {y}) at height {height} is {:?}, want {want:?}",
                        frame.at(x, y)
                    );
                }
            }
            if plane.name != "flat" {
                let (lo, hi) = heights
                    .iter()
                    .fold((f32::MAX, f32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
                assert!(
                    lo < 0.2 && hi > 0.8,
                    "{label}: samples span heights {lo} to {hi}, short of the ramp's ends"
                );
            }
        }
    }
}

// ---- REN-022 -----------------------------------------------------------

#[test]
fn conformance_gpu_water_hides_only_terrain_below_its_surface() {
    assert_eq!(WATER_COLOR, [0.04, 0.22, 0.45]);
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    // Elevation equals x, so the plane at 32 covers the western half.
    let map = with_water(
        map_of(8, 64.0, 1.0, |i, _| 8 * i16::try_from(i).unwrap_or(0)),
        32.0,
    );
    let mesh = scene(&mut renderer, &map, true);
    let size = (192, 192);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, size, "water-depth");
    let matrix = camera.view_projection();

    let water_want = expected(WATER_COLOR, format);
    for u in [0.1, 0.25, 0.4] {
        let (x, y) = pixel_of(&matrix, [u * 64.0, 32.0, 32.0], size);
        let pixel = frame.at(x, y);
        assert!(
            near(pixel, water_want),
            "terrain below the surface at ({x}, {y}) shows {pixel:?}, want water {water_want:?}"
        );
        assert!(
            pixel[2] > pixel[0] && pixel[2] > pixel[1],
            "the water's blue exceeds its red and green: {pixel:?}"
        );
    }
    for u in [0.6, 0.75, 0.9] {
        let ((x, y), color, _) = expected_on_plane(&mesh, &matrix, size, &|x, _| x, (u, 0.5));
        let pixel = frame.at(x, y);
        assert!(
            frame.is_terrain(x, y),
            "terrain above the surface at ({x}, {y}) shows {pixel:?}"
        );
        assert!(
            near(pixel, expected(color, format)),
            "terrain above the surface at ({x}, {y}) is {pixel:?}, want its own colour"
        );
        assert!(
            !(pixel[2] > pixel[0] && pixel[2] > pixel[1]),
            "a terrain colour is not told by blue exceeding red and green: {pixel:?}"
        );
    }
}

// ---- REN-023 -----------------------------------------------------------

/// Higher to the east, with a high shelf along the north edge (rows 0 and
/// 1): elevation sample times 0.005, so that the shelf, 2 world units, stands
/// below the eye at the near end, which keeps a world unit over the ground
/// near it and is 3.92421 sin(40 degrees) above the ground under its target.
/// The rise to the east is steep and sits between columns 4 and 5, so that
/// at the near end, where the frame spans 5 world units about a target in the
/// middle of the rise, the ground still differs from west to east.
fn shelf_map() -> Map {
    map_of(8, 64.0, 0.005, |i, j| match (j, i) {
        (0 | 1, _) => 400,
        (_, 0..=4) => 0,
        _ => 400,
    })
}

#[test]
fn conformance_gpu_north_is_up_and_east_is_right_at_both_zoom_ends() {
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let mesh = scene(&mut renderer, &shelf_map(), false);
    let size = (160, 160);
    let far = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let mut near_end = far;
    near_end.zoom(&mesh, -1000.0, ZoomSpeed::Normal);
    // The near end is 3.92421 world units: at a farther end this fixture
    // would pass too, so the end is asserted before any pixel is read.
    assert!(
        (near_end.distance() - 3.924_21).abs() <= 1e-5,
        "the near end is 3.92421 world units, not {}",
        near_end.distance()
    );
    // Ten units north puts the centre row on the rise and the top of the
    // frame on the shelf's foot.
    near_end.pan(&mesh, 4.0, -10.0);
    for (name, camera) in [("far", far), ("near", near_end)] {
        let frame = draw_frame(&mut renderer, &camera, size, &format!("orientation-{name}"));
        let column = frame.column_span(80);
        assert!(column.is_some(), "{name}: the centre column holds terrain");
        let (top, bottom) = column.unwrap_or((0, 0));
        let (north, south) = (frame.at(80, top + 2), frame.at(80, bottom - 2));
        assert!(
            luminance(north) > luminance(south) + 60,
            "{name}: the shelf is at the top: row {} reads {north:?}, row {} reads {south:?}",
            top + 2,
            bottom - 2
        );
        let row = frame.row_span(80);
        assert!(row.is_some(), "{name}: the centre row holds terrain");
        let (left, right) = row.unwrap_or((0, 0));
        let span = right - left;
        let west = frame.at(left + span * 15 / 100, 80);
        let east = frame.at(right - span * 15 / 100, 80);
        assert!(
            luminance(east) > luminance(west) + 40,
            "{name}: the higher ground is at the right: west reads {west:?}, east reads {east:?}"
        );
    }
}

// ---- REN-142, REN-143, REN-144 ----------------------------------------

/// At the near end over flat ground the frame holds ground from its top row
/// to its bottom row. The map ends 64 world units north of the target, and
/// the camera that stands 3.92421 world units from the target, 2.52 over the
/// ground, sees about 19 units north at the top of its frame, so the whole
/// top row is ground.
#[test]
fn conformance_gpu_near_end_over_ground_draws_ground_from_top_row_to_bottom() {
    let map = map_of(8, 128.0, 1.0, |i, j| if (i, j) == (0, 0) { 20 } else { 2 });
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let mesh = scene(&mut renderer, &map, false);
        let mut camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
        camera.zoom(&mesh, -1000.0, ZoomSpeed::Normal);
        assert!(
            (camera.distance() - 3.924_21).abs() <= 1e-5,
            "the near end is 3.92421 world units, not {}",
            camera.distance()
        );
        let frame = draw_frame(&mut renderer, &camera, (96, 96), "near-ground");
        for (x, y) in [
            (0, 0),
            (48, 0),
            (95, 0),
            (10, 5),
            (85, 5),
            (0, 50),
            (95, 50),
            (48, 48),
            (0, 95),
            (48, 95),
            (95, 95),
        ] {
            assert!(
                frame.is_terrain(x, y),
                "{format:?}: pixel ({x}, {y}) reads {:?}, not ground",
                frame.at(x, y)
            );
        }
    }
}

// ---- REN-024 to REN-027 ------------------------------------------------

#[test]
fn render_grid_fit_is_a_pure_function_of_cells_and_limits() {
    assert!(grid_fits(2048, 2048, DEFAULT_MAX_BUFFER).is_ok());
    assert!(matches!(
        grid_fits(4096, 4096, DEFAULT_MAX_BUFFER),
        Err(Error::GridTooLarge {
            columns: 4096,
            rows: 4096,
            buffer: "vertex",
            limit: DEFAULT_MAX_BUFFER,
            ..
        })
    ));
    // One cell: four vertices of 24 bytes, six indices of 4.
    assert!(grid_fits(1, 1, 96).is_ok());
    assert!(matches!(
        grid_fits(1, 1, 95),
        Err(Error::GridTooLarge { bytes: 96, .. })
    ));
    assert!(grid_fits(1, 1, u64::MAX).is_ok());
    assert!(
        grid_fits(u32::MAX, u32::MAX, u64::MAX).is_err(),
        "the byte count is computed without overflow"
    );
}

#[test]
fn conformance_gpu_upload_refuses_a_grid_over_the_device_limit() {
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let limit = renderer.device().limits().max_buffer_size;
    assert!(
        limit <= DEFAULT_MAX_BUFFER,
        "the device is requested with the default limit, not the adapter's {limit}"
    );
    let mut mesh = mesh_of(&east_ramp());
    mesh.columns = 4096;
    mesh.rows = 4096;
    let refused = renderer.upload(&mesh, None);
    assert!(
        matches!(refused, Err(Error::GridTooLarge { columns: 4096, .. })),
        "a 4096-cell grid is refused before any buffer exists: {refused:?}"
    );
    let mut small = mesh_of(&east_ramp());
    small.positions.truncate(10);
    let inconsistent = renderer.upload(&small, None);
    assert!(
        matches!(inconsistent, Err(Error::InconsistentMesh)),
        "buffers that do not match the cell counts are refused: {inconsistent:?}"
    );
    let mut both_short = mesh_of(&east_ramp());
    both_short.positions.pop();
    both_short.normals.pop();
    let inconsistent = renderer.upload(&both_short, None);
    assert!(
        matches!(inconsistent, Err(Error::InconsistentMesh)),
        "positions and normals of equal length, one vertex short, are refused: {inconsistent:?}"
    );
}

#[test]
fn render_missing_adapter_is_an_error_value() {
    let made = Renderer::with_backends(Backends::empty(), TextureFormat::Rgba8UnormSrgb);
    assert!(
        matches!(made, Err(Error::NoAdapter { .. })),
        "an empty set of backends has no adapter: {:?}",
        made.as_ref().err()
    );
    let text = made
        .err()
        .map(|error| error.to_string())
        .unwrap_or_default();
    assert!(
        text.contains("adapter"),
        "the error names what failed: {text}"
    );
}

#[test]
fn conformance_gpu_misuse_is_an_error_value() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let mesh = mesh_of(&east_ramp());
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let texture = renderer.device().create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    let before = renderer.draw(&camera, &view, (4, 4));
    assert!(
        matches!(before, Err(Error::NothingUploaded)),
        "a draw before any upload is refused: {before:?}"
    );
    must(renderer.upload(&mesh, None), "the mesh uploads");
    must(
        renderer.draw(&camera, &view, (4, 4)),
        "a well-formed draw succeeds",
    );
    for size in [(0, 4), (4, 0), (0, 0)] {
        let zero = renderer.draw(&camera, &view, size);
        assert!(
            matches!(zero, Err(Error::ZeroTarget { .. })),
            "a target of {size:?} is refused: {zero:?}"
        );
    }
}

/// Calls made inside the renderer's error scopes come back as values, and
/// the renderer draws afterwards.
#[test]
fn conformance_gpu_guarded_calls_return_errors_as_values() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let ran = std::cell::Cell::new(false);
    let valid = renderer.guarded("a valid call", || {
        ran.set(true);
        7_u32
    });
    assert!(ran.get(), "the caller's calls are run");
    assert_eq!(valid, Ok(7), "a call that raises nothing returns its value");

    let device = renderer.device().clone();
    let invalid = renderer.guarded("a zero-width texture", || {
        let _ = device.create_texture(&TextureDescriptor {
            label: None,
            size: Extent3d {
                width: 0,
                height: 4,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
    });
    assert!(
        matches!(
            &invalid,
            Err(Error::Gpu {
                during: "a zero-width texture",
                ..
            })
        ),
        "an invalid call is an error value: {invalid:?}"
    );

    let mesh = mesh_of(&east_ramp());
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    must(renderer.upload(&mesh, None), "the mesh uploads");
    let texture = device.create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    must(
        renderer.draw(&camera, &view, (4, 4)),
        "the renderer still draws after a captured error",
    );
}

// ---- REN-028 -----------------------------------------------------------

#[test]
fn render_gpu_gate_decides_over_four_cases() {
    assert_eq!(gpu_gate(true, false), GpuGate::Run);
    assert_eq!(gpu_gate(true, true), GpuGate::Run);
    let skip = gpu_gate(false, false);
    let required = gpu_gate(false, true);
    assert!(
        matches!(&skip, GpuGate::Skip(reason) if reason.contains("adapter")),
        "no adapter and none required skips with a reason naming the adapter: {skip:?}"
    );
    assert!(
        matches!(&required, GpuGate::Fail(reason) if reason.contains("adapter")),
        "no adapter with SUPERCOM_REQUIRE_GPU=1 fails: {required:?}"
    );
    assert!(
        matches!((&skip, &required), (GpuGate::Skip(a), GpuGate::Fail(b)) if a == b),
        "both outcomes carry one reason"
    );
}

// ---- REN-029 -----------------------------------------------------------

/// Parses and validates the shader without an adapter, then checks the
/// uniform struct's layout against the 20 floats the renderer writes.
fn check_shader_with_naga(source: &str) {
    use supercom_render::wgpu::naga::{
        ScalarKind, ShaderStage, TypeInner, VectorSize,
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let module = must(wgsl::parse_str(source), "naga parses the shader");
    must(
        Validator::new(ValidationFlags::all(), Capabilities::default()).validate(&module),
        "naga validates the shader",
    );
    let stages = |wanted: ShaderStage| {
        module
            .entry_points
            .iter()
            .filter(|entry| entry.stage == wanted)
            .count()
    };
    assert_eq!(module.entry_points.len(), 4, "four entry points");
    assert_eq!(stages(ShaderStage::Vertex), 2, "two vertex entry points");
    assert_eq!(
        stages(ShaderStage::Fragment),
        2,
        "two fragment entry points"
    );

    let frame = module
        .types
        .iter()
        .find(|(_, ty)| ty.name.as_deref() == Some("Frame"))
        .map(|(_, ty)| &ty.inner);
    let Some(TypeInner::Struct { members, span }) = frame else {
        fail(&format!(
            "the shader declares a struct Frame, found {frame:?}"
        ));
    };
    assert_eq!(*span, 80, "Frame spans 64 bytes of matrix and 16 of vector");
    assert_eq!(members.len(), 2, "Frame has two members");
    let member = |k: usize| {
        let inner = &module.types[members[k].ty].inner;
        (members[k].name.as_deref(), members[k].offset, inner)
    };
    let (name, offset, inner) = member(0);
    assert_eq!((name, offset), (Some("view_projection"), 0));
    assert!(
        matches!(
            inner,
            TypeInner::Matrix { columns: VectorSize::Quad, rows: VectorSize::Quad, scalar }
                if scalar.kind == ScalarKind::Float && scalar.width == 4
        ),
        "view_projection is a 4 by 4 matrix of f32, not {inner:?}"
    );
    let (name, offset, inner) = member(1);
    assert_eq!((name, offset), (Some("range"), 64));
    assert!(
        matches!(
            inner,
            TypeInner::Vector { size: VectorSize::Quad, scalar }
                if scalar.kind == ScalarKind::Float && scalar.width == 4
        ),
        "range is a 4-vector of f32, not {inner:?}"
    );
}

#[test]
fn render_shader_source_is_assembled_from_the_rust_constants() {
    let source = shader_source();
    check_shader_with_naga(&source);
    for entry in ["vs_terrain", "fs_terrain", "vs_water", "fs_water"] {
        assert!(source.contains(entry), "the source has {entry}");
    }
    let numbers = LIGHT_DIRECTION
        .iter()
        .chain(RAMP.iter().flatten())
        .chain([&AMBIENT]);
    for number in numbers {
        assert!(
            source.contains(&format!("{number:?}")),
            "the source writes {number:?} from the Rust constant"
        );
    }
}

// ---- REN-030, REN-031 --------------------------------------------------

/// Reads the one `.scmap` file of an installed map folder.
fn load(fa: &Path, folder: &str) -> Map {
    let dir = fa.join("maps").join(folder);
    let entries = must(fs::read_dir(&dir), "the map folder lists");
    let file = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| path.extension().is_some_and(|ext| ext == "scmap"));
    let bytes = must(
        fs::read(file.unwrap_or_else(|| dir.join("missing.scmap"))),
        "the map file reads",
    );
    must(Map::parse(&bytes), "the installed map parses")
}

#[test]
fn conformance_gpu_installed_dry_map_shows_only_terrain() {
    let Some(fa) = supercom_testkit::require_game() else {
        return;
    };
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let map = load(&fa, "SCMP_012");
    let mesh = scene(&mut renderer, &map, true);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, (512, 512), "SCMP_012");
    let (lo, hi) = (512 / 10, 512 * 9 / 10);
    for y in lo..hi {
        for x in lo..hi {
            assert!(
                frame.is_terrain(x, y),
                "({x}, {y}) of the central region is {:?}, neither clear nor water",
                frame.at(x, y)
            );
        }
    }
    assert_eq!(
        frame.count(Frame::is_water),
        0,
        "a map without water shows none"
    );
}

#[test]
fn conformance_gpu_installed_wet_map_shows_its_water_share() {
    let Some(fa) = supercom_testkit::require_game() else {
        return;
    };
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let map = load(&fa, "SCMP_016");
    let mesh = scene(&mut renderer, &map, true);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, (512, 512), "SCMP_016");
    let covered = frame.count(|f, x, y| !f.is_clear(x, y));
    let water = frame.count(Frame::is_water);
    assert!(covered > 0, "the map covers part of the frame");
    #[expect(
        clippy::cast_precision_loss,
        reason = "pixel counts are at most 262,144, exact in f64"
    )]
    let share = water as f64 / covered as f64;
    assert!(
        (share - 0.095).abs() <= 0.03,
        "water covers {share} of the {covered} map pixels; the heightmap puts 0.095 of its samples at or below the surface"
    );
}

// ---- sentences of REN-021, REN-028, and REN-029 pinned further --------

/// Pins REN-021's sentence that a pixel holds the shading function's colour
/// where the direct term is clamped at zero: a plane steep enough that its
/// normal faces away from the light shows the ramp colour times the ambient
/// share alone.
#[test]
fn conformance_gpu_surface_facing_away_from_the_light_is_ambient_only() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let at = |n: u32| i16::try_from(n).unwrap_or(0);
    // Falls 1.25 world units per unit toward the south-east, away from the
    // light, which comes from the north-west.
    let map = map_of(8, 64.0, 1.0, |i, j| 10 * (16 - at(i) - at(j)));
    let mesh = scene(&mut renderer, &map, false);
    let normal = mesh.normals[mesh.normals.len() / 2];
    let facing: f32 = normal.iter().zip(LIGHT_DIRECTION).map(|(n, l)| n * l).sum();
    assert!(
        facing < 0.0,
        "the plane faces away from the light: {facing}"
    );
    let size = (192, 192);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, size, "ambient-only");
    let matrix = camera.view_projection();
    let surface = |x: f64, z: f64| 160.0 - 1.25 * (x + z);
    for across in FRACTIONS {
        for down in [0.08, 0.5, 0.92] {
            let ((x, y), color, height) =
                expected_on_plane(&mesh, &matrix, size, &surface, (across, down));
            assert!(
                frame.is_terrain(x, y),
                "({x}, {y}) is terrain, not {:?}",
                frame.at(x, y)
            );
            let want = expected(color, format);
            assert!(
                near(frame.at(x, y), want),
                "({x}, {y}) at height {height} is {:?}, want ambient only {want:?}",
                frame.at(x, y)
            );
        }
    }
}

/// The mesh's own surface at a world position: the elevation and the
/// vertex normals interpolated inside the triangle that holds it, the
/// smallest barycentric weight, and whether the triangle's normals differ.
struct MeshPoint {
    elevation: f64,
    normal: [f64; 3],
    min_weight: f64,
    creased: bool,
}

fn mesh_point(mesh: &TerrainMesh, east: f64, south: f64) -> MeshPoint {
    let (fx, fz) = (
        east / (f64::from(mesh.width) / f64::from(mesh.columns)),
        south / (f64::from(mesh.height) / f64::from(mesh.rows)),
    );
    let (column, row) = (pixel_index(fx, mesh.columns), pixel_index(fz, mesh.rows));
    let (across, down) = (fx - f64::from(column), fz - f64::from(row));
    let north_west = to_usize(row * (mesh.columns + 1) + column);
    let north_east = north_west + 1;
    let south_west = north_west + to_usize(mesh.columns + 1);
    let south_east = south_west + 1;
    // The cell splits from its north-east vertex to its south-west one.
    let corners = if across + down <= 1.0 {
        [
            (north_west, 1.0 - across - down),
            (north_east, across),
            (south_west, down),
        ]
    } else {
        [
            (north_east, 1.0 - down),
            (south_west, 1.0 - across),
            (south_east, across + down - 1.0),
        ]
    };
    let mut elevation = 0.0;
    let mut normal = [0.0; 3];
    for (vertex, weight) in corners {
        elevation += weight * f64::from(mesh.positions[vertex][1]);
        for (sum, component) in normal.iter_mut().zip(mesh.normals[vertex]) {
            *sum += weight * f64::from(component);
        }
    }
    let first = mesh.normals[corners[0].0];
    let creased = corners.iter().any(|&(vertex, _)| {
        mesh.normals[vertex]
            .iter()
            .zip(first)
            .any(|(p, q)| (p - q).abs() > 1e-4)
    });
    MeshPoint {
        elevation,
        normal,
        min_weight: corners.iter().map(|c| c.1).fold(f64::MAX, f64::min),
        creased,
    }
}

#[expect(
    clippy::cast_possible_truncation,
    reason = "the shading function takes f32"
)]
fn as_f32(v: [f64; 3]) -> [f32; 3] {
    v.map(|c| c as f32)
}

/// Pins REN-021's words "the interpolated normal renormalized": on a tent
/// with a crease, neighbouring vertices carry different normals, and the
/// pixels inside such triangles hold the shading function's colour for the
/// interpolated normal scaled back to unit length.
#[test]
fn conformance_gpu_interpolated_normal_is_renormalized() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let map = map_of(8, 64.0, 1.0, |i, _| {
        8 * i16::try_from(i.min(8 - i)).unwrap_or(0)
    });
    let mesh = scene(&mut renderer, &map, false);
    let size = (192, 192);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let frame = draw_frame(&mut renderer, &camera, size, "renormalized-normal");
    let matrix = camera.view_projection();
    let surface = |x: f64, z: f64| mesh_point(&mesh, x, z).elevation;
    let mut largest_gap = 0.0_f64;
    let mut checked = 0;
    for x in [26.0, 28.0, 30.0, 34.0, 36.0, 38.0] {
        for z in [12.0, 28.0, 44.0] {
            let nominal = [x, surface(x, z), z];
            let (px, py) = pixel_of(&matrix, nominal, size);
            let (sx, sz) = surface_under(&matrix, centre_ndc(px, py, size), &surface, (x, z));
            let point = mesh_point(&mesh, sx, sz);
            if !point.creased || point.min_weight < 0.1 {
                continue;
            }
            checked += 1;
            #[expect(
                clippy::cast_possible_truncation,
                reason = "the shading function takes f32"
            )]
            let height = normalize_height(point.elevation as f32, mesh.lowest, mesh.highest);
            let length = point.normal.iter().map(|c| c * c).sum::<f64>().sqrt();
            let unit = point.normal.map(|c| c / length);
            let want = expected(shade(height, as_f32(unit)), format);
            let raw = expected(shade(height, as_f32(point.normal)), format);
            largest_gap = largest_gap.max(
                want.iter()
                    .zip(raw)
                    .map(|(w, r)| (w - r).abs())
                    .fold(0.0, f64::max),
            );
            assert!(
                frame.is_terrain(px, py),
                "({px}, {py}) is terrain, not {:?}",
                frame.at(px, py)
            );
            assert!(
                near(frame.at(px, py), want),
                "({px}, {py}) is {:?}, want {want:?} for the renormalized normal",
                frame.at(px, py)
            );
        }
    }
    assert!(
        checked >= 6,
        "{checked} pixels lie inside creased triangles"
    );
    assert!(
        largest_gap > TOLERANCE,
        "without renormalizing the expectation moves only {largest_gap}, so the test could not tell"
    );
}

/// Pins REN-029: the source holds each constant as a whole declaration, so
/// a number that only begins with the Rust constant's text does not pass.
#[test]
fn render_shader_source_holds_each_constant_as_a_whole_token() {
    let source = shader_source();
    let vec3 = |v: [f32; 3]| format!("vec3<f32>({:?}, {:?}, {:?})", v[0], v[1], v[2]);
    let declarations = [
        format!("const AMBIENT: f32 = {AMBIENT:?};"),
        format!("const LIGHT: vec3<f32> = {};", vec3(LIGHT_DIRECTION)),
        format!("const STOP_0: vec3<f32> = {};", vec3(RAMP[0])),
        format!("const STOP_1: vec3<f32> = {};", vec3(RAMP[1])),
        format!("const STOP_2: vec3<f32> = {};", vec3(RAMP[2])),
        format!("const WATER: vec3<f32> = {};", vec3(WATER_COLOR)),
    ];
    for declaration in declarations {
        assert!(
            source.contains(&declaration),
            "the source lacks `{declaration}`"
        );
    }
}

/// Pins REN-028's words "the same reason": with no adapter, skipping and
/// failing carry one reason, and it names the flag that makes the difference.
#[test]
fn render_gpu_gate_reasons_agree_and_name_the_flag() {
    let (GpuGate::Skip(skip), GpuGate::Fail(required)) =
        (gpu_gate(false, false), gpu_gate(false, true))
    else {
        fail("no adapter skips unless required, then fails");
    };
    assert_eq!(skip, required, "both outcomes carry one reason");
    assert!(
        skip.contains("SUPERCOM_REQUIRE_GPU=1"),
        "the reason names the flag: {skip}"
    );
}

/// Pins the record's "Errors are values" entry and the errors `draw`
/// documents: a size that does not match the view is a validation error
/// wgpu reports, captured by the frame's error scope and returned as a
/// value, and the renderer draws correctly afterwards.
#[test]
fn conformance_gpu_mismatched_target_size_is_an_error_value() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let mesh = scene(&mut renderer, &east_ramp(), false);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let texture = renderer.device().create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    let mismatched = renderer.draw(&camera, &view, (8, 8));
    assert!(
        matches!(
            mismatched,
            Err(Error::Gpu {
                during: "frame submission",
                ..
            })
        ),
        "a 4 by 4 view drawn as 8 by 8 is a captured validation error: {mismatched:?}"
    );
    let after = renderer.draw(&camera, &view, (4, 4));
    assert!(after.is_ok(), "a correct draw follows: {after:?}");
}

/// Pins REN-025's sentence that a mesh whose buffers do not match its cell
/// counts is refused: one normal too few, and one cell's indices too few.
#[test]
fn conformance_gpu_upload_refuses_mismatched_normals_and_indices() {
    let Some(mut renderer) = gpu(TextureFormat::Rgba8UnormSrgb) else {
        return;
    };
    let mut short_normals = mesh_of(&east_ramp());
    short_normals.normals.pop();
    let refused = renderer.upload(&short_normals, None);
    assert!(
        matches!(refused, Err(Error::InconsistentMesh)),
        "a mesh with one normal too few is refused: {refused:?}"
    );
    let mut short_indices = mesh_of(&east_ramp());
    short_indices
        .indices
        .truncate(short_indices.indices.len() - 6);
    let refused = renderer.upload(&short_indices, None);
    assert!(
        matches!(refused, Err(Error::InconsistentMesh)),
        "a mesh with one cell's indices missing is refused: {refused:?}"
    );
}

// ---- models and instances ----------------------------------------------

const SRGB: TextureFormat = TextureFormat::Rgba8UnormSrgb;
const SIZE: (u32, u32) = (160, 160);

/// The linear colour of flat ground seen from above: the ramp's first stop
/// (0.18, 0.30, 0.12) at normalized height 0, times the light's share for a
/// normal straight up, 0.3 + 0.7 * 0.8 = 0.86.
const GROUND: [f32; 3] = [0.1548, 0.258, 0.1032];

/// The share of a colour a surface facing straight up keeps: 0.86.
const UP: f32 = 0.86;

const MAGENTA: [f32; 3] = [1.0, 0.0, 1.0];

/// Flat ground at elevation 0 over 64 world units: its colour is `GROUND`
/// everywhere, and the strategic camera sees it from straight above with
/// the map's centre at the frame's centre.
fn ground() -> Map {
    map_of(8, 64.0, 1.0, |_, _| 0)
}

/// A square of side `2 * half` in the xz plane at y = 0, counter-clockwise
/// seen from above, so it faces up.
fn square(half: f32) -> Model {
    Model {
        coordinates: Vec::new(),
        positions: vec![
            [-half, 0.0, -half],
            [-half, 0.0, half],
            [half, 0.0, -half],
            [half, 0.0, half],
        ],
        normals: vec![[0.0, 1.0, 0.0]; 4],
        indices: vec![0, 1, 2, 2, 1, 3],
    }
}

/// The same square wound clockwise seen from above, so it faces down.
fn down_square(half: f32) -> Model {
    Model {
        indices: vec![0, 2, 1, 2, 3, 1],
        ..square(half)
    }
}

/// An instance at `position` with no turn and no scale.
fn at(model: usize, position: [f32; 3], color: [f32; 3], style: Style) -> Instance {
    Instance {
        model,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [position[0], position[1], position[2], 1.0],
        ],
        color,
        style,
        dimming: 1.0,
    }
}

/// Uploads the flat ground and returns the camera at its strategic view.
fn ground_scene(renderer: &mut Renderer) -> Camera {
    let mesh = scene(renderer, &ground(), false);
    must(Camera::for_mesh(&mesh, 1.0), "the camera builds")
}

/// The pixel of `frame` that the world point `point` projects to.
fn probe(frame: &Frame, camera: &Camera, point: [f32; 3]) -> Rgb {
    let (x, y) = pixel_of(
        &camera.view_projection(),
        point.map(f64::from),
        (frame.width, frame.height),
    );
    frame.at(x, y)
}

/// Whether `pixel` is the linear colour `want`, encoded for `SRGB`.
fn is(pixel: Rgb, want: [f32; 3]) -> bool {
    near(pixel, expected(want, SRGB))
}

fn scaled(color: [f32; 3], share: f32) -> [f32; 3] {
    color.map(|c| c * share)
}

// REN-044
#[test]
fn conformance_gpu_model_upload_replaces_the_set_and_a_refusal_changes_nothing() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = ground_scene(&mut renderer);
    must(
        renderer.upload_models(&[square(3.0)]),
        "a well-formed set uploads",
    );
    let centre = [32.0, 1.0, 32.0];
    must(
        renderer.set_instances(&[at(0, centre, MAGENTA, Style::Flat)]),
        "the instance names the model",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "models-set");
    assert!(
        is(probe(&frame, &camera, centre), MAGENTA),
        "the instance is drawn: {:?}",
        probe(&frame, &camera, centre)
    );

    // Each refusal names its model and leaves the set and the list as they
    // were, so the same frame follows.
    let mut unequal = square(3.0);
    unequal.normals.pop();
    let mut ragged = square(3.0);
    ragged.indices.pop();
    let mut wild = square(3.0);
    wild.indices[5] = 4;
    let mut nan = square(3.0);
    nan.positions[2][0] = f32::NAN;
    let empty = Model {
        coordinates: Vec::new(),
        positions: Vec::new(),
        normals: Vec::new(),
        indices: Vec::new(),
    };
    let refused = [
        renderer.upload_models(&[square(3.0), empty]),
        renderer.upload_models(&[square(3.0), unequal]),
        renderer.upload_models(&[square(3.0), ragged]),
        renderer.upload_models(&[square(3.0), wild]),
        renderer.upload_models(&[square(3.0), nan]),
    ];
    assert!(matches!(refused[0], Err(Error::EmptyModel { model: 1 })));
    assert!(matches!(
        refused[1],
        Err(Error::ModelNormalCount { model: 1, .. })
    ));
    assert!(matches!(
        refused[2],
        Err(Error::ModelIndexCount { model: 1, .. })
    ));
    assert!(matches!(
        refused[3],
        Err(Error::ModelIndexRange { model: 1, .. })
    ));
    assert!(matches!(
        refused[4],
        Err(Error::ModelNonFinite { model: 1, .. })
    ));
    let after = draw_frame(&mut renderer, &camera, SIZE, "models-refused");
    assert!(
        is(probe(&after, &camera, centre), MAGENTA),
        "a refused upload leaves the list: {:?}",
        probe(&after, &camera, centre)
    );
    let second = renderer.set_instances(&[at(1, centre, MAGENTA, Style::Flat)]);
    assert!(
        matches!(
            second,
            Err(Error::InstanceModel {
                instance: 0,
                model: 1,
                models: 1
            })
        ),
        "a refused upload leaves the set of one model: {second:?}"
    );

    // A good set replaces the set and empties the list.
    must(
        renderer.upload_models(&[square(3.0), square(1.0)]),
        "a set of two uploads",
    );
    let emptied = draw_frame(&mut renderer, &camera, SIZE, "models-replaced");
    assert!(
        is(probe(&emptied, &camera, centre), GROUND),
        "uploading a set empties the list: {:?}",
        probe(&emptied, &camera, centre)
    );
    assert!(
        renderer
            .set_instances(&[at(1, centre, MAGENTA, Style::Flat)])
            .is_ok(),
        "the new set holds a second model"
    );
}

// REN-047
#[test]
fn conformance_gpu_instance_list_stays_until_replaced() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let nowhere = renderer.set_instances(&[at(0, [0.0; 3], MAGENTA, Style::Flat)]);
    assert!(
        matches!(
            nowhere,
            Err(Error::InstanceModel {
                instance: 0,
                model: 0,
                models: 0
            })
        ),
        "no model set holds no model: {nowhere:?}"
    );
    assert!(
        renderer.set_instances(&[]).is_ok(),
        "an empty list is valid"
    );
    let camera = ground_scene(&mut renderer);
    must(renderer.upload_models(&[square(3.0)]), "the set uploads");
    let (a, b) = ([16.0, 1.0, 16.0], [48.0, 1.0, 48.0]);
    let cyan = [0.0, 1.0, 1.0];
    must(
        renderer.set_instances(&[at(0, a, MAGENTA, Style::Flat)]),
        "the list is stored",
    );
    for label in ["list-first", "list-second"] {
        let frame = draw_frame(&mut renderer, &camera, SIZE, label);
        assert!(
            is(probe(&frame, &camera, a), MAGENTA),
            "{label}: the list stays: {:?}",
            probe(&frame, &camera, a)
        );
    }
    let mut tinted = at(0, b, cyan, Style::Flat);
    tinted.color[1] = 1.5;
    let mut skewed = at(0, b, cyan, Style::Flat);
    skewed.transform[0][0] = f32::NAN;
    for (list, name) in [
        (
            vec![at(0, b, cyan, Style::Flat), at(1, b, cyan, Style::Flat)],
            "a model outside the set",
        ),
        (vec![tinted], "a colour channel past 1"),
        (vec![skewed], "a transform that is not finite"),
    ] {
        assert!(renderer.set_instances(&list).is_err(), "{name} is refused");
    }
    let kept = draw_frame(&mut renderer, &camera, SIZE, "list-refused");
    assert!(
        is(probe(&kept, &camera, a), MAGENTA) && is(probe(&kept, &camera, b), GROUND),
        "a refused list leaves the list: {:?} and {:?}",
        probe(&kept, &camera, a),
        probe(&kept, &camera, b)
    );
    must(renderer.set_instances(&[]), "an empty list is valid");
    let cleared = draw_frame(&mut renderer, &camera, SIZE, "list-empty");
    assert!(
        is(probe(&cleared, &camera, a), GROUND),
        "an empty list replaces the list: {:?}",
        probe(&cleared, &camera, a)
    );
    must(
        renderer.set_instances(&[at(0, b, cyan, Style::Flat)]),
        "a new list is stored",
    );
    let replaced = draw_frame(&mut renderer, &camera, SIZE, "list-replaced");
    assert!(
        is(probe(&replaced, &camera, b), cyan) && is(probe(&replaced, &camera, a), GROUND),
        "the new list is drawn and the old one is gone: {:?} and {:?}",
        probe(&replaced, &camera, b),
        probe(&replaced, &camera, a)
    );
}

// REN-048
#[test]
fn conformance_gpu_flat_is_never_hidden_and_lit_is_hidden_by_nearer_terrain() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = ground_scene(&mut renderer);
    must(
        renderer.upload_models(&[square(3.0), down_square(3.0), square(1.5)]),
        "the set uploads",
    );
    let (red, green, blue) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
    let (yellow, cyan, grey) = ([1.0, 1.0, 0.0], [0.0, 1.0, 1.0], [0.5, 0.5, 0.5]);
    let visible = [16.0, 5.0, 16.0];
    let buried = [48.0, -5.0, 16.0];
    let buried_flat = [48.0, -5.0, 48.0];
    let culled = [16.0, 5.0, 48.0];
    let backwards_flat = [32.0, 5.0, 32.0];
    let lit_over = [32.0, 5.0, 16.0];
    must(
        renderer.set_instances(&[
            at(0, visible, red, Style::Lit),
            at(0, buried, green, Style::Lit),
            at(0, buried_flat, blue, Style::Flat),
            at(1, culled, yellow, Style::Lit),
            at(1, backwards_flat, cyan, Style::Flat),
            at(0, lit_over, grey, Style::Lit),
            at(2, [32.0, -5.0, 16.0], MAGENTA, Style::Flat),
        ]),
        "the list is stored",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "draw-order");
    let seen = |point: [f32; 3]| probe(&frame, &camera, point);
    assert!(
        is(seen(visible), scaled(red, UP)),
        "a lit instance above the ground is drawn lit: {:?}",
        seen(visible)
    );
    assert!(
        is(seen(buried), GROUND),
        "a lit instance below the ground is hidden by it: {:?}",
        seen(buried)
    );
    assert!(
        is(seen(buried_flat), blue),
        "a flat instance below the ground is not hidden: {:?}",
        seen(buried_flat)
    );
    assert!(
        is(seen(culled), GROUND),
        "a lit instance's back face is culled: {:?}",
        seen(culled)
    );
    assert!(
        is(seen(backwards_flat), cyan),
        "a flat instance is not culled: {:?}",
        seen(backwards_flat)
    );
    // Inside the lit square's footprint but outside the flat one's, the lit
    // colour shows; at the flat square's centre, under the lit square and
    // under the ground, the flat colour does.
    assert!(
        is(seen([34.4, 5.0, 16.0]), scaled(grey, UP)),
        "the lit square shows around the flat one: {:?}",
        seen([34.4, 5.0, 16.0])
    );
    assert!(
        is(seen([32.0, -5.0, 16.0]), MAGENTA),
        "a flat instance under a lit one and the ground is on top: {:?}",
        seen([32.0, -5.0, 16.0])
    );
}

// REN-048
#[test]
fn conformance_gpu_water_is_drawn_before_the_instances() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    // Flat ground at 0 under a water plane at 5 covers the whole frame in
    // water. The water pipeline writes depth and compares with Less; a flat
    // instance compares with Always and writes no depth. So a flat instance
    // over the water shows only when the water is drawn first: drawn after
    // it, the water, nearer than the ground depth the flat instance left,
    // paints over it. The pixel at the instance's centre tells the orders
    // apart: the instance's colour for water first, the water's for last.
    let map = with_water(ground(), 5.0);
    let mesh = scene(&mut renderer, &map, true);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    must(renderer.upload_models(&[square(3.0)]), "the set uploads");
    let centre = [32.0, 2.0, 32.0];
    must(
        renderer.set_instances(&[at(0, centre, MAGENTA, Style::Flat)]),
        "the list is stored",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "water-order");
    let (x, y) = pixel_of(
        &camera.view_projection(),
        centre.map(f64::from),
        (frame.width, frame.height),
    );
    assert!(
        is(frame.at(x, y), MAGENTA),
        "a flat instance under the water's surface is drawn over it: {:?}",
        frame.at(x, y)
    );
    let (corner_x, corner_y) = pixel_of(
        &camera.view_projection(),
        [4.0, 0.0, 4.0],
        (frame.width, frame.height),
    );
    assert!(
        frame.is_water(corner_x, corner_y),
        "the water covers the ground away from the instance: {:?}",
        frame.at(corner_x, corner_y)
    );
}

// REN-048
#[test]
fn conformance_gpu_a_lit_instance_writes_depth() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = ground_scene(&mut renderer);
    must(renderer.upload_models(&[square(3.0)]), "the set uploads");
    let (red, green) = ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]);
    // The squares overlap over x in 31 to 35 and z in 29 to 35. The upper
    // one, at 5, is first in the list; the lower, at 2, is later, so
    // without depth writes the later draw would cover the overlap.
    must(
        renderer.set_instances(&[
            at(0, [32.0, 5.0, 32.0], red, Style::Lit),
            at(0, [34.0, 2.0, 32.0], green, Style::Lit),
        ]),
        "the list is stored",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "lit-depth");
    let overlap = probe(&frame, &camera, [33.0, 5.0, 32.0]);
    assert!(
        is(overlap, scaled(red, UP)),
        "the overlap shows the upper lit square, not the later one: {overlap:?}"
    );
    let lower_only = probe(&frame, &camera, [36.0, 2.0, 32.0]);
    assert!(
        is(lower_only, scaled(green, UP)),
        "the lower square shows where the upper one is not: {lower_only:?}"
    );
}

// REN-049
#[test]
fn conformance_gpu_an_empty_instance_list_leaves_the_picture_unchanged() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let mesh = scene(&mut renderer, &east_ramp(), true);
    let strategic = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let mut close_up = strategic;
    close_up.zoom(&mesh, -1000.0, ZoomSpeed::Normal);
    for (name, camera, size) in [
        ("strategic", strategic, (160, 120)),
        ("close", close_up, (96, 96)),
    ] {
        let label = |what: &str| format!("unchanged-{name}-{what}");
        let bare = draw_frame(&mut renderer, &camera, size, &label("bare"));
        must(renderer.upload_models(&[square(3.0)]), "the set uploads");
        let with_set = draw_frame(&mut renderer, &camera, size, &label("set"));
        assert!(
            with_set.pixels == bare.pixels,
            "{name}: a model set with an empty list changes no pixel"
        );
        must(
            renderer.set_instances(&[at(0, [32.0, 16.0, 32.0], MAGENTA, Style::Flat)]),
            "the list is stored",
        );
        let with_list = draw_frame(&mut renderer, &camera, size, &label("list"));
        assert!(
            with_list.pixels != bare.pixels,
            "{name}: the instance is drawn, so the comparison means something"
        );
        must(renderer.set_instances(&[]), "an empty list is valid");
        let emptied = draw_frame(&mut renderer, &camera, size, &label("emptied"));
        assert!(
            emptied.pixels == bare.pixels,
            "{name}: an emptied list changes no pixel"
        );
    }
}

/// A quad in the plane whose unit normal is (0.6, 0.8, 0) and whose edges
/// run along z and along (0.8, -0.6, 0), 32 model units a side, centred on
/// the origin and counter-clockwise seen from the side the normal points to.
fn tilted() -> Model {
    Model {
        coordinates: Vec::new(),
        positions: vec![
            [-12.8, 9.6, -16.0],
            [12.8, -9.6, -16.0],
            [12.8, -9.6, 16.0],
            [-12.8, 9.6, 16.0],
        ],
        normals: vec![[0.6, 0.8, 0.0]; 4],
        indices: vec![0, 2, 1, 0, 3, 2],
    }
}

// REN-053
#[test]
fn conformance_gpu_lit_pixels_match_the_lit_shading_function() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = ground_scene(&mut renderer);
    must(renderer.upload_models(&[tilted()]), "the set uploads");
    // Scale 0.25 and a heading of a quarter turn: the normal (0.6, 0.8, 0)
    // is scaled to length 0.25 and turned to (0, 0.8, 0.6), whose share of
    // the light (-0.36, 0.8, -0.48) is 0.64 - 0.288 = 0.352, so the lit
    // factor is 0.3 + 0.7 * 0.352 = 0.5464. Left unturned or not
    // renormalized, the normal would give 0.5968 or about 0.36.
    let half_turn = std::f32::consts::FRAC_PI_2;
    let lit_at = [32.0, 8.0, 32.0];
    let flat_at = [16.0, 8.0, 16.0];
    let (lit_color, flat_color) = ([1.0, 0.6, 0.2], [0.25, 0.5, 0.75]);
    let place = |position| must(placement(position, half_turn, 0.25, 0.0), "placement");
    let mut lit = at(0, lit_at, lit_color, Style::Lit);
    lit.transform = place(lit_at);
    let mut flat = at(0, flat_at, flat_color, Style::Flat);
    flat.transform = place(flat_at);
    must(renderer.set_instances(&[lit, flat]), "the list is stored");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "lit-pixels");
    let lit_pixel = probe(&frame, &camera, lit_at);
    assert!(
        is(lit_pixel, scaled(lit_color, 0.5464)),
        "a lit pixel is the colour times 0.5464: {lit_pixel:?}, want {:?}",
        expected(scaled(lit_color, 0.5464), SRGB)
    );
    let flat_pixel = probe(&frame, &camera, flat_at);
    assert!(
        is(flat_pixel, flat_color),
        "a flat pixel is the colour as given: {flat_pixel:?}"
    );
}

/// A triangle from the origin along +x: its base 4 units wide at the origin,
/// its tip 10 units out along +x.
fn arrow() -> Model {
    Model {
        coordinates: Vec::new(),
        positions: vec![[0.0, 0.0, -2.0], [0.0, 0.0, 2.0], [10.0, 0.0, 0.0]],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        indices: vec![0, 1, 2],
    }
}

// REN-055
#[test]
fn conformance_gpu_model_heading_points_right_at_zero_and_down_at_a_quarter_turn() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = ground_scene(&mut renderer);
    must(renderer.upload_models(&[arrow()]), "the set uploads");
    let origin = [32.0, 1.0, 32.0];
    // The strategic view has north up and east to the right (REN-023), so
    // +x is to the right of the frame and +z toward its bottom.
    for (heading, along, behind, name) in [
        (0.0, [37.0, 1.0, 32.0], [27.0, 1.0, 32.0], "heading 0"),
        (
            std::f32::consts::FRAC_PI_2,
            [32.0, 1.0, 37.0],
            [32.0, 1.0, 27.0],
            "a quarter turn",
        ),
    ] {
        let mut arrow = at(0, origin, MAGENTA, Style::Flat);
        arrow.transform = must(placement(origin, heading, 1.0, 0.0), "placement");
        must(renderer.set_instances(&[arrow]), "the list is stored");
        let frame = draw_frame(&mut renderer, &camera, SIZE, &format!("heading-{name}"));
        assert!(
            is(probe(&frame, &camera, along), MAGENTA),
            "{name}: the model extends toward the tip: {:?}",
            probe(&frame, &camera, along)
        );
        assert!(
            is(probe(&frame, &camera, behind), GROUND),
            "{name}: and not away from it: {:?}",
            probe(&frame, &camera, behind)
        );
    }
}

// REN-056
#[test]
fn conformance_gpu_terrain_upload_leaves_the_models_and_the_list() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let mesh = mesh_of(&ground());
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    let centre = [32.0, 1.0, 32.0];
    must(
        renderer.upload_models(&[square(3.0)]),
        "a model set uploads before the terrain",
    );
    must(
        renderer.set_instances(&[at(0, centre, MAGENTA, Style::Flat)]),
        "an instance list is stored before the terrain",
    );
    let texture = renderer.device().create_texture(&TextureDescriptor {
        label: None,
        size: Extent3d {
            width: 4,
            height: 4,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: SRGB,
        usage: TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = texture.create_view(&TextureViewDescriptor::default());
    let early = renderer.draw(&camera, &view, (4, 4));
    assert!(
        matches!(early, Err(Error::NothingUploaded)),
        "a draw with no terrain is an error whatever else is set: {early:?}"
    );
    must(renderer.upload(&mesh, None), "the terrain uploads");
    let first = draw_frame(&mut renderer, &camera, SIZE, "independent-first");
    assert!(
        is(probe(&first, &camera, centre), MAGENTA),
        "the instance set before the terrain is drawn: {:?}",
        probe(&first, &camera, centre)
    );
    must(renderer.upload(&mesh, None), "the terrain uploads again");
    let second = draw_frame(&mut renderer, &camera, SIZE, "independent-second");
    assert!(
        is(probe(&second, &camera, centre), MAGENTA),
        "a second terrain upload leaves the instance: {:?}",
        probe(&second, &camera, centre)
    );
}

// REN-054
#[test]
fn render_model_shader_source_is_a_second_module_assembled_from_the_constants() {
    let source = model_shader_source();
    check_shader_with_naga(&source);
    for entry in ["vs_lit", "fs_lit", "vs_flat", "fs_flat"] {
        assert!(source.contains(entry), "the source has {entry}");
        assert!(
            !shader_source().contains(entry),
            "the first module has no {entry}"
        );
    }
    for entry in ["vs_terrain", "fs_terrain", "vs_water", "fs_water"] {
        assert!(!source.contains(entry), "the second module has no {entry}");
    }
    for number in LIGHT_DIRECTION.iter().chain([&AMBIENT]) {
        assert!(
            source.contains(&format!("{number:?}")),
            "the source writes {number:?} from the Rust constant"
        );
    }
    // REN-053's numbers, worked out here and not read from the crate.
    for declaration in [
        "const LIGHT: vec3<f32> = vec3<f32>(-0.36, 0.8, -0.48);",
        "const AMBIENT: f32 = 0.3;",
    ] {
        assert!(
            source.lines().any(|line| line == declaration),
            "the source declares {declaration:?} on a line of its own"
        );
    }
}

// ---- the textured terrain (REN-092 to REN-108) -------------------------

fn texture_level(width: u32, height: u32, texels: &[[u8; 4]]) -> TextureLevel {
    assert_eq!(
        texels.len(),
        to_usize(width * height),
        "a literal texture holds width times height texels"
    );
    TextureLevel {
        width,
        height,
        rgba: texels.iter().flatten().copied().collect(),
    }
}

fn layer_of(width: u32, height: u32, texels: &[[u8; 4]], scale: f32) -> Layer {
    Layer {
        levels: vec![texture_level(width, height, texels)],
        scale,
    }
}

fn solid_layer(rgba: [u8; 4]) -> Layer {
    layer_of(1, 1, &[rgba], 4.0)
}

/// A plane whose normal is the light direction (-0.36, 0.8, -0.48): the
/// surface y = 0.45 x + 0.6 z, so the lit factor is 1 everywhere.
fn lit_plane() -> Map {
    map_of(8, 64.0, 0.1, |i, j| {
        i16::try_from(36 * i + 48 * j).unwrap_or(0)
    })
}

fn lit_surface(x: f64, z: f64) -> f64 {
    0.45 * x + 0.6 * z
}

/// The 0 to 255 value a stored value `stored` lit at `factor` reads back as
/// on a target of `format`: the stored value itself on an sRGB target (the
/// transfer function's decoding and the target's encoding cancel), and its
/// decoding on a Unorm target.
fn stored_pixel(stored: [f64; 3], factor: f64, format: TextureFormat) -> [f64; 3] {
    stored.map(|v| {
        let lit = v * factor;
        if format.is_srgb() {
            lit
        } else {
            let s = lit / 255.0;
            let linear = if s <= 0.040_45 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            };
            linear * 255.0
        }
    })
}

const FORMATS: [TextureFormat; 3] = [
    TextureFormat::Rgba8UnormSrgb,
    TextureFormat::Bgra8UnormSrgb,
    TextureFormat::Rgba8Unorm,
];

const BASE_COLOR: [u8; 4] = [200, 40, 40, 9];
const LAYER_COLORS: [[u8; 4]; 8] = [
    [40, 200, 40, 9],
    [40, 40, 200, 9],
    [200, 200, 40, 9],
    [40, 200, 200, 9],
    [200, 40, 200, 9],
    [120, 120, 120, 9],
    [240, 160, 80, 9],
    [80, 160, 240, 9],
];

/// The first mask, row by row from the north edge, each texel's red, green,
/// blue, and alpha.
const LOW_MASK: [[u8; 4]; 16] = [
    [127, 0, 0, 0],
    [128, 0, 0, 0],
    [191, 0, 0, 0],
    [255, 0, 0, 0],
    [255, 255, 0, 0],
    [255, 255, 255, 0],
    [255, 255, 255, 255],
    [191, 128, 0, 0],
    [0, 255, 0, 0],
    [0, 0, 255, 0],
    [0, 0, 0, 255],
    [255, 191, 128, 127],
    [128, 128, 128, 128],
    [127, 127, 127, 127],
    [0, 191, 255, 0],
    [255, 0, 255, 0],
];

const HIGH_MASK: [[u8; 4]; 16] = [
    [255, 0, 0, 0],
    [0, 255, 0, 0],
    [0, 0, 255, 0],
    [0, 0, 0, 255],
    [191, 191, 191, 191],
    [128, 0, 255, 0],
    [0, 0, 0, 0],
    [255, 255, 255, 255],
    [127, 255, 0, 191],
    [255, 128, 255, 0],
    [0, 255, 128, 255],
    [191, 0, 0, 255],
    [255, 255, 255, 255],
    [0, 191, 0, 128],
    [128, 255, 191, 0],
    [0, 0, 0, 0],
];

/// Slot 9: one repeat across the map, its colour (10, 20, 250), its alpha
/// 0, 255, 100, 0 down the columns.
fn top_layer() -> Layer {
    let texels: Vec<[u8; 4]> = (0..16)
        .map(|k| [10, 20, 250, [0, 255, 100, 0][k % 4]])
        .collect();
    layer_of(4, 4, &texels, 64.0)
}

fn blend_set(blend: Blend, unnamed: &[usize], filtering: Filtering) -> TerrainTextures {
    let layers = std::array::from_fn(|k| {
        (!unnamed.contains(&(k + 1))).then(|| solid_layer(LAYER_COLORS[k]))
    });
    TerrainTextures {
        blend,
        filtering,
        base: solid_layer(BASE_COLOR),
        layers,
        top: top_layer(),
        low: texture_level(4, 4, &LOW_MASK),
        high: Some(texture_level(4, 4, &HIGH_MASK)),
    }
}

/// The stored colour of each texel centre, row by row, worked from REN-094
/// and REN-095 by a script apart from the crate: eight layers, then four
/// (the second mask ignored), then eight with slots 2 and 7 unnamed.
const EIGHT: [[f64; 3]; 16] = [
    [200.0, 40.0, 200.0],
    [10.0, 20.0, 250.0],
    [149.8, 105.1, 146.7],
    [80.0, 160.0, 240.0],
    [130.0, 139.8, 179.9],
    [10.0, 20.0, 250.0],
    [28.2, 129.4, 219.6],
    [80.0, 160.0, 240.0],
    [100.1, 139.9, 179.8],
    [10.0, 20.0, 250.0],
    [52.5, 105.1, 243.9],
    [80.0, 160.0, 240.0],
    [80.0, 160.0, 240.0],
    [10.0, 20.0, 250.0],
    [113.2, 92.9, 158.9],
    [200.0, 200.0, 40.0],
];

const FOUR: [[f64; 3]; 16] = [
    [200.0, 40.0, 40.0],
    [10.0, 20.0, 250.0],
    [77.1, 80.6, 122.4],
    [40.0, 200.0, 40.0],
    [40.0, 40.0, 200.0],
    [10.0, 20.0, 250.0],
    [28.2, 129.4, 219.6],
    [120.0, 119.4, 40.6],
    [40.0, 40.0, 200.0],
    [10.0, 20.0, 250.0],
    [28.2, 129.4, 219.6],
    [40.6, 120.6, 119.4],
    [198.1, 41.9, 41.2],
    [10.0, 20.0, 250.0],
    [125.5, 129.4, 122.4],
    [200.0, 200.0, 40.0],
];

const UNNAMED: [[f64; 3]; 16] = [
    [200.0, 40.0, 200.0],
    [10.0, 20.0, 250.0],
    [77.1, 80.6, 122.4],
    [80.0, 160.0, 240.0],
    [100.0, 140.0, 179.7],
    [10.0, 20.0, 250.0],
    [28.2, 129.4, 219.6],
    [80.0, 160.0, 240.0],
    [100.1, 139.9, 179.8],
    [10.0, 20.0, 250.0],
    [52.5, 105.1, 243.9],
    [80.0, 160.0, 240.0],
    [80.0, 160.0, 240.0],
    [10.0, 20.0, 250.0],
    [76.9, 80.8, 171.0],
    [200.0, 200.0, 40.0],
];

/// A renderer with the lit plane uploaded and its camera.
fn lit_scene(renderer: &mut Renderer) -> (TerrainMesh, Camera) {
    let mesh = scene(renderer, &lit_plane(), false);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    (mesh, camera)
}

/// The pixel the lit plane shows at the world point `(x, z)`.
fn lit_pixel(camera: &Camera, (x, z): (f64, f64), size: (u32, u32)) -> (u32, u32) {
    pixel_of(&camera.view_projection(), [x, lit_surface(x, z), z], size)
}

/// Checks the centre of each of the 16 texels of a 4 by 4 grid over the map
/// against `table`, row by row from the north.
fn check_texel_table(frame: &Frame, camera: &Camera, table: &[[f64; 3]; 16], label: &str) {
    for (k, stored) in table.iter().enumerate() {
        let (c, r) = (
            f64::from(u32::try_from(k % 4).unwrap_or(0)),
            f64::from(u32::try_from(k / 4).unwrap_or(0)),
        );
        let (x, y) = lit_pixel(
            camera,
            (16.0 * c + 8.0, 16.0 * r + 8.0),
            (frame.width, frame.height),
        );
        let want = stored_pixel(*stored, 1.0, frame.format);
        assert!(
            near(frame.at(x, y), want),
            "{label}: texel ({c}, {r}) at pixel ({x}, {y}) is {:?}, want {want:?}",
            frame.at(x, y)
        );
    }
}

// REN-103
#[test]
fn conformance_gpu_textured_blend_follows_the_program_and_the_masks() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let (_, camera) = lit_scene(&mut renderer);
        for (name, set, table) in [
            (
                "eight",
                blend_set(Blend::Eight, &[], Filtering::Nearest),
                &EIGHT,
            ),
            (
                "four",
                blend_set(Blend::Four, &[], Filtering::Nearest),
                &FOUR,
            ),
            (
                "unnamed",
                blend_set(Blend::Eight, &[2, 7], Filtering::Nearest),
                &UNNAMED,
            ),
        ] {
            must(renderer.set_terrain_textures(&set), "the set is accepted");
            let frame = draw_frame(
                &mut renderer,
                &camera,
                SIZE,
                &format!("blend-{name}-{format:?}"),
            );
            check_texel_table(&frame, &camera, table, &format!("{name} {format:?}"));
        }
    }
}

// REN-098
#[test]
fn conformance_gpu_mask_lookup_reads_north_west_first_and_clamps_at_the_edges() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let (_, camera) = lit_scene(&mut renderer);
        // One channel for each quadrant: the north-west texel is the first
        // stored, then the north-east, the south-west, the south-east.
        let mask = texture_level(
            2,
            2,
            &[
                [255, 0, 0, 0],
                [0, 255, 0, 0],
                [0, 0, 255, 0],
                [0, 0, 0, 255],
            ],
        );
        let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
        set.low = mask;
        set.top = solid_layer([10, 20, 250, 0]);
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        let frame = draw_frame(&mut renderer, &camera, SIZE, &format!("mask-{format:?}"));
        // Slot 1 in the north-west, 2 north-east, 3 south-west, 4 south-east;
        // each at the quadrant's centre and a unit and a half inside the
        // quadrant's corner at the map's edge.
        let green = [40.0, 200.0, 40.0];
        let blue = [40.0, 40.0, 200.0];
        let yellow = [200.0, 200.0, 40.0];
        let cyan = [40.0, 200.0, 200.0];
        for (at, stored) in [
            ((16.0, 16.0), green),
            ((1.5, 1.5), green),
            ((48.0, 16.0), blue),
            ((62.5, 1.5), blue),
            ((16.0, 48.0), yellow),
            ((1.5, 62.5), yellow),
            ((48.0, 48.0), cyan),
            ((62.5, 62.5), cyan),
        ] {
            let (x, y) = lit_pixel(&camera, at, SIZE);
            let want = stored_pixel(stored, 1.0, format);
            assert!(
                frame.is_terrain(x, y) && near(frame.at(x, y), want),
                "{format:?}: at {at:?} pixel ({x}, {y}) is {:?}, want {want:?}",
                frame.at(x, y)
            );
        }
    }
}

// REN-100
#[test]
fn conformance_gpu_layer_repeats_by_world_over_scale() {
    let tex_a = [250, 10, 10, 9];
    let tex_b = [10, 250, 10, 9];
    let tex_c = [10, 10, 250, 9];
    let tex_d = [250, 250, 10, 9];
    let rgb = |t: [u8; 4]| [f64::from(t[0]), f64::from(t[1]), f64::from(t[2])];
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let (_, camera) = lit_scene(&mut renderer);
        // At the scale 32 on tex_a map 64 wide the texture repeats twice across
        // and twice down, so tex_a texel is 16 units; at the scale 64 it repeats
        // once, so tex_a texel is 32 units. The points are 8, 24, 40, and 56.
        for (scale, grid) in [
            (
                32.0,
                [
                    [tex_a, tex_b, tex_a, tex_b],
                    [tex_c, tex_d, tex_c, tex_d],
                    [tex_a, tex_b, tex_a, tex_b],
                    [tex_c, tex_d, tex_c, tex_d],
                ],
            ),
            (
                64.0,
                [
                    [tex_a, tex_a, tex_b, tex_b],
                    [tex_a, tex_a, tex_b, tex_b],
                    [tex_c, tex_c, tex_d, tex_d],
                    [tex_c, tex_c, tex_d, tex_d],
                ],
            ),
        ] {
            let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
            set.base = layer_of(2, 2, &[tex_a, tex_b, tex_c, tex_d], scale);
            set.low = texture_level(1, 1, &[[0, 0, 0, 0]]);
            set.top = solid_layer([10, 20, 250, 0]);
            must(renderer.set_terrain_textures(&set), "the set is accepted");
            let frame = draw_frame(
                &mut renderer,
                &camera,
                SIZE,
                &format!("repeat-{scale}-{format:?}"),
            );
            for (r, row) in grid.iter().enumerate() {
                for (k, texel) in row.iter().enumerate() {
                    let x = 8.0 + 16.0 * f64::from(u32::try_from(k).unwrap_or(0));
                    let z = 8.0 + 16.0 * f64::from(u32::try_from(r).unwrap_or(0));
                    let (px, py) = lit_pixel(&camera, (x, z), SIZE);
                    let want = stored_pixel(rgb(*texel), 1.0, format);
                    assert!(
                        near(frame.at(px, py), want),
                        "{format:?} scale {scale}: ({x}, {z}) is {:?}, want {want:?}",
                        frame.at(px, py)
                    );
                }
            }
        }
    }
}

// REN-102
#[test]
fn conformance_gpu_textured_pixels_hold_the_stored_value_lit() {
    let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
    set.base = solid_layer([128, 128, 128, 9]);
    set.low = texture_level(1, 1, &[[0, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    // A stored 128 at a factor of 1 is 128 on an sRGB target, and the
    // decoding of 128/255 (0.2158605) times 255 = 55.04 on a Unorm one; at
    // the factor 0.86 of flat ground, 110.08 and 39.82.
    for (format, facing, flat) in [
        (TextureFormat::Rgba8UnormSrgb, 128.0, 110.08),
        (TextureFormat::Bgra8UnormSrgb, 128.0, 110.08),
        (TextureFormat::Rgba8Unorm, 55.04, 39.82),
    ] {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        for (name, map, want) in [
            ("facing", lit_plane(), facing),
            ("flat", map_of(8, 64.0, 1.0, |_, _| 7), flat),
        ] {
            let mesh = scene(&mut renderer, &map, false);
            let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
            let frame = draw_frame(
                &mut renderer,
                &camera,
                SIZE,
                &format!("colour-{name}-{format:?}"),
            );
            for (u, v) in [(0.3, 0.3), (0.5, 0.5), (0.7, 0.4)] {
                let (x, y) = pixel_of(
                    &camera.view_projection(),
                    [
                        u * 64.0,
                        if name == "flat" {
                            7.0
                        } else {
                            lit_surface(u * 64.0, v * 64.0)
                        },
                        v * 64.0,
                    ],
                    SIZE,
                );
                assert!(
                    near(frame.at(x, y), [want; 3]),
                    "{name} {format:?}: ({x}, {y}) is {:?}, want {want}",
                    frame.at(x, y)
                );
            }
        }
    }
}

/// A set for each fault a device-independent buffer can show, with the
/// error the renderer must refuse it with.
fn refused_sets(limit: u32) -> Vec<(Error, TerrainTextures)> {
    let mut refusals: Vec<(Error, TerrainTextures)> = Vec::new();
    let mut short = blend_set(Blend::Four, &[], Filtering::Nearest);
    short.base.levels[0].rgba.pop();
    refusals.push((
        Error::Texture {
            item: TextureItem::Layer(0),
            fault: TextureFault::Bytes {
                level: 0,
                expected: 4,
                found: 3,
            },
        },
        short,
    ));
    let mut zero = blend_set(Blend::Four, &[], Filtering::Nearest);
    zero.top.levels[0] = TextureLevel {
        width: 0,
        height: 1,
        rgba: Vec::new(),
    };
    refusals.push((
        Error::Texture {
            item: TextureItem::Layer(9),
            fault: TextureFault::ZeroSide { level: 0 },
        },
        zero,
    ));
    let mut wide = blend_set(Blend::Four, &[], Filtering::Nearest);
    wide.low = TextureLevel {
        width: limit + 1,
        height: 1,
        rgba: vec![0; to_usize(limit + 1) * 4],
    };
    refusals.push((
        Error::Texture {
            item: TextureItem::Mask(0),
            fault: TextureFault::Oversize {
                level: 0,
                side: limit + 1,
                limit,
            },
        },
        wide,
    ));
    let mut chain = blend_set(Blend::Four, &[], Filtering::Nearest);
    chain.base.levels = vec![
        texture_level(2, 2, &[[0; 4]; 4]),
        texture_level(2, 2, &[[0; 4]; 4]),
    ];
    refusals.push((
        Error::Texture {
            item: TextureItem::Layer(0),
            fault: TextureFault::Chain { level: 1 },
        },
        chain,
    ));
    let mut scale = blend_set(Blend::Four, &[], Filtering::Nearest);
    scale.base.scale = 0.0;
    refusals.push((
        Error::Texture {
            item: TextureItem::Layer(0),
            fault: TextureFault::Scale { scale: 0.0 },
        },
        scale,
    ));
    let mut missing = blend_set(Blend::Eight, &[], Filtering::Nearest);
    missing.high = None;
    refusals.push((
        Error::Texture {
            item: TextureItem::Mask(1),
            fault: TextureFault::Missing,
        },
        missing,
    ));
    refusals
}

// REN-105
#[test]
fn conformance_gpu_a_refused_set_leaves_the_frame_and_the_fallback_matches_a_bare_renderer() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let Some(mut bare) = gpu(format) else {
        return;
    };
    let (_, camera) = lit_scene(&mut renderer);
    let _ = lit_scene(&mut bare);
    let before = draw_frame(&mut renderer, &camera, SIZE, "refused-before");
    let never = draw_frame(&mut bare, &camera, SIZE, "refused-bare");
    assert_eq!(
        before.pixels, never.pixels,
        "a renderer given nothing draws the ramp"
    );
    let limit = renderer.device().limits().max_texture_dimension_2d;
    let refusals = refused_sets(limit);
    for (want, set) in &refusals {
        assert_eq!(renderer.set_terrain_textures(set).as_ref(), Err(want));
        assert!(
            !renderer.terrain_textured(),
            "a refused set leaves no textures: {want:?}"
        );
        let after = draw_frame(&mut renderer, &camera, SIZE, "refused-after");
        assert_eq!(
            after.pixels, before.pixels,
            "a refused set leaves the frame: {want:?}"
        );
    }
    // A set accepted, then another refused: the accepted one stays.
    must(
        renderer.set_terrain_textures(&blend_set(Blend::Four, &[], Filtering::Nearest)),
        "a good set is accepted",
    );
    let textured = draw_frame(&mut renderer, &camera, SIZE, "refused-textured");
    assert_ne!(
        textured.pixels, before.pixels,
        "the textured terrain is not the ramp"
    );
    let (want, bad) = &refusals[0];
    assert_eq!(renderer.set_terrain_textures(bad).as_ref(), Err(want));
    assert!(renderer.terrain_textured());
    let kept = draw_frame(&mut renderer, &camera, SIZE, "refused-kept");
    assert_eq!(
        kept.pixels, textured.pixels,
        "a refused set leaves the set before it"
    );
    renderer.clear_terrain_textures();
    assert!(!renderer.terrain_textured());
    let cleared = draw_frame(&mut renderer, &camera, SIZE, "refused-cleared");
    assert_eq!(
        cleared.pixels, never.pixels,
        "a cleared renderer draws the ramp"
    );
}

// REN-106
#[test]
fn conformance_gpu_textures_leave_the_water_the_models_and_the_list_and_the_upload_leaves_the_textures()
 {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    // The lit plane's western half is under water at elevation 14.4.
    let map = with_water(lit_plane(), 14.4);
    let mesh = scene(&mut renderer, &map, true);
    let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
    must(renderer.upload_models(&[square(3.0)]), "a model uploads");
    let marker = [60.0, 30.0, 40.0];
    must(
        renderer.set_instances(&[at(0, marker, MAGENTA, Style::Flat)]),
        "an instance uploads",
    );
    let before = draw_frame(&mut renderer, &camera, SIZE, "scene-before");
    must(
        renderer.set_terrain_textures(&blend_set(Blend::Four, &[], Filtering::Nearest)),
        "the set is accepted",
    );
    let textured = draw_frame(&mut renderer, &camera, SIZE, "scene-textured");
    let spots = [
        pixel_of(&camera.view_projection(), [4.0, 10.0, 4.0], SIZE),
        pixel_of(&camera.view_projection(), marker.map(f64::from), SIZE),
    ];
    for (x, y) in spots {
        assert_eq!(
            textured.at(x, y),
            before.at(x, y),
            "the water and the instance at ({x}, {y}) are as they were"
        );
    }
    let (tx, ty) = lit_pixel(&camera, (56.0, 8.0), SIZE);
    assert_ne!(
        textured.at(tx, ty),
        before.at(tx, ty),
        "the terrain changed"
    );
    must(renderer.upload(&mesh, None), "the terrain uploads again");
    assert!(renderer.terrain_textured(), "an upload leaves the textures");
    let again = draw_frame(&mut renderer, &camera, SIZE, "scene-reuploaded");
    let (x, y) = lit_pixel(&camera, (8.0, 8.0), SIZE);
    assert_eq!(
        again.at(tx, ty),
        textured.at(tx, ty),
        "textured still, at the east"
    );
    assert_ne!(
        again.at(x, y),
        before.at(x, y),
        "textured still, at the north-west"
    );
}

// ---- REN-105, REN-108 ---------------------------------------------------

/// The linear lookup's value of two stored texels `a` and `b` a share
/// `along` of the way from `a` to `b`.
fn mix(a: [f64; 3], b: [f64; 3], along: f64) -> [f64; 3] {
    [0, 1, 2].map(|k| a[k] + (b[k] - a[k]) * along)
}

// REN-108
#[test]
fn conformance_gpu_nearest_returns_one_texel_and_linear_blends_two() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let (_, camera) = lit_scene(&mut renderer);
    // A first mask of two texels, 255 then 191, laid over slot 0: the
    // weights are 1 and 127/255.
    for (filtering, at, want) in [
        // Nearest, inside the first texel: its weight 1.
        (Filtering::Nearest, 30.0, [40.0, 200.0, 40.0]),
        // Nearest, inside the second texel: 127/255 of the way to slot 1.
        (
            Filtering::Nearest,
            34.0,
            mix([200.0, 40.0, 40.0], [40.0, 200.0, 40.0], 127.0 / 255.0),
        ),
    ] {
        let mut set = blend_set(Blend::Four, &[], filtering);
        set.low = texture_level(2, 1, &[[255, 0, 0, 0], [191, 0, 0, 0]]);
        set.top = solid_layer([10, 20, 250, 0]);
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "filter");
        let (x, y) = lit_pixel(&camera, (at, 32.0), SIZE);
        let want = stored_pixel(want, 1.0, format);
        assert!(
            near(frame.at(x, y), want),
            "{filtering:?} at x = {at}: {:?}, want {want:?}",
            frame.at(x, y)
        );
    }
    // Linear, at the border of the two texels: the mean of the two values
    // 255 and 191, 223/255, a weight of 191/255 laid over slot 0.
    let mut set = blend_set(Blend::Four, &[], Filtering::Linear);
    set.low = texture_level(2, 1, &[[255, 0, 0, 0], [191, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    must(renderer.set_terrain_textures(&set), "the set is accepted");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "filter-linear");
    let target = lit_pixel(&camera, (32.0, 32.0), SIZE);
    let (wx, _) = surface_under(
        &camera.view_projection(),
        centre_ndc(target.0, target.1, SIZE),
        &lit_surface,
        (32.0, 32.0),
    );
    // The lookup is linear in x between the texel centres at 16 and 48.
    let m = (255.0 + (191.0 - 255.0) * ((wx - 16.0) / 32.0)) / 255.0;
    let weight = (2.0 * m - 1.0_f64).clamp(0.0, 1.0);
    let want = stored_pixel(
        mix([200.0, 40.0, 40.0], [40.0, 200.0, 40.0], weight),
        1.0,
        format,
    );
    assert!(
        near(frame.at(target.0, target.1), want),
        "linear at x = {wx}: {:?}, want {want:?}",
        frame.at(target.0, target.1)
    );
}

// REN-109
#[test]
fn conformance_gpu_linear_lookups_clamp_masks_and_repeat_layers() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let (_, camera) = lit_scene(&mut renderer);
    // The mask: 255 then 0 over slot 1. A clamped lookup one unit inside
    // the west edge holds the first texel whole, weight 1; a repeating one
    // would blend in the last texel.
    let mut set = blend_set(Blend::Four, &[], Filtering::Linear);
    set.low = texture_level(2, 1, &[[255, 0, 0, 0], [0, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    must(renderer.set_terrain_textures(&set), "the set is accepted");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "linear-mask");
    let (x, y) = lit_pixel(&camera, (1.5, 32.0), SIZE);
    let want = stored_pixel([40.0, 200.0, 40.0], 1.0, format);
    assert!(
        near(frame.at(x, y), want),
        "the mask clamps at the west edge: {:?}, want {want:?}",
        frame.at(x, y)
    );
    // The layer: two texels A, B over one repeat of 64 units. Near the east
    // edge the lookup blends B with A, the first texel again, a share
    // frac of the way, and not with B itself.
    let a = [250.0, 10.0, 10.0];
    let b = [10.0, 250.0, 10.0];
    let mut set = blend_set(Blend::Four, &[], Filtering::Linear);
    set.base = layer_of(2, 1, &[[250, 10, 10, 9], [10, 250, 10, 9]], 64.0);
    set.low = texture_level(1, 1, &[[0, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    must(renderer.set_terrain_textures(&set), "the set is accepted");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "linear-layer");
    let target = lit_pixel(&camera, (62.0, 32.0), SIZE);
    let (wx, _) = surface_under(
        &camera.view_projection(),
        centre_ndc(target.0, target.1, SIZE),
        &lit_surface,
        (62.0, 32.0),
    );
    // Texel centres at 16 and 48 (and 80 for the repeat of A).
    let want = stored_pixel(mix(b, a, (wx - 48.0) / 32.0), 1.0, format);
    assert!(
        near(frame.at(target.0, target.1), want),
        "the layer repeats at x = {wx}: {:?}, want {want:?}",
        frame.at(target.0, target.1)
    );
}

// REN-108
#[test]
fn conformance_gpu_filtered_lookup_chooses_a_smaller_level_where_texels_crowd() {
    let format = TextureFormat::Rgba8UnormSrgb;
    let Some(mut renderer) = gpu(format) else {
        return;
    };
    let (_, camera) = lit_scene(&mut renderer);
    // Level 0, 8 by 8 texels alternating red and blue; level 1, 4 by 4
    // green. At a scale of 1 the map shows 64 repeats of 8 texels across,
    // about 3.6 texels to a pixel at this size, so level 1 is chosen.
    let level0: Vec<[u8; 4]> = (0..64)
        .map(|k| {
            if (k % 8 + k / 8) % 2 == 0 {
                [250, 10, 10, 9]
            } else {
                [10, 10, 250, 9]
            }
        })
        .collect();
    let mut set = blend_set(Blend::Four, &[], Filtering::Linear);
    set.base = Layer {
        levels: vec![
            texture_level(8, 8, &level0),
            texture_level(4, 4, &[[10, 250, 10, 9]; 16]),
        ],
        scale: 1.0,
    };
    set.low = texture_level(1, 1, &[[0, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    must(renderer.set_terrain_textures(&set), "the set is accepted");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "levels");
    let mut sampled = Vec::new();
    for iz in 1..9_u32 {
        for ix in 1..9_u32 {
            let at = (f64::from(ix) * 7.0, f64::from(iz) * 7.0);
            let (x, y) = lit_pixel(&camera, at, SIZE);
            let p = frame.at(x, y);
            sampled.push(format!("{},{},{}", p[0], p[1], p[2]));
            assert!(
                near(p, [10.0, 250.0, 10.0]),
                "level 1 is chosen where texels crowd: ({x}, {y}) is {p:?}"
            );
        }
    }
    println!(
        "LEVEL_SAMPLE {} {}",
        renderer.adapter_name(),
        sampled.join(" ")
    );
    // The measurement: at a scale of 2 the map shows about 1.8 texels to a
    // pixel, so the lookup falls between the two levels; the pixels read are
    // printed for a comparison of two adapters, and nothing is asserted.
    set.base.scale = 2.0;
    must(renderer.set_terrain_textures(&set), "the set is accepted");
    let frame = draw_frame(&mut renderer, &camera, SIZE, "levels-between");
    let mut between = Vec::new();
    for iz in 1..9_u32 {
        for ix in 1..9_u32 {
            let (x, y) = lit_pixel(&camera, (f64::from(ix) * 7.0, f64::from(iz) * 7.0), SIZE);
            let p = frame.at(x, y);
            between.push(format!("{},{},{}", p[0], p[1], p[2]));
        }
    }
    println!(
        "LEVEL_BETWEEN {} {}",
        renderer.adapter_name(),
        between.join(" ")
    );
}

// ---- REN-102: the third module -----------------------------------------

// REN-107
#[test]
fn render_textured_shader_source_is_a_third_module_assembled_from_the_constants() {
    use supercom_render::wgpu::naga::{
        ShaderStage,
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let source = textured_shader_source();
    let module = must(wgsl::parse_str(&source), "naga parses the textured shader");
    must(
        Validator::new(ValidationFlags::all(), Capabilities::default()).validate(&module),
        "naga validates the textured shader",
    );
    let names: Vec<(&str, ShaderStage)> = module
        .entry_points
        .iter()
        .map(|entry| (entry.name.as_str(), entry.stage))
        .collect();
    assert_eq!(
        names,
        [
            ("vs_textured", ShaderStage::Vertex),
            ("fs_textured", ShaderStage::Fragment)
        ],
        "the module's two entry points"
    );
    let bound = module
        .global_variables
        .iter()
        .filter(|(_, v)| v.binding.is_some())
        .count();
    // The frame uniform, the textured uniform, two samplers, twelve textures.
    assert_eq!(bound, 16, "bound globals");
    for number in LIGHT_DIRECTION.iter().chain([&AMBIENT]) {
        assert!(
            source.contains(&format!("{number:?}")),
            "the source writes {number:?} from the Rust constant"
        );
    }
}

/// Pins REN-107's sentence that the module's shader writes the transfer
/// function of REN-101: the five numbers 0.04045, 12.92, 0.055, 1.055, and
/// 2.4 are in the source, which no pixel could show within 2 in 255 for the
/// linear segment's divisor.
#[test]
fn render_textured_shader_source_holds_the_transfer_function() {
    let source = textured_shader_source();
    for number in ["0.04045", "12.92", "0.055", "1.055", "2.4"] {
        assert!(
            source.contains(number),
            "the source holds the transfer function's {number}"
        );
    }
    assert!(
        source.contains("v / 12.92"),
        "the linear segment divides by 12.92"
    );
}

/// Pins REN-101's sentence that the interpolated normal is renormalized: the
/// facing plane's normals are scaled to twice their length before the upload,
/// and a stored 128 still reads 128 in the sRGB formats and 55 in `Rgba8Unorm`,
/// the factor 1 of the unit normals.
#[test]
fn conformance_gpu_textured_shader_renormalizes_the_normal() {
    let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
    set.base = solid_layer([128, 128, 128, 9]);
    set.low = texture_level(1, 1, &[[0, 0, 0, 0]]);
    set.top = solid_layer([10, 20, 250, 0]);
    for (format, want) in [
        (TextureFormat::Rgba8UnormSrgb, 128.0),
        (TextureFormat::Bgra8UnormSrgb, 128.0),
        (TextureFormat::Rgba8Unorm, 55.04),
    ] {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        let mut mesh = mesh_of(&lit_plane());
        for normal in &mut mesh.normals {
            *normal = normal.map(|c| 2.0 * c);
        }
        must(renderer.upload(&mesh, None), "the mesh uploads");
        let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "long-normals");
        for at in [(20.0, 20.0), (32.0, 32.0), (44.0, 20.0)] {
            let (x, y) = lit_pixel(&camera, at, SIZE);
            assert!(
                near(frame.at(x, y), [want; 3]),
                "{format:?} at {at:?}: {:?}, want {want}",
                frame.at(x, y)
            );
        }
    }
}

/// Pins REN-097's sentence that a mask is looked up across the whole map,
/// (x / width, z / height): on a map 64 wide and 32 deep, a mask of 2 by 2
/// texels, one channel each, reads the layers of slots 1, 2, 3, and 4 at
/// points inside the north-west, north-east, south-west, and south-east
/// quarters, so that swapping the two extents reads another texel at
/// (12, 26) and (52, 26).
#[test]
fn conformance_gpu_mask_lookup_divides_by_each_extent_on_a_map_that_is_not_square() {
    let mut map = map_of(8, 64.0, 0.1, |i, j| {
        i16::try_from(36 * i + 24 * j).unwrap_or(0)
    });
    map.height = 32.0;
    let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
    set.low = texture_level(
        2,
        2,
        &[
            [255, 0, 0, 0],
            [0, 255, 0, 0],
            [0, 0, 255, 0],
            [0, 0, 0, 255],
        ],
    );
    set.top = solid_layer([10, 20, 250, 0]);
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        let mesh = scene(&mut renderer, &map, false);
        let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "not-square");
        for (at, stored) in [
            ((12.0, 6.0), [40.0, 200.0, 40.0]),
            ((52.0, 6.0), [40.0, 40.0, 200.0]),
            ((12.0, 26.0), [200.0, 200.0, 40.0]),
            ((52.0, 26.0), [40.0, 200.0, 200.0]),
        ] {
            let (x, y) = lit_pixel(&camera, at, SIZE);
            let want = stored_pixel(stored, 1.0, format);
            assert!(
                frame.is_terrain(x, y) && near(frame.at(x, y), want),
                "{format:?} at {at:?}: {:?}, want {want:?}",
                frame.at(x, y)
            );
        }
    }
}

/// Pins REN-093's weight on the shader, where the pure test pins it on the
/// CPU: a layer of 255 in the first channel, blended over a base of 0 by a
/// mask byte of 160 or 191, shows the weight twice the value less one,
/// 65/255 and 127/255, so a weight wrong by one hundredth (2.55 in 255)
/// misses the tolerance of 2 in at least one case.
#[test]
fn conformance_gpu_mask_weight_is_twice_the_value_less_one() {
    let map = lit_plane();
    let mut set = blend_set(Blend::Four, &[], Filtering::Nearest);
    set.base = solid_layer([0, 0, 0, 9]);
    set.layers[0] = Some(solid_layer([255, 0, 0, 9]));
    set.low = texture_level(
        2,
        2,
        &[
            [160, 0, 0, 0],
            [191, 0, 0, 0],
            [160, 0, 0, 0],
            [191, 0, 0, 0],
        ],
    );
    set.top = solid_layer([10, 20, 250, 0]);
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        must(renderer.set_terrain_textures(&set), "the set is accepted");
        let mesh = scene(&mut renderer, &map, false);
        let camera = must(Camera::for_mesh(&mesh, 1.0), "the camera builds");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "mask-weight");
        for (at, stored) in [((12.0, 20.0), 65.0), ((52.0, 20.0), 127.0)] {
            let (x, y) = lit_pixel(&camera, at, SIZE);
            let want = stored_pixel([stored, 0.0, 0.0], 1.0, format);
            assert!(
                frame.is_terrain(x, y) && near(frame.at(x, y), want),
                "{format:?} at {at:?}: {:?}, want {want:?}",
                frame.at(x, y)
            );
        }
    }
}

// ---- the textured models (REN-118 to REN-136) ---------------------------

/// The army colour of the textured models' tests, linear.
const ARMY: [f32; 3] = [0.8, 0.2, 0.1];

/// `square(16)` with coordinate pairs running from (0, 0) at its north-west
/// corner to (span, span) at its south-east one: u along +x, v along +z.
fn textured_square(span: f32) -> Model {
    Model {
        coordinates: vec![[0.0, 0.0], [0.0, span], [span, 0.0], [span, span]],
        ..square(16.0)
    }
}

/// The colour texture's four texels, row by row from the first stored row,
/// and the second texture's alphas, in the same order. The colour texture's
/// alpha is 0 where the second texture's is 0 and a texel must still show.
const COLOUR_TEXELS: [[u8; 4]; 4] = [
    [200, 40, 40, 0],
    [40, 200, 40, 255],
    [40, 40, 200, 128],
    [200, 200, 40, 255],
];
const SECOND_ALPHAS: [u8; 4] = [0, 255, 128, 64];

/// The stored value, 0 to 255, each texel shows before the light: the colour
/// texture's where the second alpha is 0, the army colour (0.8, 0.2, 0.1)
/// encoded (231.115, 123.555, 89.044) where it is 255, and the stored mix
/// t * (1 - a) + 255 * encode(c) * a between.
const SHOWN: [[f64; 3]; 4] = [
    [200.0, 40.0, 40.0],
    [231.115, 123.555, 89.044],
    [135.932, 81.941, 144.304],
    [207.809, 180.814, 52.309],
];

fn model_textures(
    filtering: Filtering,
    colour: &[[u8; 4]],
    second: &[[u8; 4]],
    side: (u32, u32),
) -> ModelTextures {
    ModelTextures {
        filtering,
        colour: vec![texture_level(side.0, side.1, colour)],
        second: vec![texture_level(side.0, side.1, second)],
    }
}

fn square_textures(filtering: Filtering) -> ModelTextures {
    let second: Vec<[u8; 4]> = SECOND_ALPHAS.iter().map(|&a| [9, 9, 9, a]).collect();
    model_textures(filtering, &COLOUR_TEXELS, &second, (2, 2))
}

/// The ground scene with `models` uploaded and the lit instance of model 0
/// at (32, 8, 32) in the army colour.
fn textured_scene(renderer: &mut Renderer, models: &[Model]) -> Camera {
    let camera = ground_scene(renderer);
    must(renderer.upload_models(models), "the set uploads");
    must(
        renderer.set_instances(&[at(0, [32.0, 8.0, 32.0], ARMY, Style::Lit)]),
        "the list is stored",
    );
    camera
}

/// The centres of the square's four texels, north-west first, row by row.
const CENTRES: [[f32; 3]; 4] = [
    [24.0, 8.0, 24.0],
    [40.0, 8.0, 24.0],
    [24.0, 8.0, 40.0],
    [40.0, 8.0, 40.0],
];

// REN-126
#[test]
fn conformance_gpu_textured_model_pixels_match_the_colour_function() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let camera = textured_scene(&mut renderer, &[textured_square(1.0)]);
        must(
            renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
            "the pair is accepted",
        );
        let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-square");
        for (centre, shown) in CENTRES.iter().zip(SHOWN) {
            let want = stored_pixel(shown, 0.86, format);
            let got = probe(&frame, &camera, *centre);
            assert!(
                near(got, want),
                "{format:?} at {centre:?}: {got:?}, want {want:?}"
            );
        }
    }
}

// REN-139
#[test]
fn conformance_gpu_textured_model_turns_the_normal_and_dims_only_the_army_part() {
    let half_turn = std::f32::consts::FRAC_PI_2;
    let tilted_model = Model {
        coordinates: vec![[0.5, 0.5]; 4],
        ..tilted()
    };
    let one = |colour: [u8; 4], alpha: u8| {
        model_textures(Filtering::Nearest, &[colour], &[[1, 2, 3, alpha]], (1, 1))
    };
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let camera = ground_scene(&mut renderer);
        must(
            renderer.upload_models(&[tilted_model.clone(), textured_square(1.0)]),
            "the set uploads",
        );
        // A tilted model at the scale 0.25 turned a quarter: the light
        // factor is 0.5464, as REN-053 works out; the stored mix of the
        // texel (200, 100, 50) and the army colour at the alpha 128 is
        // (215.618, 111.824, 69.598).
        must(
            renderer.set_model_textures(0, &one([200, 100, 50, 255], 128)),
            "the pair is accepted",
        );
        let lit_at = [32.0, 8.0, 32.0];
        let mut lit = at(0, lit_at, ARMY, Style::Lit);
        lit.transform = must(placement(lit_at, half_turn, 0.25, 0.0), "placement");
        must(renderer.set_instances(&[lit]), "the list is stored");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-tilted");
        let want = stored_pixel([215.618, 111.824, 69.598], 0.5464, format);
        let got = probe(&frame, &camera, lit_at);
        assert!(near(got, want), "{format:?} tilted: {got:?}, want {want:?}");
        // The instance's colour dimmed to 0.4 of the army's: (0.32, 0.08,
        // 0.04), stored (153.317, 79.893, 56.334). Where the second alpha is
        // 255 the pixel is that, and where it is 0 it is the colour texture's
        // (200, 100, 50), undimmed.
        let dimmed = [0.32, 0.08, 0.04];
        for (alpha, shown) in [(255, [153.317, 79.893, 56.334]), (0, [200.0, 100.0, 50.0])] {
            must(
                renderer.set_model_textures(1, &one([200, 100, 50, 255], alpha)),
                "the pair is accepted",
            );
            must(
                renderer.set_instances(&[at(1, lit_at, dimmed, Style::Lit)]),
                "the list is stored",
            );
            let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-dimmed");
            let want = stored_pixel(shown, 0.86, format);
            let got = probe(&frame, &camera, lit_at);
            assert!(
                near(got, want),
                "{format:?} dimmed, alpha {alpha}: {got:?}, want {want:?}"
            );
        }
    }
}

// REN-138
#[test]
fn conformance_gpu_textured_model_is_dimmed_whole_by_the_instance_factor() {
    // A square whose normals lie along the light, so the light factor is 1,
    // with the colour texel (200, 120, 60) and the army colour (0.9, 0.1,
    // 0.1) dimmed by 0.4, 0.7, and 1: the instance's colour is the army's
    // times the factor, and the factor dims the whole fragment once. Where
    // the second alpha is 0 the pixel is the texel's linear colour times the
    // factor; where it is 255 it is the dimmed army colour itself.
    let facing_light = Model {
        normals: vec![LIGHT_DIRECTION; 4],
        ..textured_square(1.0)
    };
    let army = [0.9_f32, 0.1, 0.1];
    let factors = [0.4_f32, 0.7, 1.0];
    // Rgba8UnormSrgb and Bgra8UnormSrgb read back the stored values, Unorm
    // the linear ones.
    let want = |alpha: u8, srgb: bool| -> [[f64; 3]; 3] {
        match (alpha, srgb) {
            (0, true) => [
                [132.0, 77.0, 37.0],
                [170.0, 101.0, 50.0],
                [200.0, 120.0, 60.0],
            ],
            (0, false) => [[59.0, 19.0, 5.0], [103.0, 34.0, 8.0], [147.0, 48.0, 12.0]],
            (_, true) => [
                [162.0, 56.0, 56.0],
                [208.0, 75.0, 75.0],
                [243.0, 89.0, 89.0],
            ],
            (_, false) => [[92.0, 10.0, 10.0], [161.0, 18.0, 18.0], [230.0, 26.0, 26.0]],
        }
    };
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let camera = ground_scene(&mut renderer);
        must(
            renderer.upload_models(std::slice::from_ref(&facing_light)),
            "the set uploads",
        );
        let lit_at = [32.0, 8.0, 32.0];
        for alpha in [0_u8, 255] {
            must(
                renderer.set_model_textures(
                    0,
                    &model_textures(
                        Filtering::Nearest,
                        &[[200, 120, 60, 255]],
                        &[[1, 2, 3, alpha]],
                        (1, 1),
                    ),
                ),
                "the pair is accepted",
            );
            for (factor, expected) in factors.iter().zip(want(alpha, format.is_srgb())) {
                let mut instance = at(0, lit_at, army.map(|c| c * factor), Style::Lit);
                instance.dimming = *factor;
                must(renderer.set_instances(&[instance]), "the list is stored");
                let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-dimmed-whole");
                let got = probe(&frame, &camera, lit_at);
                assert!(
                    near(got, expected),
                    "{format:?} factor {factor}, second alpha {alpha}: {got:?}, want {expected:?}"
                );
            }
        }
    }
}

// REN-128
#[test]
fn conformance_gpu_model_coordinates_are_used_as_stored_and_repeat() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        // Coordinates from 0 to 2 across the square: the 2 by 2 texture
        // shows twice across and down, texel (0, 0) at the north-west of
        // each repeat, v = 0 at the first stored row.
        let camera = textured_scene(&mut renderer, &[textured_square(2.0)]);
        must(
            renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
            "the pair is accepted",
        );
        let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-repeat");
        for row in 0..4_u8 {
            for column in 0..4_u8 {
                let at_point = [
                    20.0 + 8.0 * f32::from(column),
                    8.0,
                    20.0 + 8.0 * f32::from(row),
                ];
                let shown = SHOWN[usize::from(row % 2) * 2 + usize::from(column % 2)];
                let want = stored_pixel(shown, 0.86, format);
                let got = probe(&frame, &camera, at_point);
                assert!(
                    near(got, want),
                    "{format:?} repeat ({column}, {row}): {got:?}, want {want:?}"
                );
            }
        }
    }
}

// REN-129
#[test]
fn conformance_gpu_linear_filtering_blends_neighbouring_texels() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = textured_scene(&mut renderer, &[textured_square(1.0)]);
    // A second alpha of 0 everywhere: the colour texture alone. On the line
    // between the first two texels of the first row the filtered lookup is
    // their mean, (185, 55, 40), the nearest one a texel's own value.
    let second = [[0, 0, 0, 0]; 4];
    let plain = [
        [200, 40, 40, 255],
        [170, 70, 40, 255],
        [0, 0, 0, 255],
        [0, 0, 0, 255],
    ];
    must(
        renderer.set_model_textures(
            0,
            &model_textures(Filtering::Linear, &plain, &second, (2, 2)),
        ),
        "the pair is accepted",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-linear");
    let between = probe(&frame, &camera, [32.0, 8.0, 24.0]);
    let want = stored_pixel([185.0, 55.0, 40.0], 0.86, SRGB);
    assert!(near(between, want), "filtered: {between:?}, want {want:?}");
    must(
        renderer.set_model_textures(
            0,
            &model_textures(Filtering::Nearest, &plain, &second, (2, 2)),
        ),
        "the pair is accepted",
    );
    let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-nearest");
    let inside = probe(&frame, &camera, [28.0, 8.0, 24.0]);
    let want = stored_pixel([200.0, 40.0, 40.0], 0.86, SRGB);
    assert!(near(inside, want), "nearest: {inside:?}, want {want:?}");
}

// REN-127
#[test]
fn conformance_gpu_textured_model_is_lit_style_only_and_hidden_like_a_lit_one() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let camera = ground_scene(&mut renderer);
        let down = Model {
            indices: vec![0, 2, 1, 2, 3, 1],
            ..textured_square(1.0)
        };
        must(
            renderer.upload_models(&[textured_square(1.0), square(16.0), down]),
            "the set uploads",
        );
        must(
            renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
            "the pair is accepted",
        );
        must(
            renderer.set_model_textures(2, &square_textures(Filtering::Nearest)),
            "the pair is accepted",
        );
        // Model 0 lit at the centre: textured. Model 1, with no pairs, lit
        // to its north: REN-052's colour. Model 0 flat to its south: the
        // colour as given. Model 2, facing down and textured, lit to the
        // east, is not drawn, and model 0 lit below the ground to the west
        // is hidden by the ground.
        let list = [
            at(0, [32.0, 8.0, 32.0], ARMY, Style::Lit),
            at(1, [32.0, 8.0, 0.0], ARMY, Style::Lit),
            at(0, [32.0, 8.0, 64.0], ARMY, Style::Flat),
            at(2, [64.0, 8.0, 32.0], ARMY, Style::Lit),
            at(0, [0.0, -8.0, 32.0], ARMY, Style::Lit),
        ];
        must(renderer.set_instances(&list), "the list is stored");
        let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-styles");
        let textured = probe(&frame, &camera, [24.0, 8.0, 24.0]);
        let want = stored_pixel(SHOWN[0], 0.86, format);
        assert!(near(textured, want), "{format:?} textured: {textured:?}");
        let plain = probe(&frame, &camera, [32.0, 8.0, 0.0]);
        assert!(
            near(plain, expected(scaled(ARMY, 0.86), format)),
            "{format:?} a model without pairs is drawn as before: {plain:?}"
        );
        let flat = probe(&frame, &camera, [32.0, 8.0, 56.0]);
        assert!(
            near(flat, expected(ARMY, format)),
            "{format:?} a flat instance is flat: {flat:?}"
        );
        let ground_pixel = expected(GROUND, format);
        for (label, point) in [("culled", [60.0, 8.0, 32.0]), ("hidden", [4.0, 0.0, 32.0])] {
            let got = probe(&frame, &camera, point);
            assert!(
                near(got, ground_pixel),
                "{format:?} {label} shows the ground: {got:?}"
            );
        }
    }
}

// REN-127
#[test]
fn conformance_gpu_textured_instances_write_depth() {
    for format in FORMATS {
        let Some(mut renderer) = gpu(format) else {
            return;
        };
        let camera = ground_scene(&mut renderer);
        must(
            renderer.upload_models(&[textured_square(1.0)]),
            "the set uploads",
        );
        // The second alpha of 255 shows the instance's colour alone.
        let one = model_textures(
            Filtering::Nearest,
            &[[10, 10, 10, 255]],
            &[[0, 0, 0, 255]],
            (1, 1),
        );
        must(renderer.set_model_textures(0, &one), "the pair is accepted");
        // The nearer instance, 12 above the ground, is listed first and the
        // farther one, 8 above it, after it, over the same pixels: only the
        // depth write of the first keeps the farther one from being drawn
        // over it.
        let farther = [0.1, 0.6, 0.2];
        must(
            renderer.set_instances(&[
                at(0, [32.0, 12.0, 32.0], ARMY, Style::Lit),
                at(0, [32.0, 8.0, 32.0], farther, Style::Lit),
            ]),
            "the list is stored",
        );
        let frame = draw_frame(&mut renderer, &camera, SIZE, "textured-depth");
        // The army colour (0.8, 0.2, 0.1) encoded is (231.115, 123.555,
        // 89.044), lit at 0.86.
        let want = stored_pixel([231.115, 123.555, 89.044], 0.86, format);
        let got = probe(&frame, &camera, [32.0, 12.0, 32.0]);
        assert!(
            near(got, want),
            "{format:?} the nearer textured instance holds the pixel: {got:?}, want {want:?}"
        );
    }
}

// REN-120
#[test]
fn conformance_gpu_model_upload_refuses_bad_coordinates_and_changes_nothing() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = textured_scene(&mut renderer, &[textured_square(1.0)]);
    must(
        renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
        "the pair is accepted",
    );
    let before = draw_frame(&mut renderer, &camera, SIZE, "coordinates-before");
    let mut short = textured_square(1.0);
    short.coordinates.pop();
    assert!(
        matches!(
            renderer.upload_models(&[short]),
            Err(Error::ModelCoordinateCount {
                model: 0,
                vertices: 4,
                coordinates: 3
            })
        ),
        "a pair short is refused"
    );
    let mut wild = textured_square(1.0);
    wild.coordinates[3][0] = f32::NAN;
    assert!(
        matches!(
            renderer.upload_models(&[square(16.0), wild]),
            Err(Error::ModelCoordinateNonFinite {
                model: 1,
                vertex: 3
            })
        ),
        "a pair that is not finite is refused"
    );
    let after = draw_frame(&mut renderer, &camera, SIZE, "coordinates-after");
    assert!(
        before.pixels == after.pixels,
        "a refused set leaves the set, the list, and the textures"
    );
}

// REN-122
#[test]
fn conformance_gpu_refused_model_textures_change_nothing() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = textured_scene(&mut renderer, &[textured_square(1.0), square(16.0)]);
    must(
        renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
        "the pair is accepted",
    );
    let before = draw_frame(&mut renderer, &camera, SIZE, "refused-before");
    let mut broken = square_textures(Filtering::Nearest);
    broken.second[0].rgba.pop();
    let refusals = [
        (0, broken.clone()),
        (1, square_textures(Filtering::Nearest)),
        (2, square_textures(Filtering::Nearest)),
    ];
    let wants = [
        Error::Texture {
            item: TextureItem::ModelSecond(0),
            fault: TextureFault::Bytes {
                level: 0,
                expected: 16,
                found: 15,
            },
        },
        Error::ModelWithoutCoordinates { model: 1 },
        Error::ModelTextureIndex {
            model: 2,
            models: 2,
        },
    ];
    for ((model, textures), want) in refusals.iter().zip(&wants) {
        assert_eq!(
            renderer.set_model_textures(*model, textures).as_ref(),
            Err(want)
        );
    }
    let after = draw_frame(&mut renderer, &camera, SIZE, "refused-after");
    assert!(
        before.pixels == after.pixels,
        "a refused pair leaves the model's textures and everything else as they were"
    );
}

// REN-130
#[test]
fn conformance_gpu_textures_stay_until_a_new_set() {
    let Some(mut renderer) = gpu(SRGB) else {
        return;
    };
    let camera = textured_scene(&mut renderer, &[textured_square(1.0)]);
    must(
        renderer.set_model_textures(0, &square_textures(Filtering::Nearest)),
        "the pair is accepted",
    );
    let textured = stored_pixel(SHOWN[0], 0.86, SRGB);
    let shows = |renderer: &mut Renderer, label: &str| {
        let frame = draw_frame(renderer, &camera, SIZE, label);
        probe(&frame, &camera, CENTRES[0])
    };
    assert!(near(shows(&mut renderer, "stay-first"), textured));
    must(
        renderer.set_instances(&[at(0, [32.0, 8.0, 32.0], ARMY, Style::Lit)]),
        "a new list is stored",
    );
    assert!(
        near(shows(&mut renderer, "stay-list"), textured),
        "a new instance list leaves the textures"
    );
    let mesh = mesh_of(&ground());
    must(renderer.upload(&mesh, None), "the terrain uploads again");
    assert!(
        near(shows(&mut renderer, "stay-terrain"), textured),
        "the terrain's upload leaves the textures"
    );
    assert!(
        renderer
            .upload_models(&[Model {
                indices: vec![0, 1],
                ..textured_square(1.0)
            }])
            .is_err(),
        "a malformed set is refused"
    );
    assert!(
        near(shows(&mut renderer, "stay-refused"), textured),
        "a refused set leaves the textures"
    );
    must(
        renderer.upload_models(&[textured_square(1.0)]),
        "a new set uploads",
    );
    must(
        renderer.set_instances(&[at(0, [32.0, 8.0, 32.0], ARMY, Style::Lit)]),
        "the list is stored",
    );
    assert!(
        near(
            shows(&mut renderer, "stay-new-set"),
            expected(scaled(ARMY, 0.86), SRGB)
        ),
        "a new set drops the textures: its model is drawn lit in the army colour"
    );
}

/// Parses and validates the textured model module without an adapter.
fn check_textured_model_shader(source: &str) {
    use supercom_render::wgpu::naga::{
        ShaderStage,
        front::wgsl,
        valid::{Capabilities, ValidationFlags, Validator},
    };
    let module = must(wgsl::parse_str(source), "naga parses the shader");
    must(
        Validator::new(ValidationFlags::all(), Capabilities::default()).validate(&module),
        "naga validates the shader",
    );
    let entries: Vec<(&str, ShaderStage)> = module
        .entry_points
        .iter()
        .map(|entry| (entry.name.as_str(), entry.stage))
        .collect();
    assert_eq!(
        entries,
        [
            ("vs_textured_model", ShaderStage::Vertex),
            ("fs_textured_model", ShaderStage::Fragment)
        ],
        "two entry points"
    );
}

// REN-125
#[test]
fn render_textured_model_shader_source_is_a_fourth_module_assembled_from_the_constants() {
    let source = textured_model_shader_source();
    check_textured_model_shader(&source);
    for other in [
        shader_source(),
        model_shader_source(),
        textured_shader_source(),
    ] {
        assert!(
            !other.contains("vs_textured_model") && !other.contains("fs_textured_model"),
            "the other modules have no entry point of the fourth"
        );
    }
    for entry in ["vs_lit", "fs_lit", "vs_flat", "fs_flat", "vs_textured"] {
        assert!(
            !source.contains(&format!("fn {entry}(")),
            "the fourth module has no {entry}"
        );
    }
    for declaration in [
        "const LIGHT: vec3<f32> = vec3<f32>(-0.36, 0.8, -0.48);",
        "const AMBIENT: f32 = 0.3;",
    ] {
        assert!(
            source.lines().any(|line| line == declaration),
            "the source declares {declaration:?} on a line of its own"
        );
    }
    // The transfer function's numbers and the form of its linear segments:
    // the encoding multiplies by 12.92 and the decoding divides by it.
    for number in ["0.0031308", "0.04045", "12.92", "1.055", "0.055", "2.4"] {
        assert!(
            source.contains(number),
            "the source holds the transfer function's {number}"
        );
    }
    for form in ["v * 12.92", "v / 12.92"] {
        assert!(source.contains(form), "the linear segment is {form:?}");
    }
}
