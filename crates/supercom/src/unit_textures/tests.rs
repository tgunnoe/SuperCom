use super::*;
use crate::units::{Meshes, UnitMesh};
use supercom_render::Model;

fn blueprint(lods: &str) -> Blueprint {
    let text = format!(
        "UnitBlueprint {{\n  Display = {{\n    Mesh = {{\n      LODs = {{\n{lods}\n      }},\n    }},\n    UniformScale = 0.1,\n  }},\n}}\n"
    );
    supercom_bp::parse_bytes(text.as_bytes()).expect("the literal blueprint parses")
}

// REN-131
#[test]
fn supercom_unit_texture_family_and_files_cases() {
    let two = blueprint("{ ShaderName = 'Insect', }, { ShaderName = 'Unit', },");
    assert_eq!(family_of(&two), Ok("Insect".to_owned()), "the first name");
    let late =
        blueprint("{ LODCutoff = 100, }, { ShaderName = 'Aeon', }, { ShaderName = 'Unit', },");
    assert_eq!(
        family_of(&late),
        Ok("Aeon".to_owned()),
        "the first name in the file, from whichever level holds it"
    );
    let none = blueprint("{ LODCutoff = 100, },");
    assert!(
        family_of(&none).is_err_and(|why| !why.is_empty()),
        "a blueprint with no name says so"
    );
    let no_mesh = supercom_bp::parse_bytes(b"UnitBlueprint { Display = { UniformScale = 1, }, }")
        .expect("the literal blueprint parses");
    assert!(family_of(&no_mesh).is_err());
    assert_eq!(
        texture_paths("uel0001"),
        [
            "units/uel0001/uel0001_albedo.dds".to_owned(),
            "units/uel0001/uel0001_specteam.dds".to_owned()
        ]
    );
    // The recorded families are exactly Unit, Insect, and Aeon, matched as
    // stored: each is textured given its two files, and no other name is.
    let attempt = |family: &str| Attempt {
        kind: "k".to_owned(),
        family: Ok(family.to_owned()),
        files: if ["Unit", "Insect", "Aeon"].contains(&family) {
            vec![Fetch::Ready, Fetch::Ready]
        } else {
            Vec::new()
        },
        handover: ["Unit", "Insect", "Aeon"]
            .contains(&family)
            .then_some(Ok(())),
    };
    for family in ["Unit", "Insect", "Aeon"] {
        assert_eq!(decide(&[attempt(family)]).textured, ["k"], "{family}");
    }
    for family in [
        "Seraphim",
        "unit",
        "UNIT",
        "Aeon ",
        "AeonCZAR",
        "CommandFeedback4",
        "",
    ] {
        assert_eq!(
            decide(&[attempt(family)]).untextured,
            [("k".to_owned(), Reason::FamilyUnrecorded(family.to_owned()))],
            "{family:?}"
        );
    }
}

fn path(kind: &str, file: &str) -> String {
    format!("units/{kind}/{kind}_{file}.dds")
}

// REN-133
#[test]
fn supercom_unit_texture_decision_and_notice_cases() {
    let ready = vec![Fetch::Ready, Fetch::Ready];
    let attempts = vec![
        Attempt {
            kind: "uff0006".to_owned(),
            family: Ok("Unit".to_owned()),
            files: ready.clone(),
            handover: Some(Err("the pair is refused".to_owned())),
        },
        Attempt {
            kind: "ubb0002".to_owned(),
            family: Ok("Unit".to_owned()),
            files: ready.clone(),
            handover: Some(Ok(())),
        },
        Attempt {
            kind: "ucc0003".to_owned(),
            family: Ok("Insect".to_owned()),
            files: vec![Fetch::Missing("gone".to_owned())],
            handover: None,
        },
        Attempt {
            kind: "uaa0001".to_owned(),
            family: Ok("Seraphim".to_owned()),
            files: Vec::new(),
            handover: None,
        },
        Attempt {
            kind: "udd0004".to_owned(),
            family: Ok("Aeon".to_owned()),
            files: vec![Fetch::Ready, Fetch::Refused("bad magic".to_owned())],
            handover: None,
        },
        Attempt {
            kind: "uee0005".to_owned(),
            family: Err("the blueprint holds no ShaderName".to_owned()),
            files: Vec::new(),
            handover: None,
        },
    ];
    let decision = decide(&attempts);
    assert_eq!(decision.textured, ["ubb0002"]);
    assert_eq!(
        decision.untextured,
        [
            (
                "uaa0001".to_owned(),
                Reason::FamilyUnrecorded("Seraphim".to_owned())
            ),
            (
                "ucc0003".to_owned(),
                Reason::Missing {
                    path: path("ucc0003", "albedo"),
                    why: "gone".to_owned()
                }
            ),
            (
                "udd0004".to_owned(),
                Reason::Refused {
                    path: path("udd0004", "specteam"),
                    why: "bad magic".to_owned()
                }
            ),
            (
                "uee0005".to_owned(),
                Reason::NoShaderName("the blueprint holds no ShaderName".to_owned())
            ),
            (
                "uff0006".to_owned(),
                Reason::Renderer("the pair is refused".to_owned())
            ),
        ],
        "each reason, in the sorted order of the kinds"
    );
    assert_eq!(
        notice(&decision.untextured).as_deref(),
        Some(
            "supercom: 5 unit kinds drawn untextured: \
uaa0001 (family Seraphim is not recorded); \
ucc0003 (cannot read units/ucc0003/ucc0003_albedo.dds: gone); \
udd0004 (cannot decode units/udd0004/udd0004_specteam.dds: bad magic); \
uee0005 (no shader name: the blueprint holds no ShaderName); \
uff0006 (the renderer refused the pair: the pair is refused)"
        )
    );
    assert_eq!(
        notice(&decision.untextured[..1]).as_deref(),
        Some("supercom: 1 unit kind drawn untextured: uaa0001 (family Seraphim is not recorded)")
    );
    assert_eq!(notice(&[]), None, "no notice for none");
    // A kind is textured only when both files were read and decoded: one
    // file ready and an accepted hand-over is still untextured.
    let one_file = Attempt {
        kind: "ugg0007".to_owned(),
        family: Ok("Unit".to_owned()),
        files: vec![Fetch::Ready],
        handover: Some(Ok(())),
    };
    let decision = decide(&[one_file]);
    assert!(decision.textured.is_empty(), "{decision:?}");
    assert_eq!(decision.untextured.len(), 1);
}

/// A one-level DXT1 file of 4 by 4 texels.
fn dds() -> Vec<u8> {
    let mut out = b"DDS ".to_vec();
    for word in [124_u32, 0x1007, 4, 4, 0, 0, 0] {
        out.extend_from_slice(&word.to_le_bytes());
    }
    out.resize(76, 0);
    out.extend_from_slice(&32_u32.to_le_bytes());
    out.extend_from_slice(&4_u32.to_le_bytes());
    out.extend_from_slice(b"DXT1");
    out.resize(128 + 8, 0);
    out
}

/// A one-level DXT1 file of 8 by 4 texels, so that the two textures of a
/// kind can be told apart by their width.
fn dds_wide() -> Vec<u8> {
    let mut out = dds();
    out[16..20].copy_from_slice(&8_u32.to_le_bytes());
    out.resize(128 + 16, 0);
    out
}

fn unit(kind: &str) -> UnitMesh {
    UnitMesh {
        kind: kind.to_owned(),
        scale: 1.0,
        model: Model {
            positions: vec![[-1.0, 0.0, -1.0], [-1.0, 0.0, 1.0], [1.0, 0.0, -1.0]],
            normals: vec![[0.0, 1.0, 0.0]; 3],
            indices: vec![0, 1, 2],
            coordinates: vec![[0.0, 0.0], [0.0, 1.0], [1.0, 0.0]],
        },
    }
}

fn blueprint_text(shader: Option<&str>) -> Vec<u8> {
    let lod = shader.map_or(String::new(), |name| format!("ShaderName = '{name}',"));
    format!(
        "UnitBlueprint {{ Display = {{ Mesh = {{ LODs = {{ {{ {lod} }}, }}, }}, UniformScale = 1, }}, }}"
    )
    .into_bytes()
}

/// The six kinds of the gather test, sorted: a family that is not recorded,
/// a textured one, a missing colour texture, an undecodable second texture,
/// a blueprint with no shader name, and no blueprint at all.
fn six() -> Meshes {
    Meshes::new(
        [
            "uaa0001", "ubb0002", "ucc0003", "udd0004", "uee0005", "uff0006",
        ]
        .map(unit)
        .to_vec(),
    )
}

fn files(path: &str) -> Result<Vec<u8>, String> {
    let gone = || Err(format!("no such file {path}"));
    match path {
        "units/uaa0001/uaa0001_unit.bp" => Ok(blueprint_text(Some("Seraphim"))),
        "units/ubb0002/ubb0002_unit.bp" => Ok(blueprint_text(Some("Unit"))),
        "units/ucc0003/ucc0003_unit.bp" => Ok(blueprint_text(Some("Insect"))),
        "units/udd0004/udd0004_unit.bp" => Ok(blueprint_text(Some("Aeon"))),
        "units/uee0005/uee0005_unit.bp" => Ok(blueprint_text(None)),
        "units/ubb0002/ubb0002_albedo.dds" | "units/udd0004/udd0004_albedo.dds" => Ok(dds()),
        "units/ubb0002/ubb0002_specteam.dds" => Ok(dds_wide()),
        "units/udd0004/udd0004_specteam.dds" => Ok(b"not a texture".to_vec()),
        _ => gone(),
    }
}

// REN-132
#[test]
fn supercom_unit_textures_are_read_through_the_reader_for_recorded_families_only() {
    let mut log = Vec::new();
    let mut handed: Vec<(usize, u32, u32, supercom_render::Filtering)> = Vec::new();
    let outcome = gather_units(
        &six(),
        &mut |path| {
            log.push(path.to_owned());
            files(path)
        },
        &mut |model, textures| {
            handed.push((
                model,
                textures.colour[0].width,
                textures.second[0].width,
                textures.filtering,
            ));
            Ok(())
        },
    );
    assert_eq!(
        log,
        [
            "units/uaa0001/uaa0001_unit.bp",
            "units/ubb0002/ubb0002_unit.bp",
            "units/ubb0002/ubb0002_albedo.dds",
            "units/ubb0002/ubb0002_specteam.dds",
            "units/ucc0003/ucc0003_unit.bp",
            "units/ucc0003/ucc0003_albedo.dds",
            "units/udd0004/udd0004_unit.bp",
            "units/udd0004/udd0004_albedo.dds",
            "units/udd0004/udd0004_specteam.dds",
            "units/uee0005/uee0005_unit.bp",
            "units/uff0006/uff0006_unit.bp",
        ],
        "a blueprint for each kind, the two textures for a recorded family, and no file after a failure"
    );
    assert_eq!(
        handed,
        [(5, 4, 8, supercom_render::Filtering::Linear)],
        "the one pair, to the model at 4 + 1, the 4 wide colour texture first and the 8 wide second texture after it, asking for linear lookups"
    );
    assert_eq!((outcome.reads, outcome.bytes), (11, 256));
    assert_eq!(outcome.decision.textured, ["ubb0002"]);
    let reasons: Vec<&str> = outcome
        .decision
        .untextured
        .iter()
        .map(|(kind, _)| kind.as_str())
        .collect();
    assert_eq!(
        reasons,
        ["uaa0001", "ucc0003", "udd0004", "uee0005", "uff0006"]
    );
    assert!(matches!(
        &outcome.decision.untextured[4].1,
        Reason::NoShaderName(why) if why.contains("no such file units/uff0006/uff0006_unit.bp")
    ));
    // A pair the renderer refuses is the kind drawn untextured.
    let refused = gather_units(&six(), &mut |path| files(path), &mut |model, _| {
        Err(supercom_render::Error::ModelWithoutCoordinates { model })
    });
    assert_eq!(
        refused
            .decision
            .untextured
            .iter()
            .find(|(kind, _)| kind == "ubb0002")
            .map(|(_, reason)| reason.clone()),
        Some(Reason::Renderer(
            "textures were given to model 5, which holds no coordinate pairs".to_owned()
        ))
    );
}

/// A renderer on the adapter found, or `None` after the skip line.
fn adapter_renderer() -> Option<Renderer> {
    use supercom_render::{GpuGate, gpu_gate};
    let made = Renderer::new(supercom_render::wgpu::TextureFormat::Rgba8UnormSrgb);
    let found = !matches!(made, Err(supercom_render::Error::NoAdapter { .. }));
    let require = std::env::var("SUPERCOM_REQUIRE_GPU").is_ok_and(|value| value == "1");
    match gpu_gate(found, require) {
        GpuGate::Skip(reason) => {
            eprintln!("SKIP: {reason}");
            None
        }
        gate => {
            assert_eq!(gate, GpuGate::Run, "an adapter is required");
            Some(made.expect("the renderer is built on the adapter found"))
        }
    }
}

// REN-140
#[test]
fn conformance_gpu_unit_textures_step_hands_the_renderer_each_pair() {
    let Some(mut renderer) = adapter_renderer() else {
        return;
    };
    let mut meshes = vec![unit("ubb0002"), unit("udd0004")];
    meshes[1].model.coordinates.clear();
    let meshes = Meshes::new(meshes);
    renderer
        .upload_models(&meshes.model_set())
        .expect("the set uploads");
    let both = |path: &str| match path {
        "units/udd0004/udd0004_unit.bp" => Ok(blueprint_text(Some("Unit"))),
        "units/udd0004/udd0004_albedo.dds" | "units/udd0004/udd0004_specteam.dds" => Ok(dds()),
        other => files(other),
    };
    let outcome = texture_units(&meshes, &mut |path| both(path), &mut renderer);
    assert_eq!(outcome.decision.textured, ["ubb0002"]);
    assert!(
        renderer.model_textured(4),
        "the first kind has its textures"
    );
    assert!(!renderer.model_textured(5), "the second was refused");
    assert!(
        matches!(
            outcome.decision.untextured.as_slice(),
            [(kind, Reason::Renderer(_))] if kind == "udd0004"
        ),
        "{:?}",
        outcome.decision.untextured
    );
}

// ---- the installed game -------------------------------------------------

const FIVE: [&str; 5] = ["ueb1103", "ueb2101", "uel0001", "urb1101", "url0001"];

/// The ten files of the five kinds of the committed log, sorted.
const TEN: [&str; 10] = [
    "units/ueb1103/ueb1103_albedo.dds",
    "units/ueb1103/ueb1103_specteam.dds",
    "units/ueb2101/ueb2101_albedo.dds",
    "units/ueb2101/ueb2101_specteam.dds",
    "units/uel0001/uel0001_albedo.dds",
    "units/uel0001/uel0001_specteam.dds",
    "units/urb1101/urb1101_albedo.dds",
    "units/urb1101/urb1101_specteam.dds",
    "units/url0001/url0001_albedo.dds",
    "units/url0001/url0001_specteam.dds",
];

// REN-135
#[test]
fn conformance_unit_textures_installed_read_only_what_is_drawn() {
    let Some(fa) = supercom_testkit::require_game() else {
        return;
    };
    let kinds: Vec<String> = FIVE.iter().map(|kind| (*kind).to_owned()).collect();
    for run in ["first", "second"] {
        let started = std::time::Instant::now();
        let (meshes, vfs) = crate::units::mount_kinds(&fa, &kinds).expect("the five kinds resolve");
        let mounted = started.elapsed();
        let mut textures = Vec::new();
        let mut read = |path: &str| {
            if std::path::Path::new(path)
                .extension()
                .is_some_and(|e| e == "dds")
            {
                textures.push(path.to_owned());
            }
            vfs.read(path).map_err(|error| error.to_string())
        };
        let outcome = gather_units(&meshes, &mut read, &mut |_, _| Ok(()));
        println!(
            "UNIT_TEXTURE_TIMING {run}: mount and resolve {mounted:?}, read and decode {:?}",
            started.elapsed().saturating_sub(mounted)
        );
        textures.sort();
        assert_eq!(textures, TEN, "{run}: exactly the ten files are opened");
        assert_eq!(outcome.reads, 15, "{run}: five blueprints and ten textures");
        assert_eq!(outcome.bytes, 28_661_064, "{run}: the decoded bytes");
        assert_eq!(outcome.decision.textured, FIVE, "{run}: all five");
        assert_eq!(
            notice(&outcome.decision.untextured),
            None,
            "{run}: no notice"
        );
    }
}

/// The blocks of a DXT1 file's chain of levels, each 8 bytes, that are in
/// three-colour mode (the first endpoint at or below the second as 16-bit
/// integers) and hold a texel of the code 3. The chain is the levels the
/// header names, each at least one block, from the first byte after the
/// 128-byte header; a byte past the chain is not counted.
fn transparent_blocks(raw: &[u8]) -> u64 {
    let Ok(header) = supercom_dds::Header::parse(raw) else {
        return 0;
    };
    let (mut width, mut height) = (header.width.max(1), header.height.max(1));
    let mut chain = 0_usize;
    for _ in 0..header.mip_count.max(1) {
        let blocks = usize::try_from(width.div_ceil(4)).unwrap_or(usize::MAX)
            * usize::try_from(height.div_ceil(4)).unwrap_or(usize::MAX);
        chain = chain.saturating_add(blocks.saturating_mul(8));
        (width, height) = ((width / 2).max(1), (height / 2).max(1));
    }
    let data = raw.get(128..).unwrap_or_default();
    data.get(..chain)
        .unwrap_or(data)
        .chunks_exact(8)
        .filter(|block| {
            let first = u16::from_le_bytes([block[0], block[1]]);
            let second = u16::from_le_bytes([block[2], block[3]]);
            let codes = u32::from_le_bytes([block[4], block[5], block[6], block[7]]);
            first <= second && (0..16).any(|texel| (codes >> (2 * texel)) & 3 == 3)
        })
        .count() as u64
}

// REN-134
#[test]
fn conformance_unit_textures_installed_census_of_transparent_code_blocks() {
    let Some(fa) = supercom_testkit::require_game() else {
        return;
    };
    let vfs = supercom_scd::Vfs::from_install(&fa).expect("the install's archives mount");
    let stored: std::collections::HashMap<String, String> = vfs
        .files()
        .map(|entry| (entry.name.to_lowercase(), entry.name.clone()))
        .collect();
    let mut ids: Vec<&str> = stored
        .keys()
        .filter_map(|name| {
            name.strip_prefix("units/")?
                .strip_suffix("_unit.bp")?
                .rsplit('/')
                .next()
        })
        .collect();
    ids.sort_unstable();
    let (mut dxt1, mut holding, mut blocks) = (0_u64, 0_u64, 0_u64);
    let (mut five_files, mut five_blocks) = (0_u64, 0_u64);
    for id in ids {
        let albedo = format!("units/{id}/{id}_albedo.dds");
        let specteam = format!("units/{id}/{id}_specteam.dds");
        let (Some(albedo), true) = (stored.get(&albedo), stored.contains_key(&specteam)) else {
            continue;
        };
        let raw = vfs.read(albedo).expect("the colour texture reads");
        if raw.get(84..88) != Some(b"DXT1".as_slice()) {
            continue;
        }
        let found = transparent_blocks(&raw);
        dxt1 += 1;
        holding += u64::from(found > 0);
        blocks += found;
        if FIVE.contains(&id) {
            five_files += 1;
            five_blocks += found;
        }
    }
    assert_eq!((dxt1, holding, blocks), (381, 381, 1_226_693));
    assert_eq!((five_files, five_blocks), (3, 2_528));
}

// REN-136
#[test]
fn conformance_unit_shader_member_is_pinned() {
    let Some(fa) = supercom_testkit::require_game() else {
        return;
    };
    let archive = supercom_scd::Archive::open(fa.join("gamedata").join("effects.scd"))
        .expect("effects.scd opens");
    let name = archive
        .entries()
        .map(|entry| entry.name.clone())
        .find(|name| name.eq_ignore_ascii_case("effects/mesh.fx"))
        .expect("effects.scd holds effects/mesh.fx");
    let bytes = archive.read(&name).expect("the member reads");
    let newlines = bytes
        .iter()
        .fold(0_usize, |n, b| n + usize::from(*b == b'\n'));
    assert_eq!((bytes.len(), newlines), (198_618, 6_523));
}
