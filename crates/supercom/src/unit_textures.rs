//! The unit kinds' textures: which kinds are textured, the reading and
//! decoding of their two files, the hand-over to the renderer, and the
//! notice for the kinds drawn untextured.

use crate::units::Meshes;
use std::fmt;
use supercom_bp::Blueprint;
use supercom_render::{Error as RenderError, Filtering, ModelTextures, Renderer, TextureLevel};

/// The shader families of the original whose colour function is recorded,
/// matched as stored. `Aeon` is the stored name of a shader family, which the
/// original gives the name of a faction.
const FAMILIES: [&str; 3] = ["Unit", "Insect", "Aeon"];

/// The binary's lookups are filtered, with the levels.
const RUN_FILTERING: Filtering = Filtering::Linear;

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
pub fn family_of(blueprint: &Blueprint) -> Result<String, String> {
    let lods = blueprint
        .body
        .get("Display")
        .and_then(|display| display.get("Mesh"))
        .and_then(|mesh| mesh.get("LODs"))
        .ok_or("the blueprint holds no Display.Mesh.LODs")?;
    lods.entries()
        .iter()
        .find_map(|(_, level)| level.get("ShaderName")?.as_str().map(str::to_owned))
        .ok_or_else(|| "the blueprint holds no ShaderName".to_owned())
}

/// The paths of a kind's colour texture and second texture, by its
/// lower-case id.
#[must_use]
pub fn texture_paths(kind: &str) -> [String; 2] {
    ["albedo", "specteam"].map(|file| format!("units/{kind}/{kind}_{file}.dds"))
}

/// Decides, from what each kind's attempt returned, which kinds are textured
/// and why each other is not.
#[must_use]
pub fn decide(attempts: &[Attempt]) -> Decision {
    let mut sorted: Vec<&Attempt> = attempts.iter().collect();
    sorted.sort_by(|a, b| a.kind.cmp(&b.kind));
    let mut decision = Decision::default();
    for attempt in sorted {
        match reason_of(attempt) {
            None => decision.textured.push(attempt.kind.clone()),
            Some(reason) => decision.untextured.push((attempt.kind.clone(), reason)),
        }
    }
    decision
}

fn reason_of(attempt: &Attempt) -> Option<Reason> {
    let family = match &attempt.family {
        Err(why) => return Some(Reason::NoShaderName(why.clone())),
        Ok(name) => name,
    };
    if !FAMILIES.contains(&family.as_str()) {
        return Some(Reason::FamilyUnrecorded(family.clone()));
    }
    let paths = texture_paths(&attempt.kind);
    for (fetch, path) in attempt.files.iter().zip(paths) {
        match fetch {
            Fetch::Ready => {}
            Fetch::Missing(why) => {
                return Some(Reason::Missing {
                    path,
                    why: why.clone(),
                });
            }
            Fetch::Refused(why) => {
                return Some(Reason::Refused {
                    path,
                    why: why.clone(),
                });
            }
        }
    }
    match &attempt.handover {
        Some(Ok(())) if attempt.files.len() == 2 => None,
        Some(Err(why)) => Some(Reason::Renderer(why.clone())),
        _ => Some(Reason::Renderer("the pair was not handed over".to_owned())),
    }
}

/// The notice for the untextured kinds, or `None` when there are none.
#[must_use]
pub fn notice(untextured: &[(String, Reason)]) -> Option<String> {
    if untextured.is_empty() {
        return None;
    }
    let count = untextured.len();
    let plural = if count == 1 { "" } else { "s" };
    let kinds: Vec<String> = untextured
        .iter()
        .map(|(kind, reason)| format!("{kind} ({reason})"))
        .collect();
    Some(format!(
        "supercom: {count} unit kind{plural} drawn untextured: {}",
        kinds.join("; ")
    ))
}

/// Reads and decodes one texture file: its levels, or what failed.
fn fetch(
    path: &str,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
) -> Result<Vec<TextureLevel>, Fetch> {
    let bytes = read(path).map_err(Fetch::Missing)?;
    let decoded =
        supercom_dds::decode(&bytes).map_err(|error| Fetch::Refused(error.to_string()))?;
    Ok(decoded
        .into_iter()
        .map(|level| TextureLevel {
            width: level.width,
            height: level.height,
            rgba: level.rgba,
        })
        .collect())
}

fn level_bytes(levels: &[TextureLevel]) -> u64 {
    levels
        .iter()
        .map(|level| u64::try_from(level.rgba.len()).unwrap_or(u64::MAX))
        .sum()
}

/// What one kind's blueprint, read through `read`, names.
fn family_read(
    kind: &str,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    reads: &mut usize,
) -> Result<String, String> {
    *reads += 1;
    let bytes = read(&format!("units/{kind}/{kind}_unit.bp"))
        .map_err(|why| format!("the blueprint cannot be read: {why}"))?;
    let parsed = supercom_bp::parse_bytes(&bytes)
        .map_err(|error| format!("the blueprint does not parse: {error}"))?;
    family_of(&parsed)
}

/// Reads and decodes each resolved kind's two textures through `read` and
/// offers them to `hand`, the model of the kind's index of the set and its
/// textures, for each kind of a recorded family; nothing else is read.
pub fn gather_units(
    meshes: &Meshes,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>, String>,
    hand: &mut dyn FnMut(usize, &ModelTextures) -> Result<(), RenderError>,
) -> Outcome {
    let (mut reads, mut bytes) = (0, 0);
    let mut attempts = Vec::new();
    for (index, mesh) in meshes.iter() {
        let mut attempt = Attempt {
            kind: mesh.kind.clone(),
            family: family_read(&mesh.kind, read, &mut reads),
            files: Vec::new(),
            handover: None,
        };
        if attempt
            .family
            .as_deref()
            .is_ok_and(|name| FAMILIES.contains(&name))
        {
            let mut levels = Vec::new();
            for path in texture_paths(&mesh.kind) {
                reads += 1;
                match fetch(&path, read) {
                    Ok(got) => {
                        bytes += level_bytes(&got);
                        attempt.files.push(Fetch::Ready);
                        levels.push(got);
                    }
                    Err(failed) => {
                        attempt.files.push(failed);
                        break;
                    }
                }
            }
            if let (Some(second), Some(colour)) = (levels.pop(), levels.pop()) {
                let textures = ModelTextures {
                    filtering: RUN_FILTERING,
                    colour,
                    second,
                };
                attempt.handover = Some(hand(index, &textures).map_err(|error| error.to_string()));
            }
        }
        attempts.push(attempt);
    }
    Outcome {
        decision: decide(&attempts),
        reads,
        bytes,
    }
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
