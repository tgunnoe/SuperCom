//! The WGSL source of the textured model pipeline, a fourth module apart
//! from the first light module of `shader.rs`, the models' of
//! `model_shader.rs`, and the textured terrain's of `textured_shader.rs`.

use crate::{AMBIENT, LIGHT_DIRECTION};

/// The shader with `$` markers where the Rust constants go; WGSL has no
/// `$`, so a marker left unreplaced fails to compile rather than shading
/// wrong. Group 1 holds the model's colour texture, its second texture, and
/// the one sampler both are read through; the coordinate pair is a vertex
/// buffer of its own at location 7. Both textures are sampled in uniform
/// control flow with the same coordinate, which is used as stored.
const TEMPLATE: &str = "
struct Frame {
    view_projection: mat4x4<f32>,
    range: vec4<f32>,
}
@group(0) @binding(0) var<uniform> frame: Frame;

@group(1) @binding(0) var colour_texture: texture_2d<f32>;
@group(1) @binding(1) var second_texture: texture_2d<f32>;
@group(1) @binding(2) var unit_sampler: sampler;

const LIGHT: vec3<f32> = $LIGHT;
const AMBIENT: f32 = $AMBIENT;

struct UnitVertex {
    @location(0) position: vec3<f32>,
    @location(1) normal: vec3<f32>,
    @location(7) coordinate: vec2<f32>,
}

struct Placed {
    @location(2) column_0: vec4<f32>,
    @location(3) column_1: vec4<f32>,
    @location(4) column_2: vec4<f32>,
    @location(5) column_3: vec4<f32>,
    @location(6) color: vec3<f32>,
    @location(8) dimming: f32,
}

struct UnitFragment {
    @builtin(position) clip: vec4<f32>,
    @location(0) normal: vec3<f32>,
    @location(1) color: vec3<f32>,
    @location(2) coordinate: vec2<f32>,
    @location(3) dimming: f32,
}

@vertex
fn vs_textured_model(vertex: UnitVertex, placed: Placed) -> UnitFragment {
    var out: UnitFragment;
    let transform = mat4x4<f32>(placed.column_0, placed.column_1, placed.column_2, placed.column_3);
    out.clip = frame.view_projection * (transform * vec4<f32>(vertex.position, 1.0));
    let turn = mat3x3<f32>(placed.column_0.xyz, placed.column_1.xyz, placed.column_2.xyz);
    out.normal = normalize(turn * vertex.normal);
    out.color = placed.color;
    out.coordinate = vertex.coordinate;
    out.dimming = placed.dimming;
    return out;
}

fn srgb_encode(v: vec3<f32>) -> vec3<f32> {
    let low = v * 12.92;
    let high = 1.055 * pow(max(v, vec3<f32>(0.0031308)), vec3<f32>(1.0 / 2.4)) - vec3<f32>(0.055);
    return select(high, low, v <= vec3<f32>(0.0031308));
}

fn srgb_decode(v: vec3<f32>) -> vec3<f32> {
    let low = v / 12.92;
    let high = pow((v + vec3<f32>(0.055)) / 1.055, vec3<f32>(2.4));
    return select(high, low, v <= vec3<f32>(0.04045));
}

@fragment
fn fs_textured_model(fragment: UnitFragment) -> @location(0) vec4<f32> {
    let texel = textureSample(colour_texture, unit_sampler, fragment.coordinate).rgb;
    let alpha = textureSample(second_texture, unit_sampler, fragment.coordinate).a;
    let army = clamp(fragment.color / fragment.dimming, vec3<f32>(0.0), vec3<f32>(1.0));
    let stored = texel * (1.0 - alpha) + srgb_encode(army) * alpha;
    let facing = max(dot(normalize(fragment.normal), LIGHT), 0.0);
    let light = AMBIENT + (1.0 - AMBIENT) * facing;
    let lit = clamp(stored * light, vec3<f32>(0.0), vec3<f32>(1.0));
    return vec4<f32>(clamp(fragment.dimming * srgb_decode(lit), vec3<f32>(0.0), vec3<f32>(1.0)), 1.0);
}
";

/// The WGSL source of the textured lit model pipeline, with the light
/// direction and the ambient share written in from the crate's Rust
/// constants. Its entry points are `vs_textured_model` and
/// `fs_textured_model`.
#[must_use]
pub fn textured_model_shader_source() -> String {
    TEMPLATE
        .replace(
            "$LIGHT",
            &format!(
                "vec3<f32>({:?}, {:?}, {:?})",
                LIGHT_DIRECTION[0], LIGHT_DIRECTION[1], LIGHT_DIRECTION[2]
            ),
        )
        .replace("$AMBIENT", &format!("{AMBIENT:?}"))
}
