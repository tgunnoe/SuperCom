//! The textured models' pure rules, with every expected number written here
//! as a literal worked from the clause (REN-118 to REN-140), never read
//! from a constant or a function of the crate.

use supercom_render::{
    Error, Filtering, Model, ModelTextures, TextureFault, TextureItem, TextureLevel, check_model,
    check_model_textures, coordinates_fit, model_fits, srgb_decode, srgb_encode,
    textured_model_color,
};

fn near(a: f32, b: f32, tolerance: f32) -> bool {
    (a - b).abs() <= tolerance
}

fn near3(a: [f32; 3], b: [f32; 3], tolerance: f32) -> bool {
    a.iter().zip(b).all(|(a, b)| near(*a, b, tolerance))
}

// REN-119
#[test]
fn render_model_coordinate_fit_is_a_pure_function_of_counts_and_limits() {
    // 8 bytes a pair: 4 pairs are 32 bytes, so a limit of 32 fits them and
    // one of 31 does not.
    assert_eq!(coordinates_fit(4, 32), Ok(()));
    assert_eq!(coordinates_fit(0, 0), Ok(()));
    assert_eq!(
        coordinates_fit(4, 31),
        Err(Error::ModelCoordinatesTooLarge {
            coordinates: 4,
            bytes: 32,
            limit: 31
        })
    );
    // A count whose bytes overflow a u64 is refused with the saturated size.
    assert_eq!(
        coordinates_fit(usize::MAX, u64::MAX),
        Err(Error::ModelCoordinatesTooLarge {
            coordinates: usize::MAX,
            bytes: u64::MAX,
            limit: u64::MAX
        })
    );
    // The vertex buffer stays 24 bytes a vertex: 4 vertices are 96 bytes.
    assert_eq!(model_fits(4, 3, 96), Ok(()));
    assert!(matches!(
        model_fits(4, 3, 95),
        Err(Error::ModelTooLarge {
            buffer: "vertex",
            bytes: 96,
            ..
        })
    ));
}

fn level(width: u32, height: u32) -> TextureLevel {
    TextureLevel {
        width,
        height,
        rgba: vec![7; usize::try_from(width * height * 4).unwrap_or(0)],
    }
}

fn chain(sides: &[(u32, u32)]) -> Vec<TextureLevel> {
    sides.iter().map(|&(w, h)| level(w, h)).collect()
}

fn good() -> ModelTextures {
    ModelTextures {
        filtering: Filtering::Linear,
        colour: chain(&[(4, 4), (2, 2), (1, 1)]),
        second: chain(&[(2, 2), (1, 1)]),
    }
}

fn fault(item: TextureItem, fault: TextureFault) -> Result<(), Error> {
    Err(Error::Texture { item, fault })
}

// REN-121
#[test]
fn render_model_texture_checks_refuse_each_fault() {
    let check = |textures: &ModelTextures| check_model_textures(2, 5, true, textures, 4, 16);
    assert_eq!(check(&good()), Ok(()));
    // The index, then the coordinate pairs, then the binding count, each
    // before any level.
    assert_eq!(
        check_model_textures(5, 5, true, &good(), 4, 16),
        Err(Error::ModelTextureIndex {
            model: 5,
            models: 5
        })
    );
    assert_eq!(
        check_model_textures(9, 5, false, &good(), 4, 16),
        Err(Error::ModelTextureIndex {
            model: 9,
            models: 5
        }),
        "an index the set does not hold comes before the pairs"
    );
    assert_eq!(
        check_model_textures(2, 5, false, &good(), 4, 16),
        Err(Error::ModelWithoutCoordinates { model: 2 })
    );
    let broken = ModelTextures {
        colour: Vec::new(),
        ..good()
    };
    assert_eq!(
        check_model_textures(2, 5, false, &broken, 4, 1),
        Err(Error::ModelWithoutCoordinates { model: 2 }),
        "the pairs come before the binding count"
    );
    assert_eq!(
        check_model_textures(2, 5, true, &broken, 4, 1),
        Err(Error::TextureBinding {
            needed: 2,
            limit: 1
        }),
        "the binding count comes before the levels"
    );
    assert_eq!(check_model_textures(2, 5, true, &good(), 4, 2), Ok(()));
}

type Make = dyn Fn(Vec<TextureLevel>) -> ModelTextures;

// REN-121
#[test]
fn render_model_texture_checks_name_each_level_fault_and_the_texture() {
    let check = |textures: &ModelTextures| check_model_textures(2, 5, true, textures, 4, 16);
    // Each level fault of each texture, naming the model and the texture.
    let colour = |colour: Vec<TextureLevel>| ModelTextures { colour, ..good() };
    let second = |second: Vec<TextureLevel>| ModelTextures { second, ..good() };
    let item = [TextureItem::ModelColour(2), TextureItem::ModelSecond(2)];
    let sets: [(&Make, TextureItem); 2] = [(&colour, item[0]), (&second, item[1])];
    for (make, item) in sets {
        assert_eq!(
            check(&make(Vec::new())),
            fault(item, TextureFault::NoLevels)
        );
        let mut zero = chain(&[(2, 2)]);
        zero[0].width = 0;
        zero[0].rgba.clear();
        assert_eq!(
            check(&make(zero)),
            fault(item, TextureFault::ZeroSide { level: 0 })
        );
        assert_eq!(
            check(&make(chain(&[(8, 2)]))),
            fault(
                item,
                TextureFault::Oversize {
                    level: 0,
                    side: 8,
                    limit: 4
                }
            )
        );
        let mut short = chain(&[(2, 2)]);
        short[0].rgba.pop();
        assert_eq!(
            check(&make(short)),
            fault(
                item,
                TextureFault::Bytes {
                    level: 0,
                    expected: 16,
                    found: 15
                }
            )
        );
        assert_eq!(
            check(&make(chain(&[(4, 4), (1, 1)]))),
            fault(item, TextureFault::Chain { level: 1 })
        );
        assert_eq!(
            check(&make(chain(&[(1, 1), (1, 1)]))),
            fault(item, TextureFault::Chain { level: 1 }),
            "no more levels than the first side allows"
        );
    }
    // The colour texture is checked before the second.
    let both = ModelTextures {
        colour: chain(&[(4, 4), (1, 1)]),
        second: Vec::new(),
        ..good()
    };
    assert_eq!(
        check(&both),
        fault(
            TextureItem::ModelColour(2),
            TextureFault::Chain { level: 1 }
        )
    );
}

// REN-123
#[test]
fn render_srgb_encode_pins_four_values_and_inverts_decode() {
    for (linear, stored) in [
        (0.0, 0.0),
        (0.003_130_8, 0.040_449_94),
        (0.01, 0.099_85),
        (0.5, 0.735_357),
        (1.0, 1.0),
    ] {
        assert!(
            near(srgb_encode(linear), stored, 1e-5),
            "encode {linear} is {}, want {stored}",
            srgb_encode(linear)
        );
    }
    for value in [0.0, 0.001, 0.003_130_8, 0.2, 0.5, 0.9, 1.0] {
        let back = srgb_decode(srgb_encode(value));
        assert!(near(back, value, 1e-6), "decode(encode({value})) = {back}");
    }
}

/// The normal along the light direction (REN-015): a lit factor of 1.
const LIGHT: [f32; 3] = [-0.36, 0.8, -0.48];
const TEXEL: [u8; 4] = [200, 100, 50, 255];
const ARMY: [f32; 3] = [0.8, 0.2, 0.1];

fn second(alpha: u8) -> [u8; 4] {
    [0, 0, 0, alpha]
}

// REN-124
#[test]
fn render_textured_model_color_cases() {
    // A second alpha of 0 shows the colour texture alone, of 255 the army's
    // colour alone, and of 128 the stored mix; the light is 1.
    for (alpha, want) in [
        (0, [0.577_580_4, 0.127_437_7, 0.031_896_0]),
        (255, [0.8, 0.2, 0.1]),
        (128, [0.683_953_8, 0.161_485_8, 0.060_545_7]),
    ] {
        let got = textured_model_color(TEXEL, second(alpha), ARMY, 1.0, LIGHT);
        assert!(
            near3(got, want, 1e-4),
            "alpha {alpha}: {got:?}, want {want:?}"
        );
    }
    // The second texture's red, green, and blue are unread.
    assert!(near3(
        textured_model_color(TEXEL, [255, 255, 255, 128], ARMY, 1.0, LIGHT),
        [0.683_953_8, 0.161_485_8, 0.060_545_7],
        1e-4
    ));
    // The normal is renormalized: (0, 0.2, 0.15) is (0, 0.8, 0.6) of length
    // 0.25, whose light is 0.3 + 0.7 * 0.352 = 0.5464; an unrenormalized
    // normal would give 0.3 + 0.7 * 0.088 and another colour.
    let got = textured_model_color(TEXEL, second(128), ARMY, 1.0, [0.0, 0.2, 0.15]);
    assert!(
        near3(got, [0.180_551_8, 0.046_815_2, 0.019_407_9], 1e-4),
        "a tilted normal of length 0.25: {got:?}"
    );
    // Straight up, the light is 0.86.
    let up = textured_model_color(TEXEL, second(128), ARMY, 1.0, [0.0, 1.0, 0.0]);
    assert!(
        near3(up, [0.487_679_6, 0.117_400_7, 0.044_973_4], 1e-4),
        "straight up: {up:?}"
    );
}

// REN-137
#[test]
fn render_textured_model_color_does_not_read_the_colour_textures_alpha() {
    // The colour texture's alpha is not read: 0 and 255 give one colour,
    // and a texel a transparent code decodes to, black with alpha 0, is
    // black where the second texture's alpha is 0.
    let with =
        |alpha: u8| textured_model_color([200, 100, 50, alpha], second(128), ARMY, 1.0, LIGHT);
    assert!(near3(
        with(0),
        [0.683_953_8, 0.161_485_8, 0.060_545_7],
        1e-4
    ));
    assert_eq!(with(0), with(255));
    assert_eq!(with(0), with(77));
    let black = textured_model_color([0, 0, 0, 0], second(0), ARMY, 1.0, LIGHT);
    assert!(near3(black, [0.0, 0.0, 0.0], 1e-6), "black: {black:?}");
}

// REN-138
#[test]
fn render_textured_model_is_dimmed_whole_by_the_instance_factor() {
    // The colour texel (200, 120, 60) and the army colour (0.9, 0.1, 0.1)
    // along the light: the instance's colour is the army's times the
    // factor, and the factor dims the whole fragment once.
    let texel = [200, 120, 60, 255];
    let army = [0.9, 0.1, 0.1];
    for (factor, shows_texture, shows_army) in [
        (0.4, [0.231_03, 0.075_13, 0.018_07], [0.36, 0.04, 0.04]),
        (0.7, [0.404_31, 0.131_47, 0.031_63], [0.63, 0.07, 0.07]),
        (1.0, [0.577_58, 0.187_82, 0.045_19], [0.9, 0.1, 0.1]),
    ] {
        let colour = army.map(|c| c * factor);
        let texture_part = textured_model_color(texel, second(0), colour, factor, LIGHT);
        assert!(
            near3(texture_part, shows_texture, 1e-4),
            "factor {factor}, second alpha 0: {texture_part:?}, want {shows_texture:?}"
        );
        let army_part = textured_model_color(texel, second(255), colour, factor, LIGHT);
        assert!(
            near3(army_part, shows_army, 1e-4),
            "factor {factor}, second alpha 255: {army_part:?}, want {shows_army:?}"
        );
    }
    // A factor of 1 is REN-124's colour as it stands, and the dimmed
    // colour texture's part is the undimmed one times the factor.
    let whole = textured_model_color(texel, second(0), army, 1.0, LIGHT);
    let dimmed = textured_model_color(texel, second(0), army.map(|c| c * 0.4), 0.4, LIGHT);
    assert!(near3(dimmed, whole.map(|c| c * 0.4), 1e-5), "{dimmed:?}");
}

fn triangle() -> Model {
    Model {
        coordinates: Vec::new(),
        positions: vec![[0.0, 0.0, 0.0], [0.0, 0.0, 1.0], [1.0, 0.0, 0.0]],
        normals: vec![[0.0, 1.0, 0.0]; 3],
        indices: vec![0, 1, 2],
    }
}

// REN-118
#[test]
fn render_model_check_refuses_each_coordinate_fault() {
    // Coordinate pairs: none or one a vertex, and finite; the count is
    // checked after the normals' count and before the indices, a
    // non-finite pair after a non-finite position or normal and before a
    // short normal.
    let with_pairs = |pairs: Vec<[f32; 2]>| Model {
        coordinates: pairs,
        ..triangle()
    };
    assert_eq!(check_model(0, &with_pairs(vec![[0.0, 0.0]; 3])), Ok(()));
    for count in [1_usize, 2, 4] {
        assert_eq!(
            check_model(9, &with_pairs(vec![[0.5, 0.5]; count])),
            Err(Error::ModelCoordinateCount {
                model: 9,
                vertices: 3,
                coordinates: count
            }),
            "{count} pairs"
        );
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut pairs = vec![[0.25, 0.75]; 3];
        pairs[2][1] = bad;
        assert_eq!(
            check_model(9, &with_pairs(pairs)),
            Err(Error::ModelCoordinateNonFinite {
                model: 9,
                vertex: 2
            }),
            "pair {bad}"
        );
    }
    let mut counted_first = with_pairs(vec![[0.0, 0.0]; 2]);
    counted_first.indices = vec![0, 1, 9];
    assert_eq!(
        check_model(9, &counted_first),
        Err(Error::ModelCoordinateCount {
            model: 9,
            vertices: 3,
            coordinates: 2
        }),
        "the count comes before the indices"
    );
    let mut normals_first = with_pairs(vec![[0.0, 0.0]; 2]);
    normals_first.normals.pop();
    assert_eq!(
        check_model(9, &normals_first),
        Err(Error::ModelNormalCount {
            model: 9,
            positions: 3,
            normals: 2
        }),
        "the normals' count comes before the pairs'"
    );
    let mut wild_first = with_pairs(vec![[f32::NAN, 0.0]; 3]);
    wild_first.positions[0][0] = f32::NAN;
    assert_eq!(
        check_model(9, &wild_first),
        Err(Error::ModelNonFinite {
            model: 9,
            vertex: 0
        }),
        "a position comes before a pair"
    );
    let mut short_last = with_pairs(vec![[f32::INFINITY, 0.0]; 3]);
    short_last.normals[0] = [0.0; 3];
    assert_eq!(
        check_model(9, &short_last),
        Err(Error::ModelCoordinateNonFinite {
            model: 9,
            vertex: 0
        }),
        "a pair comes before a short normal"
    );
}
