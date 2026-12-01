//! The textures a model may carry and the pure rules of their colour: the
//! checks made before anything is created and the colour of a lit fragment
//! of a model that has them. Nothing here names a loader type.

use crate::texture::check_levels;
use crate::{Error, Filtering, TextureItem, TextureLevel, srgb_encode, textured_color};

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
    model: usize,
    models: usize,
    has_coordinates: bool,
    textures: &ModelTextures,
    max_side: u32,
    max_sampled: u32,
) -> Result<(), Error> {
    if model >= models {
        return Err(Error::ModelTextureIndex { model, models });
    }
    if !has_coordinates {
        return Err(Error::ModelWithoutCoordinates { model });
    }
    if MODEL_SAMPLED_TEXTURES > max_sampled {
        return Err(Error::TextureBinding {
            needed: MODEL_SAMPLED_TEXTURES,
            limit: max_sampled,
        });
    }
    check_levels(TextureItem::ModelColour(model), &textures.colour, max_side)?;
    check_levels(TextureItem::ModelSecond(model), &textures.second, max_side)
}

/// The linear colour a lit fragment of a model with textures returns: the
/// colour texture's stored texel `texel` (its alpha unread) mixed with the
/// army colour `color` encoded, by the second texture's stored alpha, the
/// alpha of `second`, then multiplied by the light of `normal` and decoded,
/// and the whole dimmed by `dimming`, a factor above 0 that `color` was
/// dimmed by: the mix takes the army colour undimmed, `color / dimming`.
#[must_use]
pub fn textured_model_color(
    texel: [u8; 4],
    second: [u8; 4],
    color: [f32; 3],
    dimming: f32,
    normal: [f32; 3],
) -> [f32; 3] {
    let alpha = f32::from(second[3]) / 255.0;
    let stored: [f32; 3] = std::array::from_fn(|k| {
        let army = (color[k] / dimming).clamp(0.0, 1.0);
        f32::from(texel[k]) / 255.0 * (1.0 - alpha) + srgb_encode(army) * alpha
    });
    textured_color(stored, normal).map(|c| c * dimming)
}
