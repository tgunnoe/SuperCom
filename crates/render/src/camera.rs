//! The camera: a top-down strategy view that pans over the map and zooms
//! between a tilted close view and a straight-down strategic one. Its lens
//! is 65 degrees wide on every screen; its zoom's step, near end, and
//! pitch at the near end are the original's, measured (REN-161).
//!
//! The target's elevation falls with the zoom, from the map's highest
//! elevation at the far end to the drawn ground under it at the near end,
//! raised only as far as keeps the eye a world unit clear of the ground
//! near it; the eye sits south of and above the target, so north is up on
//! the screen and east is to the right. The view is built from the pitch
//! directly, so it is finite even looking straight down. The camera holds no
//! heights: each operation that moves the target or the distance takes the
//! terrain mesh and derives the elevation again.

use crate::{Error, TerrainMesh};
use std::f32::consts::FRAC_PI_2;

/// A pixel count as `f32`; frames are a few thousand pixels at most.
#[expect(
    clippy::cast_precision_loss,
    reason = "std has no lossless u32 to f32 conversion; sizes are far below 2^24"
)]
fn to_f32(n: u32) -> f32 {
    n as f32
}

/// The view's horizontal field in radians (65 degrees), held on every
/// screen and at every zoom (REN-009); the vertical tangent is the
/// horizontal one over the aspect ratio.
pub const LENS_WIDTH_RADIANS: f32 = 1.134_464_1;
/// Near end of the zoom range: the closest eye-to-target distance, in world
/// units, where the view is 5 world units wide at the target:
/// 5 / (2 tan 32.5 degrees) (REN-010).
pub const NEAR_DISTANCE: f32 = 3.924_214;
/// Pitch at the near end of the zoom range in radians (40 degrees); the
/// pitch is the angle of the view direction below the horizontal.
pub const NEAR_PITCH_RADIANS: f32 = 0.698_131_7;
/// The octaves one wheel line moves the distance: a line multiplies it by
/// 2 to this power, toward the near end by its negative (REN-010).
pub const OCTAVES_PER_LINE: f32 = 0.4;
/// The lines one fast step counts for.
pub const FAST_LINES: f32 = 4.0;

/// The least height the eye stands over the drawn ground within its
/// distance, in world units (REN-143).
pub const CLEARANCE: f32 = 1.0;
/// The passes that set the target for an anchor: fixed before the first
/// begins (REN-147).
const HOLD_PASSES: u32 = 4;
/// The time constant, in seconds, of the glide's step (REN-152).
pub const GLIDE_SECONDS: f32 = 0.08;

/// How close to the surface the cursor's ray's meeting point is found, in
/// world units along the ray (REN-146).
const MEETING_TOLERANCE: f32 = 0.01;

/// Safety factor on the near clip plane against the smallest depth a
/// visible vertex can have.
const NEAR_CLIP_SHARE: f32 = 0.5;
/// Safety factor on the far clip plane over the largest distance a visible
/// vertex can have.
const FAR_CLIP_MARGIN: f32 = 1.1;

/// How fast a zoom step moves.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZoomSpeed {
    /// One line per step.
    Normal,
    /// [`FAST_LINES`] lines per step.
    Fast,
}

/// A place on the ground the cursor first pointed at, and the pixel it was
/// pointed at in a frame of `frame` pixels (REN-147). The camera keeps none:
/// a caller holds it across the steps of one gesture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Anchor {
    /// The place `[x, y, z]` in world units.
    pub place: [f32; 3],
    /// The cursor's pixel `[x, y]` in the frame.
    pub pixel: [f32; 2],
    /// The frame's size in pixels, width and height.
    pub frame: (u32, u32),
}

/// A top-down strategy camera over one map. See the module documentation
/// for its geometry; docs/specs/render.md fixes its numbers.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    width: f32,
    height: f32,
    lowest: f32,
    highest: f32,
    aspect: f32,
    far: f32,
    distance: f32,
    x: f32,
    z: f32,
    /// The target's elevation, derived from the ground by the operation
    /// that last moved the target or the distance.
    target_y: f32,
    /// The eye's clearance within its distance, the lesser of the actual
    /// one and the distance, as of the same derivation.
    clearance: f32,
}

/// The tangent of half the horizontal field, across the screen at unit
/// depth.
fn half_tangent() -> f32 {
    (LENS_WIDTH_RADIANS / 2.0).tan()
}

/// The distance at which an extent fits the view looking straight down with
/// the target at its centre.
fn strategic_distance(width: f32, height: f32, aspect: f32) -> Result<f32, Error> {
    let tan_half = half_tangent();
    let (across, down) = (width / 2.0 / tan_half, height / 2.0 * aspect / tan_half);
    if !(across.is_finite() && down.is_finite()) {
        return Err(Error::BadExtent { width, height });
    }
    let far = across.max(down);
    if !far.is_finite() {
        return Err(Error::BadAspect { aspect });
    }
    if far <= NEAR_DISTANCE {
        return Err(Error::ExtentTooSmall { width, height });
    }
    Ok(far)
}

fn positive_finite(v: f32) -> bool {
    v.is_finite() && v > 0.0
}

/// Product of two column-major matrices, `a` times `b`.
fn multiply(a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]) -> [[f32; 4]; 4] {
    let mut out = [[0.0; 4]; 4];
    for (c, column) in out.iter_mut().enumerate() {
        for (r, cell) in column.iter_mut().enumerate() {
            *cell = (0..4).map(|k| a[k][r] * b[c][k]).sum();
        }
    }
    out
}

/// The most halvings a bisection along a ray makes: the interval of two
/// `f32` values halves to adjacent values in far fewer.
const BISECTION_LIMIT: u32 = 160;

/// The number of steps of `step` that reach `reach`, fixed before the march
/// begins.
#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "the quotient is non-negative and the cast saturates"
)]
fn sample_count(reach: f32, step: f32) -> u32 {
    (reach / step).ceil() as u32
}

/// The end of `[open, shut]` that holds after halving until the interval is
/// [`MEETING_TOLERANCE`] / 2 wide or its ends are adjacent `f32` values,
/// where `shut_is` holds at `shut` and not at `open`.
fn bisect(mut open: f32, mut shut: f32, shut_is: &dyn Fn(f32) -> bool) -> f32 {
    for _ in 0..BISECTION_LIMIT {
        let middle = f32::midpoint(open, shut);
        if shut - open <= MEETING_TOLERANCE / 2.0 || middle <= open || middle >= shut {
            break;
        }
        if shut_is(middle) {
            shut = middle;
        } else {
            open = middle;
        }
    }
    shut
}

impl Camera {
    /// A camera over a map of the given extent and elevation range, at the
    /// strategic view: the target at the centre, the distance at the far
    /// end of the zoom range.
    ///
    /// `width` and `height` are the extent along x and z in world units,
    /// `lowest` and `highest` the lowest and highest vertex elevations in
    /// world units, and `aspect` the screen's width over its height.
    ///
    /// # Errors
    /// [`Error::BadExtent`] for an extent that is not finite and positive or
    /// so large that its strategic distance is not finite,
    /// [`Error::BadAspect`] for an aspect ratio that is not finite and
    /// positive, [`Error::BadElevationRange`] for an elevation that is not
    /// finite or a highest below the lowest, and [`Error::ExtentTooSmall`]
    /// for an extent whose strategic view is no farther than
    /// [`NEAR_DISTANCE`].
    pub fn new(
        width: f32,
        height: f32,
        lowest: f32,
        highest: f32,
        aspect: f32,
    ) -> Result<Self, Error> {
        if !(positive_finite(width) && positive_finite(height)) {
            return Err(Error::BadExtent { width, height });
        }
        if !positive_finite(aspect) {
            return Err(Error::BadAspect { aspect });
        }
        if !(lowest.is_finite() && highest.is_finite() && (highest - lowest).is_finite())
            || highest < lowest
        {
            return Err(Error::BadElevationRange { lowest, highest });
        }
        let far = strategic_distance(width, height, aspect)?;
        Ok(Self {
            width,
            height,
            lowest,
            highest,
            aspect,
            far,
            distance: far,
            x: width / 2.0,
            z: height / 2.0,
            target_y: highest,
            // At the far end the eye stands its distance over the highest
            // vertex, so no ground is nearer than the distance.
            clearance: far,
        })
    }

    /// A camera over `mesh`'s extent and elevation range.
    ///
    /// # Errors
    /// As [`Camera::new`].
    pub fn for_mesh(mesh: &TerrainMesh, aspect: f32) -> Result<Self, Error> {
        Self::new(mesh.width, mesh.height, mesh.lowest, mesh.highest, aspect)
    }

    /// Zooms by `steps` steps of `speed`, each multiplying the distance by
    /// 2 to the power [`OCTAVES_PER_LINE`] times the step's lines; a
    /// positive number zooms toward the strategic end, a fractional one by
    /// that fraction of a step. The distance clamps to the range and the
    /// target re-clamps to the region the new distance allows. A step count
    /// that is not finite is ignored.
    pub fn zoom(&mut self, ground: &TerrainMesh, steps: f32, speed: ZoomSpeed) {
        self.zoom_toward(ground, steps, speed, None);
    }

    /// Zooms as [`Camera::zoom`] does and, on a step toward the near end
    /// with an anchor, sets the target so that the ray through the anchor's
    /// pixel meets the anchor's place (REN-147).
    pub fn zoom_toward(
        &mut self,
        ground: &TerrainMesh,
        steps: f32,
        speed: ZoomSpeed,
        anchor: Option<Anchor>,
    ) {
        if !steps.is_finite() {
            return;
        }
        let lines = match speed {
            ZoomSpeed::Normal => 1.0,
            ZoomSpeed::Fast => FAST_LINES,
        };
        self.distance = (self.distance * (steps * lines * OCTAVES_PER_LINE).exp2())
            .clamp(NEAR_DISTANCE, self.far);
        self.clamp_target();
        self.settle(ground);
        if steps < 0.0
            && let Some(anchor) = anchor
        {
            self.hold(ground, &anchor);
        }
    }

    /// Sets the target so the ray through the anchor's pixel meets the
    /// anchor's place, in [`HOLD_PASSES`] passes. Each pass solves the
    /// target's x and z on the plane through the place for the elevation the
    /// previous pass settled, clamps them, and settles the elevation again,
    /// because the ground under the new target moves the eye; the fourth
    /// pass stands whatever remains. An anchor that is not a place, or whose
    /// ray does not fall to the plane, leaves the target as it is.
    fn hold(&mut self, ground: &TerrainMesh, anchor: &Anchor) {
        for _ in 0..HOLD_PASSES {
            if !self.aim_at(anchor) {
                return;
            }
            self.clamp_target();
            self.settle(ground);
        }
    }

    /// Moves the target's x and z so the ray through the anchor's pixel
    /// meets the horizontal plane through the anchor at its x and z, for the
    /// current distance and elevation; false when the anchor is not a place
    /// in its frame or its ray never falls to the plane.
    fn aim_at(&mut self, anchor: &Anchor) -> bool {
        let (width, height) = (to_f32(anchor.frame.0), to_f32(anchor.frame.1));
        let [px, py] = anchor.pixel;
        let [ax, ay, az] = anchor.place;
        if anchor.frame.0 == 0
            || anchor.frame.1 == 0
            || !(px.is_finite() && py.is_finite())
            || !(ax.is_finite() && ay.is_finite() && az.is_finite())
            || !(0.0..=width).contains(&px)
            || !(0.0..=height).contains(&py)
        {
            return false;
        }
        let (sin, cos) = self.pitch().sin_cos();
        let tan_half = half_tangent();
        let across = (2.0 * px / width - 1.0) * tan_half;
        let up = (1.0 - 2.0 * py / height) * tan_half / self.aspect;
        let direction = [across, -sin + up * cos, -cos - up * sin];
        // The eye stands over the plane by this much; the ray covers it in
        // `reach` times the direction's fall.
        let over = self.target_y + self.distance * sin - ay;
        let reach = over / -direction[1];
        if !(direction[1] < 0.0 && reach.is_finite() && reach >= 0.0) {
            return false;
        }
        self.x = ax - reach * direction[0];
        self.z = az - reach * direction[2] - self.distance * cos;
        true
    }

    /// Moves the target by `dx` along x and `dz` along z, in world units,
    /// then clamps it to the region the current distance allows. An offset
    /// that is not finite is ignored.
    pub fn pan(&mut self, ground: &TerrainMesh, dx: f32, dz: f32) {
        if !(dx.is_finite() && dz.is_finite()) {
            return;
        }
        self.x += dx;
        self.z += dz;
        self.clamp_target();
        self.settle(ground);
    }

    /// Sets the aspect ratio (screen width over height), recomputing the
    /// zoom range and re-clamping the distance and the target.
    ///
    /// # Errors
    /// [`Error::BadAspect`] for an aspect ratio that is not finite and
    /// positive, or [`Error::ExtentTooSmall`] when the new range is empty;
    /// the camera is unchanged.
    pub fn set_aspect(&mut self, ground: &TerrainMesh, aspect: f32) -> Result<(), Error> {
        if !positive_finite(aspect) {
            return Err(Error::BadAspect { aspect });
        }
        self.far = strategic_distance(self.width, self.height, aspect)?;
        self.aspect = aspect;
        self.distance = self.distance.clamp(NEAR_DISTANCE, self.far);
        self.clamp_target();
        self.settle(ground);
        Ok(())
    }

    /// Goes to the strategic view: the target at the map's centre and the
    /// distance at the far end of the zoom range.
    pub fn go_strategic(&mut self, ground: &TerrainMesh) {
        self.distance = self.far;
        self.x = self.width / 2.0;
        self.z = self.height / 2.0;
        self.settle(ground);
    }

    /// Moves this camera toward `goal` for `seconds`: the distance and the
    /// target's x and z each close the same fraction, `1 - exp(-seconds /
    /// GLIDE_SECONDS)`, of what remains, and the elevation is derived from
    /// the ground. A time that is not finite or not positive changes
    /// nothing.
    pub fn approach(&mut self, ground: &TerrainMesh, goal: &Camera, seconds: f32) {
        if !(seconds.is_finite() && seconds > 0.0) {
            return;
        }
        let fraction = 1.0 - (-seconds / GLIDE_SECONDS).exp();
        let toward = |from: f32, to: f32| {
            let moved = from + (to - from) * fraction;
            moved.clamp(from.min(to), from.max(to))
        };
        self.distance = toward(self.distance, goal.distance).clamp(NEAR_DISTANCE, self.far);
        self.x = toward(self.x, goal.x);
        self.z = toward(self.z, goal.z);
        self.settle(ground);
    }

    /// The point where the ray from the eye through `pixel` of a frame of
    /// `frame` pixels meets the drawn surface inside the extent. The ray is
    /// sampled every half of the smaller side of a cell, or every
    /// [`MEETING_TOLERANCE`] where half a cell is less, over a number of
    /// steps fixed before it starts, and the first sample at or below the
    /// surface is refined by bisection to within [`MEETING_TOLERANCE`] along
    /// the ray or to the spacing of `f32` there, whichever is wider, so a
    /// rise narrower than one step that the ray crosses between two samples
    /// may be passed. A ray that enters the extent below the surface has no
    /// point, and one that enters above it keeps the meeting it finds;
    /// `None` for a pixel that is not finite or lies outside the frame, a
    /// frame with a side of zero, and a ray that leaves the extent or falls
    /// below the map's lowest elevation before it meets the surface.
    #[must_use]
    pub fn cursor_ground(
        &self,
        ground: &TerrainMesh,
        pixel: [f32; 2],
        frame: (u32, u32),
    ) -> Option<[f32; 3]> {
        let (width, height) = (to_f32(frame.0), to_f32(frame.1));
        let [px, py] = pixel;
        if frame.0 == 0
            || frame.1 == 0
            || !(px.is_finite() && py.is_finite())
            || !(0.0..=width).contains(&px)
            || !(0.0..=height).contains(&py)
        {
            return None;
        }
        let (sin, cos) = self.pitch().sin_cos();
        let tan_half = half_tangent();
        let (across, up) = (
            (2.0 * px / width - 1.0) * tan_half,
            (1.0 - 2.0 * py / height) * tan_half / self.aspect,
        );
        // The view direction is north and down by the pitch, the screen's
        // up is its tilt, and right is +x.
        let direction = [across, -sin + up * cos, -cos - up * sin];
        let length = (direction[0].powi(2) + direction[1].powi(2) + direction[2].powi(2)).sqrt();
        let direction = direction.map(|c| c / length);
        if direction[1] >= 0.0 {
            return None;
        }
        let eye = self.eye();
        let at = |t: f32| {
            [
                eye[0] + t * direction[0],
                eye[1] + t * direction[1],
                eye[2] + t * direction[2],
            ]
        };
        // The ray's height over the drawn surface at `t`: none outside the
        // extent, at or below 0 on or under the surface.
        let over = |t: f32| {
            let p = at(t);
            ground.height_at(p[0], p[2]).map(|h| p[1] - h)
        };
        let reach = ((eye[1] - ground.lowest) / -direction[1]).max(0.0);
        let cell = (ground.width / to_f32(ground.columns)).min(ground.height / to_f32(ground.rows));
        let step = (cell / 2.0).max(MEETING_TOLERANCE);
        let mut before: Option<(f32, Option<f32>)> = None;
        for k in 0..=sample_count(reach, step) {
            let t = (to_f32(k) * step).min(reach);
            let here = over(t);
            if here.is_some_and(|height| height <= 0.0) {
                // The ray is at or under the surface: it has a point only
                // when the sample before it was over the surface, or outside
                // the extent with the ray entering over the surface.
                let (mut open, shut) = before?;
                if shut.is_none() {
                    let entry = bisect(open, t, &|m| over(m).is_some());
                    if over(entry)? <= 0.0 {
                        return None;
                    }
                    open = entry;
                }
                return Some(at(bisect(open, t, &|m| {
                    over(m).is_some_and(|height| height <= 0.0)
                })));
            }
            before = Some((t, here));
        }
        None
    }

    /// The target `[x, y, z]` in world units; y is the elevation REN-142
    /// derives from the ground.
    #[must_use]
    pub fn target(&self) -> [f32; 3] {
        [self.x, self.target_y, self.z]
    }

    /// The eye `[x, y, z]` in world units: above and south of the target.
    #[must_use]
    pub fn eye(&self) -> [f32; 3] {
        let (sin, cos) = self.pitch().sin_cos();
        [
            self.x,
            self.target_y + self.distance * sin,
            self.z + self.distance * cos,
        ]
    }

    /// The eye-to-target distance in world units, within
    /// [`Camera::zoom_range`].
    #[must_use]
    pub fn distance(&self) -> f32 {
        self.distance
    }

    /// The zoom range `(near, far)` of distances, in world units. The far
    /// end is the strategic view for the current aspect ratio.
    #[must_use]
    pub fn zoom_range(&self) -> (f32, f32) {
        (NEAR_DISTANCE, self.far)
    }

    /// The pitch in radians, the angle of the view direction below the
    /// horizontal: a quarter turn at the far end, [`NEAR_PITCH_RADIANS`] at
    /// the near end, linear in the logarithm of the distance between.
    #[must_use]
    pub fn pitch(&self) -> f32 {
        let share = ((self.distance / NEAR_DISTANCE).ln() / (self.far / NEAR_DISTANCE).ln())
            .clamp(0.0, 1.0);
        NEAR_PITCH_RADIANS + (FRAC_PI_2 - NEAR_PITCH_RADIANS) * share
    }

    /// The clip planes `(near, far)` as distances along the view direction,
    /// in world units, for the current distance: every vertex of the map
    /// inside the view has a depth between them.
    #[must_use]
    pub fn clip_planes(&self) -> (f32, f32) {
        let (sin, cos) = self.pitch().sin_cos();
        let tan_half = half_tangent();
        // No ground within the eye's distance is nearer to the eye than the
        // clearance, and a vertex in the view has a depth of at least its
        // distance times the cosine of the angle from the axis to a corner
        // ray.
        let cos_corner =
            1.0 / (1.0 + tan_half * tan_half * (1.0 + 1.0 / (self.aspect * self.aspect))).sqrt();
        let nearest = self.clearance * cos_corner;
        let diagonal = self.width.hypot(self.height);
        let farthest = (diagonal + self.distance * cos)
            .hypot(self.distance * sin + (self.highest - self.lowest));
        (NEAR_CLIP_SHARE * nearest, FAR_CLIP_MARGIN * farthest)
    }

    /// The combined view-projection matrix.
    ///
    /// `m[c][r]` is row `r` of column `c`; a world point maps to clip space
    /// as the matrix times the column vector `(x, y, z, 1)`; and the array's
    /// memory layout equals WGSL's `mat4x4<f32>`. Clip space has y up and
    /// depth 0 at the near clip plane and 1 at the far clip plane.
    #[must_use]
    pub fn view_projection(&self) -> [[f32; 4]; 4] {
        let (near, far) = self.clip_planes();
        let (sin, cos) = self.pitch().sin_cos();
        let eye = self.eye();
        let tan_half = half_tangent();

        // The camera's basis: right is +x, forward looks north and down by
        // the pitch, and up completes a right-handed frame.
        let view = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, cos, sin, 0.0],
            [0.0, -sin, cos, 0.0],
            [
                -eye[0],
                -(cos * eye[1] - sin * eye[2]),
                -(sin * eye[1] + cos * eye[2]),
                1.0,
            ],
        ];
        let depth_scale = far / (near - far);
        let projection = [
            [1.0 / tan_half, 0.0, 0.0, 0.0],
            [0.0, self.aspect / tan_half, 0.0, 0.0],
            [0.0, 0.0, depth_scale, -1.0],
            [0.0, 0.0, near * depth_scale, 0.0],
        ];
        multiply(&projection, &view)
    }

    /// How far the distance is toward the near end: 0 at the far end, 1 at
    /// the near end.
    fn nearness(&self) -> f32 {
        ((self.far - self.distance) / (self.far - NEAR_DISTANCE)).clamp(0.0, 1.0)
    }

    /// Derives the target's elevation and the eye's clearance from `ground`:
    /// the highest elevation at the far end falling to the ground under the
    /// target at the near end, raised, never lowered, to leave the eye
    /// [`CLEARANCE`] over the ground within its distance.
    fn settle(&mut self, ground: &TerrainMesh) {
        let nearness = self.nearness();
        let (sin, cos) = self.pitch().sin_cos();
        let under = ground.height_at(self.x, self.z).unwrap_or(self.highest);
        let mut target_y = under * nearness + self.highest * (1.0 - nearness);
        let (eye_x, eye_z) = (self.x, self.z + self.distance * cos);
        let rise = self.distance * sin;
        // An eye a whole distance over the map's highest vertex has the
        // distance itself as its clearance, and the query would say so.
        let early = target_y + rise - ground.highest >= self.distance;
        let highest_near = if early {
            None
        } else {
            ground.highest_within(eye_x, eye_z, self.distance)
        };
        let clearance = match highest_near {
            Some(m) => {
                target_y = target_y.max(m + CLEARANCE - rise);
                (target_y + rise - m).min(self.distance)
            }
            None => self.distance,
        };
        self.target_y = target_y;
        self.clearance = clearance;
    }

    /// Clamps the target to the extent scaled about its centre by
    /// [`Camera::nearness`]: the whole extent at the near end, the centre
    /// alone at the far end.
    fn clamp_target(&mut self) {
        let reach = self.nearness();
        let (half_x, half_z) = (self.width / 2.0, self.height / 2.0);
        self.x = self
            .x
            .clamp(half_x - half_x * reach, half_x + half_x * reach);
        self.z = self
            .z
            .clamp(half_z - half_z * reach, half_z + half_z * reach);
    }
}
