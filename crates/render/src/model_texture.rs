//! The textures a model may carry and the pure rules of their colour: the
//! checks made before anything is created and the colour of a lit fragment
//! of a model that has them. Nothing here names a loader type.

use crate::{Error, Filtering, TextureLevel};

/// Sampled textures the textured model pass binds: the colour texture and
/// the second texture.
pub const MODEL_SAMPLED_TEXTURES: u32 = 2;

/// A model's two textures, as plain buffers.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelTextures {
    /// How both lookups filter.
    pub filtering: Filtering,
    /// The colour texture's levels, the largest first.
    pub colour: Vec<TextureLevel>,
    /// The second texture's levels, the largest first; only its alpha is
    /// read.
    pub second: Vec<TextureLevel>,
}

/// Checks `textures` for the model of index `model` of a set of `models`
/// models, of which the model holds coordinate pairs or not, against a
/// device whose largest 2D side is `max_side` and which allows `max_sampled`
/// sampled textures a shader stage, before anything is created.
///
/// # Errors
/// [`Error::ModelTextureIndex`], [`Error::ModelWithoutCoordinates`],
/// [`Error::TextureBinding`], then [`Error::Texture`] for the first level
/// fault of the colour texture and of the second texture, checked in that
/// order.
pub fn check_model_textures(
    _model: usize,
    _models: usize,
    _has_coordinates: bool,
    _textures: &ModelTextures,
    _max_side: u32,
    _max_sampled: u32,
) -> Result<(), Error> {
    Ok(())
}

/// The linear colour a lit fragment of a model with textures returns: the
/// colour texture's stored texel `texel` (its alpha unread) mixed with the
/// army colour `color` encoded, by the second texture's stored alpha, the
/// alpha of `second`, then multiplied by the light of `normal` and decoded.
#[must_use]
pub fn textured_model_color(
    _texel: [u8; 4],
    _second: [u8; 4],
    _color: [f32; 3],
    _normal: [f32; 3],
) -> [f32; 3] {
    [0.0; 3]
}
