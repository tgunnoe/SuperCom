//! Hermetic behaviour of `supercom-scmap` over maps built in code. No game
//! is needed and no fixture file is committed: every map here is assembled
//! from literals, section by section, in the order of the format described
//! in the crate documentation.
//!
//! These pin what the installed game cannot: the exact error for each way a
//! map can be wrong, the walk through every section between the heightmap
//! and the strata and between the strata and the two masks, and the meaning
//! of every field of a minimal map.

#![allow(
    clippy::expect_used,
    reason = "this file is entirely test code; clippy.toml exempts only #[test] functions, not their helpers"
)]

use supercom_scmap::{Error, Heightmap, Map, Stratum, Water};

/// Bytes in the fixed header: signature, major version, two constant words,
/// width, height, a zero `i32`, a zero `i16`.
const HEADER_LEN: usize = 30;
/// Terrain strata in every map.
const STRATA: usize = 10;
/// Normal-map slots that follow the strata.
const NORMALS: usize = 9;
/// Bytes of a decal after its textures: scale, position, rotation, two
/// `f32`, and the owner.
const DECAL_TAIL: usize = 48;

fn put_i32(out: &mut Vec<u8>, value: i32) {
    out.extend_from_slice(&value.to_le_bytes());
}

fn put_f32s(out: &mut Vec<u8>, values: &[f32]) {
    for value in values {
        out.extend_from_slice(&value.to_le_bytes());
    }
}

fn put_cstr(out: &mut Vec<u8>, text: &str) {
    out.extend_from_slice(text.as_bytes());
    out.push(0);
}

fn len32(len: usize) -> i32 {
    i32::try_from(len).expect("test buffers are far below 2 GiB")
}

/// Overwrites the little-endian `i32` at `at`.
fn set_i32(buf: &mut [u8], at: usize, value: i32) {
    buf[at..at + 4].copy_from_slice(&value.to_le_bytes());
}

/// The fields of a synthetic map, before packing.
struct Spec {
    version: i32,
    width: f32,
    height: f32,
    preview: Vec<u8>,
    hm_width: i32,
    hm_height: i32,
    scale: f32,
    samples: Vec<i16>,
    cube_maps: usize,
    wave_generators: usize,
    strata: Vec<(&'static str, f32)>,
    /// Surface, deep, and abyss elevations; `None` builds an absent block.
    water: Option<(f32, f32, f32)>,
    /// Overwrites the presence byte after the block is written.
    presence: Option<u8>,
    /// The first of the three paths after the heightmap.
    program: &'static str,
    /// Decals, each with `decal_textures` textures.
    decals: usize,
    decal_textures: usize,
    /// Decal groups, each with `group_members` members.
    groups: usize,
    group_name: &'static str,
    group_members: usize,
    /// The embedded normal maps, each a blob.
    normal_maps: Vec<Vec<u8>>,
    low_mask: Vec<u8>,
    high_mask: Vec<u8>,
    /// Bytes after the high mask.
    trailer: Vec<u8>,
}

/// A built map and the offsets the tests patch or cut at.
struct Built {
    bytes: Vec<u8>,
    version_at: usize,
    strata_end: usize,
    decal_count_at: usize,
    /// The length word of the first texture of the first decal.
    decal_texture_len_at: usize,
    group_count_at: usize,
    normal_count_at: usize,
    low_len_at: usize,
    high_len_at: usize,
    masks_end: usize,
}

/// Ten strata with `used` at the given slots and unused (empty) elsewhere.
fn strata(used: &[(usize, &'static str, f32)]) -> Vec<(&'static str, f32)> {
    let mut all = vec![("", 0.0); STRATA];
    for &(slot, path, scale) in used {
        all[slot] = (path, scale);
    }
    all
}

impl Spec {
    /// A version-60 map with a 1x1 heightmap (four samples), an 8-by-4 world,
    /// no cube maps or wave generators, and one stratum.
    fn minimal() -> Self {
        Self {
            version: 60,
            width: 8.0,
            height: 4.0,
            preview: b"DDS \x01\x02\x03\x04".to_vec(),
            hm_width: 1,
            hm_height: 1,
            scale: 0.5,
            samples: vec![-1, 2, 300, -400],
            cube_maps: 0,
            wave_generators: 0,
            strata: strata(&[(0, "/textures/test/a.dds", 4.0)]),
            water: Some((0.25, 0.25, 0.25)),
            presence: None,
            program: "",
            decals: 0,
            decal_textures: 0,
            groups: 0,
            group_name: "group",
            group_members: 0,
            normal_maps: vec![vec![1, 2, 3]],
            low_mask: Vec::new(),
            high_mask: Vec::new(),
            trailer: Vec::new(),
        }
    }

    /// The expected parse of the map this spec builds.
    fn expected(&self) -> Map {
        Map {
            width: self.width,
            height: self.height,
            version: u32::try_from(self.version).expect("a positive version"),
            preview: self.preview.clone(),
            heightmap: Heightmap {
                width: u32::try_from(self.hm_width).expect("a positive width"),
                height: u32::try_from(self.hm_height).expect("a positive height"),
                scale: self.scale,
                samples: self.samples.clone(),
            },
            strata: self
                .strata
                .iter()
                .map(|&(texture, scale)| Stratum {
                    texture: texture.to_owned(),
                    scale,
                })
                .collect(),
            water: self.water.map(|(elevation, deep, abyss)| Water {
                elevation,
                deep,
                abyss,
            }),
            terrain_program: self.program.to_owned(),
            low_mask: self.low_mask.clone(),
            high_mask: self.high_mask.clone(),
        }
    }

    /// The file. Sections between the heightmap and the strata carry
    /// non-zero filler so that nothing but their structure locates the
    /// strata, and so do the sections between the strata and the masks.
    #[expect(
        clippy::too_many_lines,
        reason = "one straight-line writer of the file's sections in their order"
    )]
    fn build(&self) -> Built {
        assert_eq!(self.strata.len(), STRATA);
        let mut out = Vec::new();
        out.extend_from_slice(&0x1a70_614d_u32.to_le_bytes());
        put_i32(&mut out, 2);
        put_i32(&mut out, -1_091_567_891);
        put_i32(&mut out, 2);
        put_f32s(&mut out, &[self.width, self.height]);
        put_i32(&mut out, 0);
        out.extend_from_slice(&0_i16.to_le_bytes());
        assert_eq!(out.len(), HEADER_LEN);

        put_i32(&mut out, len32(self.preview.len()));
        out.extend_from_slice(&self.preview);
        let version_at = out.len();
        put_i32(&mut out, self.version);

        put_i32(&mut out, self.hm_width);
        put_i32(&mut out, self.hm_height);
        put_f32s(&mut out, &[self.scale]);
        for sample in &self.samples {
            out.extend_from_slice(&sample.to_le_bytes());
        }
        out.push(0);

        for text in [self.program, "background", "skycube"] {
            put_cstr(&mut out, text);
        }
        put_i32(&mut out, len32(self.cube_maps));
        for _ in 0..self.cube_maps {
            put_cstr(&mut out, "cube");
            put_cstr(&mut out, "/textures/environment/cube.dds");
        }
        put_f32s(&mut out, &[1.5; 23]); // lighting
        let presence_at = out.len();
        if let Some((elevation, deep, abyss)) = self.water {
            out.push(1);
            put_f32s(&mut out, &[elevation, deep, abyss]);
        } else {
            out.push(0);
            put_f32s(&mut out, &[-10_000.0; 3]);
        }
        put_f32s(&mut out, &[0.25; 20]);
        if let (Some(byte), Some(slot)) = (self.presence, out.get_mut(presence_at)) {
            *slot = byte;
        }
        put_cstr(&mut out, "watercube");
        put_cstr(&mut out, "waterramp");
        put_f32s(&mut out, &[2.0; 4]);
        for _ in 0..4 {
            put_f32s(&mut out, &[0.5; 2]);
            put_cstr(&mut out, "wavenormal");
        }
        put_i32(&mut out, len32(self.wave_generators));
        for _ in 0..self.wave_generators {
            put_cstr(&mut out, "wavetexture");
            put_cstr(&mut out, "waveramp");
            put_f32s(&mut out, &[3.0; 17]);
        }
        for colour in 1..=6 {
            put_i32(&mut out, colour * 0x0101_0101);
        }
        if self.version > 56 {
            put_f32s(&mut out, &[0.75]);
        }
        for &(texture, scale) in &self.strata {
            put_cstr(&mut out, texture);
            put_f32s(&mut out, &[scale]);
        }
        let strata_end = out.len();
        for _ in 0..NORMALS {
            put_cstr(&mut out, "/textures/test/normal.dds");
            put_f32s(&mut out, &[8.0]);
        }
        put_i32(&mut out, 0);
        put_i32(&mut out, 0);
        let decal_count_at = out.len();
        put_i32(&mut out, len32(self.decals));
        let decal_texture_len_at = out.len() + 12;
        for _ in 0..self.decals {
            put_i32(&mut out, 7); // id
            put_i32(&mut out, 1); // type
            put_i32(&mut out, len32(self.decal_textures));
            // Textures of different lengths: 3, 7, 11 bytes, and so on.
            for texture in 0..self.decal_textures {
                let name = "d".repeat(3 + 4 * texture);
                put_i32(&mut out, len32(name.len()));
                out.extend_from_slice(name.as_bytes());
            }
            out.extend_from_slice(&[0x5A; DECAL_TAIL]);
        }
        let group_count_at = out.len();
        put_i32(&mut out, len32(self.groups));
        for _ in 0..self.groups {
            put_i32(&mut out, 5); // id
            put_cstr(&mut out, self.group_name);
            put_i32(&mut out, len32(self.group_members));
            for member in 0..self.group_members {
                put_i32(&mut out, len32(member));
            }
        }
        put_i32(&mut out, 8);
        put_i32(&mut out, 4);
        let normal_count_at = out.len();
        put_i32(&mut out, len32(self.normal_maps.len()));
        for blob in &self.normal_maps {
            put_i32(&mut out, len32(blob.len()));
            out.extend_from_slice(blob);
        }
        let low_len_at = out.len();
        put_i32(&mut out, len32(self.low_mask.len()));
        out.extend_from_slice(&self.low_mask);
        let high_len_at = out.len();
        put_i32(&mut out, len32(self.high_mask.len()));
        out.extend_from_slice(&self.high_mask);
        let masks_end = out.len();
        out.extend_from_slice(&self.trailer);
        Built {
            bytes: out,
            version_at,
            strata_end,
            decal_count_at,
            decal_texture_len_at,
            group_count_at,
            normal_count_at,
            low_len_at,
            high_len_at,
            masks_end,
        }
    }
}

fn parsed(bytes: &[u8]) -> Map {
    let map = Map::parse(bytes);
    assert!(
        map.is_ok(),
        "Map::parse must succeed, got {:?}",
        map.as_ref().err()
    );
    map.expect("parsed: asserted above")
}

/// Pins `Error::BadSignature`: a full-length file whose first word is not
/// `0x1a70614d` is rejected with that word.
#[test]
fn scmap_wrong_signature_reports_the_found_word() {
    let mut buf = Spec::minimal().build().bytes;
    buf[..4].copy_from_slice(&0xdead_beef_u32.to_le_bytes());
    let result = Map::parse(&buf);
    assert!(
        matches!(result, Err(Error::BadSignature { found: 0xdead_beef })),
        "got {:?}",
        result.err()
    );
}

/// Pins `Error::Truncated` for the fixed header: a buffer shorter than the
/// 30-byte fixed header reports needing exactly 30 bytes and the length it
/// has, whether it is empty, carries only the signature, or lacks one byte.
#[test]
fn scmap_header_shorter_than_30_bytes_is_truncated() {
    let full = Spec::minimal().build().bytes;
    for len in [0, 4, 29] {
        let result = Map::parse(&full[..len]);
        assert!(
            matches!(result, Err(Error::Truncated { needed: 30, len: l }) if l == len),
            "{len} bytes: got {:?}",
            result.err()
        );
    }
}

/// Pins `Error::UnsupportedVersion`: an inner version other than 56 or 60 is
/// rejected with the version the file carries; 0, 55, 57, and 61 are
/// rejected.
#[test]
fn scmap_inner_version_other_than_56_or_60_is_unsupported() {
    for found in [0, 55, 57, 61] {
        let built = Spec::minimal().build();
        let mut buf = built.bytes;
        set_i32(&mut buf, built.version_at, found);
        let result = Map::parse(&buf);
        assert!(
            matches!(result, Err(Error::UnsupportedVersion { found: v }) if i64::from(v) == i64::from(found)),
            "version {found}: got {:?}",
            result.err()
        );
    }
}

/// Pins every field of the minimal map: a version-60 file with a 1x1
/// heightmap (so four signed samples, row by row, negatives included) and one
/// stratum. The world size in the header (8 by 4) and the heightmap grid are
/// independent fields, so they are not required to agree; the strata come
/// back as ten slots with the path as stored and nine empty.
#[test]
fn scmap_minimal_map_parses_and_round_trips_its_fields() {
    let spec = Spec::minimal();
    assert_eq!(parsed(&spec.build().bytes), spec.expected());
}

/// Pins the version-56 layout: a version-56 file omits the single unknown
/// float that a version-60 file carries before its strata, and parses to the
/// same fields with `version` 56.
#[test]
fn scmap_version_56_map_parses_like_version_60() {
    let spec = Spec {
        version: 56,
        ..Spec::minimal()
    };
    let map = parsed(&spec.build().bytes);
    assert_eq!(map.version, 56);
    assert_eq!(map, spec.expected());
}

/// Pins the strata slots: the first and the last of the ten layers keep
/// their positions, paths exactly as stored (a leading `/` and backslashes
/// are not normalized by the parser), and scales; the eight between are
/// empty.
#[test]
fn scmap_strata_keep_their_slots_paths_and_scales() {
    let spec = Spec {
        strata: strata(&[
            (0, "/textures/test/a.dds", 4.0),
            (9, "\\Textures\\Test\\B.DDS", 16.0),
        ]),
        ..Spec::minimal()
    };
    let map = parsed(&spec.build().bytes);
    assert_eq!(map.strata.len(), STRATA);
    assert_eq!(map.strata, spec.expected().strata);
    assert_eq!(map.strata[9].texture, "\\Textures\\Test\\B.DDS");
    assert!(map.strata[1..9].iter().all(|s| s.texture.is_empty()));
}

/// Pins the walk to the strata: with three cube maps and two wave
/// generators between the heightmap and the strata, the strata and every
/// other field are the same as with none, so the parser locates the strata
/// by the sections' structure and not by their size.
#[test]
fn scmap_parse_walks_every_section_before_the_strata() {
    let plain = Spec::minimal();
    let busy = Spec {
        cube_maps: 3,
        wave_generators: 2,
        ..Spec::minimal()
    };
    assert_eq!(parsed(&busy.build().bytes), busy.expected());
    assert_eq!(parsed(&busy.build().bytes), parsed(&plain.build().bytes));
}

/// Pins `Error::Truncated` for the heightmap: a header claiming a
/// 65,535-cell square heightmap over a buffer without its samples is
/// truncated and does not try to allocate the samples.
#[test]
fn scmap_heightmap_beyond_the_buffer_is_truncated() {
    let spec = Spec {
        hm_width: 65_535,
        hm_height: 65_535,
        samples: Vec::new(),
        ..Spec::minimal()
    };
    let buf = spec.build().bytes;
    let len = buf.len();
    let result = Map::parse(&buf);
    assert!(
        matches!(result, Err(Error::Truncated { needed, len: l }) if l == len && needed > len),
        "got {:?}",
        result.err()
    );
}

/// Pins `Error::Malformed` for a heightmap dimension: a negative width is
/// not a size.
#[test]
fn scmap_negative_heightmap_dimension_is_malformed() {
    let spec = Spec {
        hm_width: -1,
        ..Spec::minimal()
    };
    let result = Map::parse(&spec.build().bytes);
    assert!(
        matches!(result, Err(Error::Malformed { .. })),
        "got {:?}",
        result.err()
    );
}

/// Pins `Error::Malformed` for the preview: a negative byte length is not a
/// length.
#[test]
fn scmap_negative_preview_length_is_malformed() {
    let mut buf = Spec::minimal().build().bytes;
    set_i32(&mut buf, HEADER_LEN, -1);
    let result = Map::parse(&buf);
    assert!(
        matches!(result, Err(Error::Malformed { .. })),
        "got {:?}",
        result.err()
    );
}

/// Pins `Error::Truncated` for the preview: a length of one million over a
/// buffer that holds eight bytes of it reports exactly the fixed header, the
/// length word, and the claimed bytes as `needed`.
#[test]
fn scmap_preview_beyond_the_buffer_is_truncated() {
    let mut buf = Spec::minimal().build().bytes;
    set_i32(&mut buf, HEADER_LEN, 1_000_000);
    let len = buf.len();
    let result = Map::parse(&buf);
    assert!(
        matches!(result, Err(Error::Truncated { needed, len: l }) if l == len && needed == HEADER_LEN + 4 + 1_000_000),
        "got {:?}",
        result.err()
    );
}

/// Pins totality: every proper prefix of a valid map that ends before the
/// end of the strata is `Truncated` (a string cut before its terminator
/// counts), never a panic and never a success, and reports the length it was
/// given; a prefix shorter than the fixed header needs exactly 30 bytes.
#[test]
fn scmap_every_prefix_before_the_strata_end_is_truncated() {
    let built = Spec {
        cube_maps: 1,
        wave_generators: 1,
        ..Spec::minimal()
    }
    .build();
    for len in 0..built.strata_end {
        let result = Map::parse(&built.bytes[..len]);
        assert!(
            matches!(result, Err(Error::Truncated { needed, len: l })
                if l == len && needed > len && (len >= HEADER_LEN || needed == HEADER_LEN)),
            "prefix of {len} bytes: got {:?}",
            result.err()
        );
    }
}

/// Pins the water block: a present block (presence byte 1) yields its
/// surface, deep, and abyss elevations and an absent one (byte 0, the
/// elevations -10000) yields none, with the strata read from the same
/// place either way.
#[test]
fn scmap_water_block_reads_presence_and_elevations() {
    let mut present = Spec::minimal();
    present.water = Some((17.5, 15.0, 2.5));
    let map = parsed(&present.build().bytes);
    assert_eq!(
        map.water,
        Some(Water {
            elevation: 17.5,
            deep: 15.0,
            abyss: 2.5,
        })
    );
    assert_eq!(map.strata, Spec::minimal().expected().strata);

    let mut absent = Spec::minimal();
    absent.water = None;
    let map = parsed(&absent.build().bytes);
    assert_eq!(map.water, None);
    assert_eq!(map.strata, Spec::minimal().expected().strata);

    // Only a presence byte equal to 1 means water, as in the reference.
    for byte in [2, 255] {
        let mut other = Spec::minimal();
        other.water = Some((17.5, 15.0, 2.5));
        other.presence = Some(byte);
        let map = parsed(&other.build().bytes);
        assert_eq!(map.water, None, "presence byte {byte}");
        assert_eq!(map.strata, Spec::minimal().expected().strata);
    }
}

/// A map whose every section after the strata has something in it.
fn busy_after_the_strata() -> Spec {
    Spec {
        program: "TTerrainTest",
        decals: 2,
        decal_textures: 2,
        groups: 2,
        group_members: 3,
        normal_maps: vec![vec![1; 5], vec![2; 3]],
        low_mask: vec![11, 12, 13, 14, 15],
        high_mask: vec![21, 22, 23],
        ..Spec::minimal()
    }
}

/// Pins the end of the walk (FMT-076): the parser returns the terrain
/// program's name, the first of the three paths after the heightmap, and the
/// two masks' bytes in file order, each left as stored.
#[test]
fn scmap_parse_reads_on_to_the_two_masks() {
    let spec = Spec {
        program: "TTerrainTest",
        low_mask: b"DDS low".to_vec(),
        high_mask: b"DDS high, longer".to_vec(),
        ..Spec::minimal()
    };
    let map = parsed(&spec.build().bytes);
    assert_eq!(map.terrain_program, "TTerrainTest");
    assert_eq!(map.low_mask, b"DDS low");
    assert_eq!(map.high_mask, b"DDS high, longer");
    assert_eq!(map, spec.expected());
}

/// Pins the walk to the masks (FMT-076): decals with no, one, and three
/// textures, groups with no and with three members, and one, two, and four
/// embedded normal maps leave every field of the result as it is without
/// them.
#[test]
fn scmap_parse_walks_every_section_after_the_strata() {
    let plain = Spec {
        program: "TTerrainTest",
        low_mask: vec![11, 12, 13],
        high_mask: vec![21, 22],
        ..Spec::minimal()
    };
    let expected = plain.expected();
    for (decals, decal_textures, groups, group_members, maps) in [
        (0, 0, 0, 0, 1),
        (1, 0, 1, 0, 2),
        (2, 1, 2, 3, 4),
        (3, 3, 1, 5, 1),
    ] {
        let spec = Spec {
            decals,
            decal_textures,
            groups,
            group_members,
            normal_maps: (0..maps).map(|n| vec![9; n + 1]).collect(),
            ..plain_clone(&plain)
        };
        assert_eq!(
            parsed(&spec.build().bytes),
            expected,
            "{decals} decals of {decal_textures} textures, {groups} groups of {group_members}, {maps} normal maps"
        );
    }
}

fn plain_clone(spec: &Spec) -> Spec {
    Spec {
        strata: spec.strata.clone(),
        preview: spec.preview.clone(),
        samples: spec.samples.clone(),
        normal_maps: spec.normal_maps.clone(),
        low_mask: spec.low_mask.clone(),
        high_mask: spec.high_mask.clone(),
        trailer: spec.trailer.clone(),
        ..*spec
    }
}

/// Pins that reading stops after the high mask (FMT-076): bytes that follow
/// it, whatever they are, change nothing.
#[test]
fn scmap_bytes_after_the_high_mask_are_ignored() {
    let plain = busy_after_the_strata();
    let with_trailer = Spec {
        trailer: vec![0xEE; 40],
        ..plain_clone(&plain)
    };
    assert_eq!(parsed(&with_trailer.build().bytes), plain.expected());
    assert_eq!(parsed(&plain.build().bytes), plain.expected());
}

/// Pins `Error::Malformed` after the strata (FMT-076): a negative count of
/// decals, of decal groups, or of normal maps, a negative texture length, and
/// a negative mask length are not sizes.
#[test]
fn scmap_negative_counts_and_lengths_after_the_strata_are_malformed() {
    let built = busy_after_the_strata().build();
    for (name, at) in [
        ("decal count", built.decal_count_at),
        ("decal texture length", built.decal_texture_len_at),
        ("decal group count", built.group_count_at),
        ("normal map count", built.normal_count_at),
        ("low mask length", built.low_len_at),
        ("high mask length", built.high_len_at),
    ] {
        let mut buf = built.bytes.clone();
        set_i32(&mut buf, at, -1);
        let result = Map::parse(&buf);
        assert!(
            matches!(result, Err(Error::Malformed { .. })),
            "{name}: got {:?}",
            result.err()
        );
    }
}

/// Pins `Error::Truncated` after the strata (FMT-076): a count or length
/// beyond the bytes that remain is truncated, reporting more than the buffer
/// holds, and the mask length reports exactly what it would need.
#[test]
fn scmap_counts_beyond_the_buffer_after_the_strata_are_truncated() {
    let built = busy_after_the_strata().build();
    let len = built.bytes.len();
    for (name, at) in [
        ("decal count", built.decal_count_at),
        ("decal texture length", built.decal_texture_len_at),
        ("decal group count", built.group_count_at),
        ("normal map count", built.normal_count_at),
    ] {
        let mut buf = built.bytes.clone();
        set_i32(&mut buf, at, i32::MAX);
        let result = Map::parse(&buf);
        assert!(
            matches!(result, Err(Error::Truncated { needed, len: l }) if l == len && needed > len),
            "{name}: got {:?}",
            result.err()
        );
    }
    let mut buf = built.bytes.clone();
    set_i32(&mut buf, built.low_len_at, 1_000_000);
    let result = Map::parse(&buf);
    assert!(
        matches!(result, Err(Error::Truncated { needed, len: l })
            if l == len && needed == built.low_len_at + 4 + 1_000_000),
        "got {:?}",
        result.err()
    );
}

/// Pins totality after the strata (FMT-076): every proper prefix that ends
/// before the end of the high mask, however many decals, groups, and normal
/// maps it holds, is truncated and reports the length it was given.
#[test]
fn scmap_every_prefix_before_the_masks_end_is_truncated() {
    let built = busy_after_the_strata().build();
    assert_eq!(parsed(&built.bytes[..built.masks_end]).low_mask.len(), 5);
    for len in built.strata_end..built.masks_end {
        let result = Map::parse(&built.bytes[..len]);
        assert!(
            matches!(result, Err(Error::Truncated { needed, len: l }) if l == len && needed > len),
            "prefix of {len} bytes: got {:?}",
            result.err()
        );
    }
}

/// Pins the decal group's layout (FMT-074, FMT-076): an id of 4 bytes, then
/// a name of any length (here 2 bytes and its terminator, so a reader that
/// skips more than the id lands inside the name's successor), then a count
/// and that many 4-byte members. Two decals with textures of 3 and 7 bytes
/// come before it. The masks that follow are returned exactly.
#[test]
fn scmap_decal_group_with_a_short_name_and_members_is_walked() {
    let spec = Spec {
        program: "TTerrainTest",
        decals: 2,
        decal_textures: 2,
        groups: 2,
        group_name: "ab",
        group_members: 2,
        low_mask: vec![31, 32, 33, 34],
        high_mask: vec![41, 42],
        ..Spec::minimal()
    };
    let map = parsed(&spec.build().bytes);
    assert_eq!(map.low_mask, [31, 32, 33, 34]);
    assert_eq!(map.high_mask, [41, 42]);
    assert_eq!(map, spec.expected());
}

/// Pins the bound on a count (FMT-076): a count that cannot fit in the bytes
/// that remain is refused at once, reporting the position after the count
/// plus the count times the least one item takes. A decal takes at least 60
/// bytes (8 + 4 + 48), a decal group 9 (4 + 1 + 4), a normal map 4; the
/// products are 2,147,483,647 times 60, 9, and 4.
#[test]
fn scmap_counts_that_cannot_fit_are_refused_at_once() {
    let built = busy_after_the_strata().build();
    for (name, at, needed_beyond) in [
        ("decal count", built.decal_count_at, 128_849_018_820_usize),
        ("decal group count", built.group_count_at, 19_327_352_823),
        ("normal map count", built.normal_count_at, 8_589_934_588),
    ] {
        let mut buf = built.bytes.clone();
        set_i32(&mut buf, at, i32::MAX);
        let result = Map::parse(&buf);
        let expected = Error::Truncated {
            needed: at + 4 + needed_beyond,
            len: buf.len(),
        };
        assert_eq!(result, Err(expected), "{name}");
    }
}

/// FMT-076: a decal's texture count that cannot fit is refused at once, as
/// the other counts are; it is the word before the first texture's length.
#[test]
fn scmap_decal_texture_count_that_cannot_fit_is_refused_at_once() {
    let built = busy_after_the_strata().build();
    let mut buf = built.bytes.clone();
    set_i32(&mut buf, built.decal_texture_len_at - 4, i32::MAX);
    assert_eq!(
        Map::parse(&buf),
        Err(Error::Truncated {
            needed: built.decal_texture_len_at + 8_589_934_588,
            len: buf.len()
        })
    );
}

/// The words FMT-076 checks inside the decals, the decal groups, and the
/// normal maps, as offsets of the busy map: a decal's texture count, the
/// first decal group's member count, and the first normal map's length.
fn inner_counts(spec: &Spec, built: &Built) -> [(&'static str, usize); 3] {
    [
        ("decal texture count", built.decal_texture_len_at - 4),
        (
            "decal group member count",
            built.group_count_at + 4 + 4 + spec.group_name.len() + 1,
        ),
        ("normal map length", built.normal_count_at + 4),
    ]
}

/// FMT-076: a decal's texture count, a decal group's member count, and a
/// normal map's length below zero are not sizes, and are malformed as their
/// neighbours are.
#[test]
fn scmap_negative_counts_inside_decals_groups_and_normal_maps_are_malformed() {
    let spec = busy_after_the_strata();
    let built = spec.build();
    for (name, at) in inner_counts(&spec, &built) {
        let mut buf = built.bytes.clone();
        set_i32(&mut buf, at, -1);
        let result = Map::parse(&buf);
        assert!(
            matches!(result, Err(Error::Malformed { .. })),
            "{name}: got {:?}",
            result.err()
        );
    }
}

/// FMT-076: a decal group's member count that outruns the bytes that remain
/// is refused at once, reporting the position after the count plus the
/// count times the 4 bytes of a member.
#[test]
fn scmap_group_member_count_that_cannot_fit_is_refused_at_once() {
    let spec = busy_after_the_strata();
    let built = spec.build();
    let (_, at) = inner_counts(&spec, &built)[1];
    let mut buf = built.bytes.clone();
    set_i32(&mut buf, at, i32::MAX);
    assert_eq!(
        Map::parse(&buf),
        Err(Error::Truncated {
            needed: at + 4 + 8_589_934_588,
            len: buf.len()
        })
    );
}

/// FMT-076: the terrain program's name is read as ISO-8859-1, one character
/// to a byte, so a byte above 0x7F is the character of that number.
#[test]
fn scmap_terrain_program_name_reads_a_high_byte_as_iso_8859_1() {
    let built = busy_after_the_strata().build();
    let mut buf = built.bytes.clone();
    let name = b"TTerrainTest";
    let at = buf
        .windows(name.len())
        .position(|window| window == name)
        .unwrap_or(0);
    assert!(at > 0, "the program's name is in the map");
    buf[at + name.len() - 1] = 0xFC;
    let map = parsed(&buf);
    assert_eq!(map.terrain_program, "TTerrainTes\u{fc}");
}
