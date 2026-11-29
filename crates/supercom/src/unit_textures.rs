//! The unit kinds' textures: which kinds are textured, the reading and
//! decoding of their two files, the hand-over to the renderer, and the
//! notice for the kinds drawn untextured.

use crate::units::Meshes;
use std::fmt;
use supercom_bp::Blueprint;
use supercom_render::{Error as RenderError, ModelTextures, Renderer};

/// Why a kind is drawn untextured.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Reason {
    /// The blueprint's first shader name is not a recorded family.
    FamilyUnrecorded(String),
    /// The blueprint holds no shader name, or could not be read.
    NoShaderName(String),
    /// A texture file could not be read.
    Missing {
        /// The path asked for.
        path: String,
        /// Why it failed.
        why: String,
    },
    /// A texture file the decoder refused.
    Refused {
        /// The path asked for.
        path: String,
        /// Why it failed.
        why: String,
    },
    /// The renderer refused the pair.
    Renderer(String),
}

/// What reading and decoding one texture file returned.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Fetch {
    /// Read and decoded.
    Ready,
    /// Not read; the reason.
    Missing(String),
    /// Read and not decoded; the reason.
    Refused(String),
}

/// Everything one kind's attempt returned, from which [`decide`] decides.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Attempt {
    /// The kind's lower-case id.
    pub kind: String,
    /// The blueprint's first shader name, or why there is none.
    pub family: Result<String, String>,
    /// The files tried in order, the colour texture first; empty when the
    /// family is not recorded.
    pub files: Vec<Fetch>,
    /// What the renderer answered, when the pair was handed over.
    pub handover: Option<Result<(), String>>,
}

/// Which kinds are textured and why each of the others is not, both in the
/// sorted order of the kinds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Decision {
    /// The textured kinds.
    pub textured: Vec<String>,
    /// The untextured kinds, each with its reason.
    pub untextured: Vec<(String, Reason)>,
}

/// What the model set's step did.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Outcome {
    /// The decision over the kinds.
    pub decision: Decision,
    /// Files opened through the reader, blueprints and textures.
    pub reads: usize,
    /// Bytes of every decoded level of every texture handed over or tried.
    pub bytes: u64,
}

/// The blueprint's first `ShaderName` inside `Display.Mesh.LODs`, in the
/// file's order.
///
/// # Errors
/// A sentence when the blueprint holds none.
pub fn family_of(_blueprint: &Blueprint) -> Result<String, String> {
    Err(String::new())
}

/// The paths of a kind's colour texture and second texture, by its
/// lower-case id.
#[must_use]
pub fn texture_paths(_kind: &str) -> [String; 2] {
    [String::new(), String::new()]
}

/// Decides, from what each kind's attempt returned, which kinds are textured
/// and why each other is not.
#[must_use]
pub fn decide(_attempts: &[Attempt]) -> Decision {
    Decision::default()
}

/// The notice for the untextured kinds, or `None` when there are none.
#[must_use]
pub fn notice(_untextured: &[(String, Reason)]) -> Option<String> {
    None
}

/// Reads and decodes each resolved kind's two textures through `read` and
/// offers them to `hand`, the model of the kind's index of the set and its
/// textures, for each kind of a recorded family; nothing else is read.
pub fn gather_units(
    _meshes: &Meshes,
    _read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    _hand: &mut dyn FnMut(usize, &ModelTextures) -> Result<(), RenderError>,
) -> Outcome {
    Outcome::default()
}

/// The model set's texture step: [`gather_units`] with the renderer's own
/// hand-over.
pub fn texture_units(
    meshes: &Meshes,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    renderer: &mut Renderer,
) -> Outcome {
    gather_units(meshes, read, &mut |model, textures| {
        renderer.set_model_textures(model, textures)
    })
}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FamilyUnrecorded(name) => write!(f, "family {name} is not recorded"),
            Self::NoShaderName(why) => write!(f, "no shader name: {why}"),
            Self::Missing { path, why } => write!(f, "cannot read {path}: {why}"),
            Self::Refused { path, why } => write!(f, "cannot decode {path}: {why}"),
            Self::Renderer(why) => write!(f, "the renderer refused the pair: {why}"),
        }
    }
}

#[cfg(test)]
mod tests;
