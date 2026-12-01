# ADR-0018: Textures on the map

**Status:** PROPOSED

**Date:** 2026-11-26

## Context

The renderer draws terrain and units as flat colour, and the installed game
supplies textures for both: ground textures named by each map's strata, two
blend masks embedded in each map, and two textures for each unit. They are
block-compressed `.dds` files (DXT1, DXT3, DXT5) and a few uncompressed
32-bit ones. Before anything samples them, the project needs their pixels,
and the map's masks, which the map loader stops short of today.

The texture loader reads headers only: it returns the width, height, and mip
count as stored and checks none of them against the data (FMT-044), which is
the texture half of issue 18. A consumer that sizes a buffer from those words
would allocate whatever a hostile file asks for. This record holds the
choices of the two loaders, the texture loader and the map loader, and nothing
about drawing; later work adds its own sections under Decision.

## Decision

### The loaders

- **The decoder is written here and decodes on the CPU.** The crate that reads
  the header also decodes the pixels of every level into 8-bit red, green,
  blue, alpha, four bytes a pixel, rows in stored order without a flip
  (FMT-064). The block layouts are a published format (FMT-061, FMT-062);
  writing the decoder here adds no dependency, keeps the loader headless
  (AGENTS.md I4), and lets a second decoder in another language check it
  (FMT-077 to FMT-079). The GPU can sample the compressed forms directly
  later; that is a renderer decision and is not made here.
- **Integer arithmetic only (FMT-073).** Floating point is absent from the
  decoder, so every architecture computes the same bytes by construction,
  which the determinism requirement (R2) asks of anything a replay could
  depend on.
- **The rounding rule and its source (FMT-065).** The Khronos Data Format
  Specification (version 1.3, chapter 18) and the Microsoft block-compression
  page state the interpolated colours and alphas as exact quotients
  and say nothing of how a quotient becomes an 8-bit integer; the
  OpenGL extension for S3TC says the same. The sources do not contradict one
  another; they are silent. The rule chosen here is: expand each endpoint to
  8 bits by replicating its high bits (a 5-bit `v` becomes `(v << 3) | (v >>
2)`, a 6-bit one `(v << 2) | (v >> 4)`), then take each quotient of 8-bit
  values to the nearest integer, a tie going up, as `(n + d / 2) / d`. Ties
  occur only for the midpoint of two endpoints. Which rounding the
  original used is not established, so this choice is not claimed to be its,
  and the tests pin this one with values on which truncation gives another number.
- **The colour block of DXT3 and DXT5 (FMT-067, FMT-068).** It is decoded in
  the four-colour form whatever the order of the endpoints, which is the
  wording of the OpenGL extension (FMT-063); its implementation note on
  hardware that does not ignore the order is the known divergence. The census
  of the three sets found no installed block where the choice matters
  (FMT-080).
- **DXT1 (FMT-066).** The endpoints are compared as 16-bit unsigned integers;
  equal endpoints take the three-colour form. Code 3 of that form is black
  with alpha 0, as the Khronos page gives for BC1 with alpha; every other
  DXT1 pixel has alpha 255.
- **Uncompressed 32-bit through the masks (FMT-069).** The masks of the pixel
  format place each channel; each must be one byte-aligned run of eight bits
  and no two may coincide, and a zero alpha mask reads as opaque. This covers
  every installed uncompressed texture the milestone reads and refuses the
  rest by name rather than guessing.
- **Small levels (FMT-070, FMT-082).** A level under four texels on a side is decoded
  from its one block, cropped, with the block's own texel indices; a block that overhangs the edge of a larger level is cropped the same way.
- **What is refused, before anything is sized (FMT-071, FMT-072).** The
  decoder refuses a zero side or one over 8,192 (the largest 2D texture side
  of wgpu's default limits, and four times the installed maximum of 2,048), a
  mip count of zero or beyond one more than the base-2 logarithm of the longer
  side (the installed maximum is 12 levels, on a 2,048 side), a cube map or a
  volume, a FOURCC other than the three, an uncompressed texture that is not
  32 bits or whose masks are not as above, and data that does not hold the
  whole chain. Bytes after the chain are allowed (FMT-064). The allocation
  size comes from one pure function of the header and the data length, and
  cannot exceed 8 bytes for each byte of data, so a file cannot ask for more
  memory than it carries data for. `Header::parse` is unchanged.
- **What the map loader returns and leaves unread (FMT-074 to FMT-076).** The
  map loader reads on past the strata through the nine normal slots, the
  decals, the decal groups, and the embedded normal maps, and returns the two
  masks' bytes and the terrain program's name. It does not look inside a mask
  (the caller decodes it) and it returns no normal slot, decal, decal group,
  or embedded normal map; each is read past with its counts and lengths
  checked against the bytes that remain. A file whose sections after the strata do not run through the high mask,
  which the loader used to accept, is now refused: as truncated where it ends
  early or a count or length outruns the data, and
  as malformed where a count or length is negative. No installed map is among
  them.
- **Digests (FMT-077 to FMT-079).** The three sets the milestone reads (the
  ground textures, the masks, the units' textures) are fixed by a count and
  one combined digest each, which the Rust decoder and the independent script
  reproduce. A digest is a number from which no byte of the game can be
  recovered.

### The textured terrain

The terrain is drawn with the map's own ground textures and masks, blended as
the original's terrain program blends them, and the first slice's height ramp
stays as the fallback. The clauses are REN-092 to REN-117 of
docs/specs/render.md; this section records each choice and its ground.

- **The blend is the original's.** A mask channel's value m weighs
  clamp(2m - 1, 0, 1) (REN-093); the program TTerrain starts from the layer of
  slot 0, blends slots 1 to 4 in turn by the first mask's four channels, and
  lays slot 9 on by its own alpha; TTerrainXP does the same with slots 5 to 8
  by the second mask's channels before slot 9 (REN-094, REN-095). The ground
  is a read of the original's terrain program, effects.scd, member
  effects/terrain.fx, lines 697 to 713 and 728 to 751, stated in this
  project's own words; REN-092 pins the member's size and line count so the
  line numbers stay checkable, and nothing of its text is kept. A slot the map
  leaves unnamed among those its program blends is skipped; REN-096 measures
  that the largest value under such a slot on the installed maps is 34 of 255,
  which weighs nothing, so skipping and weighing are one drawing on every
  installed map.
- **The tiling rule (REN-099, REN-100).** One repeat of a layer covers its stored
  scale in world units on each axis (REN-099, REN-100). The original's shader
  multiplies by a factor the engine sets and does not say how the factor comes
  from the stored scale. The rule is the one the FAF map editor's preview
  uses, at commit bac3e5f478e0293d04a4d18cf8dba95b57b5d49d, in
  Assets/Scripts/Ozone SCMAP Code/ScmapEditor.cs, lines 477, 493 to 500, and
  514, and it fits the installed scales: 4 for most layers, and 26.25 and 128
  for slot 9 on SCMP_012 and SCMP_016, on maps 256 units wide. The head
  accepted it as provisional on 2026-11-26, and the second look of 2026-11-29
  judged it perfect up close, which ends the marking; the section After the
  second look says so.
- **The colour rule is this project's choice (REN-101, REN-102).** The
  original names no colour-space conversion. Textures and masks are uploaded
  as stored bytes in a format that applies none, the layers are blended as
  stored numbers, the blend is multiplied by the first slice's light, and the
  product is decoded by the sRGB transfer function, the exact inverse of the
  encoding an sRGB target applies. So on an sRGB target a texel lit at a factor
  of 1 shows its stored value. The first look judges the choice.
- **The mask's orientation is this project's choice (REN-097, REN-098).** A
  mask is looked up across the whole map; its first stored row lies at the
  north edge and its first column at the west edge, with no flip, and the
  lookup clamps at the edges as the original's mask sampler does. The installed
  files do not say which edge a mask starts at, so the first look judges it.
- **The fallback is the whole terrain (REN-111, REN-112, REN-113, REN-114, REN-116).** When
  the program is none of the three, a file the program draws is missing or
  refused, a mask is missing or refused, or the renderer refuses the set, the
  terrain is drawn by the unchanged height ramp with one notice naming the
  first failing item, its file, the reason, and the count. A terrain with one
  layer left out would show a ground the map does not have and hide the cause;
  a run never ends for a refusal. The readings built where the sources were
  silent: a map that leaves slot 0 or slot 9 unnamed falls back (the skip is for
  slots 1 to 8); a named slot whose stored scale is not finite and positive
  falls back, naming the scale; in `view`, an install whose archives do not
  mount makes every file missing, so the ramp is drawn with its notice; and a
  mask or layer the program does not read is neither decoded nor a reason.
- **What the pixel tests prove and what only a look judges (REN-103, REN-108,
  REN-109).** Every pixel test compares read-back pixels with a number worked
  from a clause, within 2 in 255 a channel, with the nearest lookup at texel
  centres, on the hardware adapter and on the software driver, from literal
  pixels. The binary's lookups are filtered, the two paths differing in the
  samplers alone. Filtering, wrap, and the choice of a mip level are judged by
  the first look; the one measurement taken is how far the two adapters'
  frames differ where a level other than the first is chosen, reported and not
  asserted.
- **The glow map's two omissions (REN-110).** SCMP_023 names the glow program,
  drawn here by TTerrain's rule. The original adds two terms, left out as this
  project's omission: layer two's lookup is shifted by an offset (terrain.fx
  lines 780 and 781), and the output's alpha carries a glow term (lines 782 and
  804).
- **Three clauses of the first slice changed, and why.** REN-021's
  statement is scoped to a terrain drawn by the fallback, because the textured
  terrain's pixels are REN-102's. REN-022's one sentence, that the water's
  colour is told from every terrain colour by its blue channel, is narrowed to
  the colours of the height ramp, by the head's ruling of 2026-11-26, since a
  texel may be bluer than the water. REN-035's order gains the map's textures,
  resolved and decoded after the window and before the upload. The sentence of
  the clauses' prose that listed terrain splatting among later slices now says
  what this slice draws. REN-015, REN-024, REN-029, REN-030, REN-031, and the
  rest stand byte for byte: the textured terrain has a shader module and a
  source function of its own (REN-107), and its vertex keeps 24 bytes.
- **The binary's new dependency.** The binary now depends on the decoder crate
  to decode the textures and masks it hands the renderer; the renderer's own
  dependencies stay four, and no loader type crosses into its signatures,
  which take plain pixel buffers, refused before anything is created and
  leaving the renderer as it was (REN-104, REN-105, REN-106).

### Textures on units

A unit drawn as its mesh is drawn with its own colour texture, and its army's
colour is laid in by the alpha of its second texture. The clauses are REN-118
to REN-140 of docs/specs/render.md; this section records each choice and its
ground. Nothing here is drawn from the unit's other textures: the normal map,
shine, reflection, glow, the environment map, animation, any level of detail
but 0, and any shadow stay out.

- **Textures belong to a model (REN-120, REN-121, REN-122, REN-130).** A model
  may carry coordinate pairs, none or one for each vertex, in a buffer of
  their own of 8 bytes a vertex whose fit is checked before any buffer exists
  (REN-118, REN-119), and may be given a colour texture and a second texture
  by a call of its own after the set is uploaded, naming the model by its
  index. An instance, its two styles, the instance list, and the model's
  24-byte layout stay as ADR-0017 ratified them: the style says how an
  instance is shaded, and a texture is a property of what is drawn, so a lit
  instance of a model that has textures is drawn textured, a lit instance of
  one without as before, and a flat instance flat whatever its model holds. A
  refused pair leaves everything as it was, and a new set drops the textures
  with the set before it. The per-level rules are the terrain's, run by the one
  function both use.
- **The tint is the original's (REN-124).** A texel is the colour texture's
  where the second texture's alpha is 0 and the army's colour where it is 1,
  mixed between: albedo x (1 - a) + army colour x a. The ground is a read of the
  original's unit shader, effects.scd, member effects/mesh.fx, lines 2189,
  3056, and 2579 for the Unit, Insect, and Aeon techniques, whose colour
  functions are at lines 2170, 3041, and 2567; REN-136 pins the member's size
  and line count. The sum is made in stored numbers, with the army colour
  encoded by the transfer function (REN-123), lit by REN-052's factor, and decoded as
  REN-101 does, so a stored value reads as it does on the terrain; that is
  this project's choice, judged at the second look.
- **A fourth module draws them (REN-125, REN-126, REN-127, REN-139).** The
  textured lit pipeline's source is a module of its own with its own entry
  points, so the models' module and REN-054 stand; it is drawn within the lit
  step, with the lit depth test, depth writes, and culling, and a textured model's
  two textures are bound in a group of their own beside the frame's. Its pixels
  are tested against the colour function in three target formats, with a tilted
  model at a scale other than 1 and a dimmed colour.
- **The colour texture's alpha is not read (REN-137, REN-134).** The three
  techniques take the colour texture's red, green, and blue only
  (mesh.fx lines 2170 to 2206, 3041 to 3068, and 2567 to 2594). A three-colour
  block's code 3 decodes to black with alpha 0, and the census finds such blocks
  everywhere: 381 of the 526 colour textures are DXT1 and each holds some,
  1,226,693 blocks in all, 2,528 in the three DXT1 files of the committed log's
  five kinds. They are drawn black, as a hardware decoder gives them. The second
  look asks whether black shows on a unit where the original shows none.
- **The coordinate is used as stored and repeats (REN-128).** No flip, v = 0 at
  the texture's first stored row, repeat addressing, because 718 vertices of the
  installed lod0 meshes lie outside 0 to 1 and the lines read show no flip
  (mesh.fx lines 2184, 2185, 3049, and 3050). The binary's lookups are
  filtered with the levels and the pixel tests' are nearest, the sampler's
  filtering being the only difference (REN-129). The second look judges the
  orientation.
- **An unfinished unit's dimming (REN-138).** The binary hands a lit instance
  the army's colour dimmed by the unit's progress (REN-088). The first
  reading dimmed only the parts the second texture's alpha lays that colour in,
  and the second look found a turret under construction looking finished; the
  whole unit is now dimmed, by a factor the instance carries, as the section
  After the second look records.
- **The families (REN-131).** A kind's family is the first ShaderName of its
  blueprint's Display.Mesh.LODs, read through the parsed blueprint as the
  scale is, and the recorded families are Unit, Insect, and Aeon, whose
  techniques were read for the tint and for the colour texture's alpha
  (mesh.fx lines 4706, 5080, and 5144). The Seraphim technique (line 5210) is
  not read, so a Seraphim kind is drawn untextured and named, by the head's
  ruling of 2026-11-26. A kind's two files are found by the naming convention
  alone, `units/<id>/<id>_albedo.dds` and `_specteam.dds`, because the
  blueprint's own texture keys name another level of detail for most kinds.
- **The kinds drawn untextured and the notice (REN-133, REN-140).** A kind
  whose family is not recorded, whose blueprint names none, whose file is
  missing or refused, or whose pair the renderer refuses is drawn as before and
  named once on stderr, with its reason and the count. The summary line on
  stdout is unchanged, so REN-072, REN-089, and REN-091 stand.
- **When the textures are read (REN-132, REN-135).** After the window, in the
  step that uploads the model set, through the archive reader the run mounted to
  resolve its kinds, which the terrain's step borrows first; the resolving of
  kinds before the window (REN-084) is unchanged, so the family is read in this
  step from the blueprint read again. Only what is drawn is read: on the
  committed log, ten texture files decoding to 28,661,064 bytes with every
  level. A load that is slow is measured and reported, not remedied here.
- **Which earlier clauses changed, and why.** REN-043 names the coordinate pairs
  and the two new refusals; REN-052 says a lit instance of a model with
  textures takes REN-124's colour; REN-081 says the model built from a mesh
  takes the first coordinate pairs and that the second pairs are not read;
  REN-090 is restated for a textured commander, whose frame no longer shows its
  army's colour times a light across the whole mesh; REN-082's last sentence
  was narrowed by the head's ruling of 2026-11-29, so that the one name a
  faction shares, Aeon, stands only in the list of the shader families
  (REN-131). Every other clause from REN-001 to REN-117 stands byte for
  byte.

### The camera on the ground and the facing

The second look is the head's one look at the textured units and the fixes
together, by the head's ruling of 2026-11-29. The camera of ADR-0016 stood its
target on the plane at the map's highest point, which at the closest zoom
left the eye 36.4 world units along the view from the ground over the
committed log's map and 43.1 at the median over the 60 installed maps, where
the design intends 8; the head's first look could not compare the ground
close up for want of zoom, and the head's words do not say which window zooms in
less.
The clauses are REN-009, REN-014, REN-036, REN-141, REN-142, REN-143, REN-144,
REN-145, REN-146, REN-147, REN-148, REN-149, REN-150, REN-151, REN-152,
REN-153, REN-154, REN-155, REN-156, and REN-157 of docs/specs/render.md; this section records each choice
and its ground.

- **The target's elevation falls with the zoom (REN-142, REN-009).** At the far
  end the target is the map's highest elevation, so the strategic view, its
  extent, and where every point of the map falls on the screen are as they
  were; at the near end it is the drawn ground's elevation under the target;
  between, it falls linearly with the zoom's nearness. The ground is the
  terrain mesh's own height (REN-069), which each camera operation takes by
  reference, so the camera stays a small copied value that holds no heights and
  the elevation is derived each time, never stored from an earlier frame.
  The near distance of 8 and the near pitch of 35 degrees are unchanged: what
  the original's closest distance is, is not known.
- **The eye keeps a world unit over the ground near it (REN-141, REN-143).**
  A target on low ground at the closest zoom puts the eye 8 sin(35 degrees)
  = 4.59 above the ground under it, and a ridge south of the target, where the
  eye stands, could rise past that. The eye must be at least 1 world unit above
  the drawn ground within a radius of the camera's distance, and the target is
  raised by the least amount that gives it, never lowered, with the eye's x and
  z, the distance, and the pitch unchanged. The highest drawn ground within a
  radius is a query of the mesh that never answers below the surface and no
  higher than the highest vertex of the cells the disc touches, so the
  clearance is never short and the answer costs one pass over those cells,
  with the map's highest vertex as the early answer. The query runs for the
  drawn camera in every drawn frame, and between the two ends of the zoom its
  disc can reach most of a map's cells, so its cost grows with the map's area;
  whether it needs a faster form is open. The clearance of 1 is this
  project's choice.
- **The near plane follows (REN-014, REN-144).** A vertex within the eye's
  radius is at least the lesser of the eye's clearance and the radius away, and
  a vertex in the view has a depth of at least its distance times cos(t), t
  being the angle from the view axis to a corner ray; the near plane is half of
  that. At the far end it is cos(t) / 2 of the distance, nearer than the half
  the earlier rule gave. The far plane keeps its bound, which holds because
  the target never rises above the highest vertex.
- **What the closest zoom measures (REN-145).** On the committed log's map at
  the near end over its median ground the eye stands 8 world units along the
  view from the ground under the screen's centre. Whether the closest view
  now compares with the original is the look's to judge. A pixel test draws the
  near end over flat ground in the three target formats and expects ground in
  the top row; the earlier camera, whose target stood on the plane at the map's
  highest point, saw so far along the ground from that height that the top rows
  of the same 128-unit map were the clear colour (REN-155).
- **Zooming in moves toward the cursor (REN-146, REN-147, REN-148).** The head
  observed that the original's zoom in only moves the view toward the cursor
  and that zooming out goes straight back. The ray from the drawn camera's eye
  through the cursor's pixel finds the drawn surface as REN-146 states. The
  first reading moved the goal's target a share of the way toward that point at
  each step and left the pointed place out of view over a whole zoom; the
  section After the second look records the rule that replaced it, and the
  section The camera as the original was observed the zoom's step and pitch it
  now runs at. A step out, a cursor that is not in the window, and a ray that
  meets no ground take the straight zoom.
- **The glide and the held keys (REN-036, REN-149, REN-150, REN-151, REN-152, REN-153, REN-154).** Input moves a
  goal camera and the camera that is drawn approaches it each drawn frame by
  one fraction, 1 - exp(-t / 0.08 seconds), of the remaining distance and
  target, which composes (two steps equal one of their sum) and never passes the
  goal, and which stays inside REN-013's region, since the region is convex.
  The 0.08 seconds is this project's choice within 0.05 to 0.2. A pan key is
  held, not stepped: the goal moves at 1.0 times its distance a second, about
  what 0.04 of the distance at a keyboard's usual repeat rate gave. A tap between
  frames counts for the next frame's time, a key's repeat adds nothing, and
  losing the focus releases every key. The cameras change only in a drawn frame
  and the time applied is that since the previous drawn frame, none after a
  frame not drawn, so a window minimized with a key held does not jump on its
  return and REN-038 stands as written. The replay's clock is not this time.

- **Structures face south (REN-156, REN-157, REN-080).** The head reported on
  2026-11-23 that buildings always face south and that a factory faces south
  with vehicles exiting there; the renderer drew every mesh at the heading the
  simulation holds, which for a structure is east. A unit drawn as its mesh whose
  kind's categories hold STRUCTURE is now placed as a quarter turn places it,
  its mesh's +z along world +z, decided where the instance list is built, so
  the simulation is not touched and a structure's heading stays what it is.
  The rule is the category alone, not the absence of motion: the two differ on
  15 of the 568 installed kinds, one holding STRUCTURE and moving, fourteen
  with no motion and no STRUCTURE, and the one that moves is drawn facing south
  too. The markers do not change. Whether a drawn unit is the mirror image of
  the original is not concluded here.

- **The head's observations are records (REN-147, REN-080, REN-099, REN-101).**
  Three records of what the head observed in the original sit under
  tools/spec_eval/sim/observed/, each named by the clause that cites it:
  REN-147.toml holds the two zoom answers of 2026-11-27 (zooming out goes
  straight back, zooming in only moves the view toward the cursor, the copy
  being Forged Alliance from Steam); REN-080.toml holds the word of 2026-11-23
  that buildings always face south, given from memory for the buildings and the
  factory; REN-099.toml holds the first look of 2026-11-29, made with the
  original running beside the window on SCMP_012 and SCMP_016, which REN-101
  cites too. A field the head did not state reads "not stated by the observer".
  No clause is tested against a record, none being of the observed class. The
  tiling rule stays provisional: the first look judged the pattern size about
  the same and could not compare it close up, and the next look asks, as an item
  of its own, whether the ground's pattern matches the original at the closest
  zoom; if it does, the close removes the marking from REN-099 and from this
  record's tiling line, and if it does not, the rule's rework is that look's
  finding.
- **What the second look judges of the fixes.** Whether the closest view now
  compares with the original, the ground's pattern compared close up (the
  tiling rule, still provisional), the cursor's share of 0.5, the feel of the
  glide and of a held pan, and whether structures face south.

### After the second look

The second look of 2026-11-29 was the head's one look at the textured units and
the fixes together, beside the original. The head's answers and choices are in
the three observation records REN-147.toml, REN-099.toml, and REN-080.toml of
tools/spec_eval/sim/observed/, each under a table named look_2026_11_29, with
the build and platform of the October record by the head's "yes" to the same
setup and the maps compared "not stated by the observer". This section replaces
two statements of the camera section above: that the tiling rule stays
provisional (the bullets on the first look's records and on what the second
look judges), and that the cursor's share is 0.5.

- **The tiling rule is no longer provisional (REN-099).** The head wrote "the
  grounds pattern up close is perfect!" beside the original, which answers the
  close comparison the first look could not make. The rule stands as built,
  with no number moved, and its marking is gone from the clause and from the
  bullet above. The same answer judged the closest zoom, "the zoom is about as
  close", which stays as built (REN-145), and the facing: "turrets face south,
  not sure how to check the labs for you", so REN-080 records that the second
  look saw turrets face south and judged no other structure.
- **The cursor holds the pointed place (REN-147, REN-148).** The head wrote
  that in the original the view "always ended up pretty much where the cursor
  was pointed", and that here "i zoom into a corner of the map and i don't see
  the corner!". Every rule that moves the target a share of the way toward a
  point taken afresh at each step leaves the place out of view, because the
  share is exact only for a view direction that does not change and the pitch
  falls from 90 to 35 degrees over the range; a rule with no memory that
  re-casts after each step loses the place for good once the clamp of REN-013
  has made it slip. The head chose "Keep it under the cursor": the place under
  the cursor when the zoom in starts is still under it when it stops, as far as
  the map's edge allows, the glide letting it lag during the motion. The
  binary therefore remembers the place first pointed at, an anchor of its
  motion module that ends on the cursor moving more than 2 pixels, a step out,
  held pan keys moving the goal, Home, the cursor leaving, the focus lost, the
  size changing, or a frame that draws no image; the camera stays a small
  value and holds none. Each step toward the near end solves the goal's target
  so that the ray through the anchor's pixel meets the anchor's place, in
  exactly 4 passes that each settle the elevation and clamp, so the count is
  fixed and the clamp's slip at the map's edge comes back as the clamp widens.
  On flat ground the six cases of the clause ended under the cursor within
  1e-5 world units when this was built, which is what was measured; the test
  allows 0.01.
- **A unit under construction is dimmed whole (REN-124, REN-138, REN-158).**
  The head wrote that a defence turret under construction "shows it fully
  textured as if it were already constructed", and chose "Dim the whole unit":
  darkened from 40 percent at the start to full when complete, as flat-coloured
  units were before textures. The textured fragment is the factor f times the
  colour of REN-124 for the army colour undimmed, c over f, so a fully army
  coloured texel shows the instance's colour itself. The factor reaches the
  renderer as one more number on the instance, which the head chose over a
  second list of factors: one list and one buffer, with nothing that two lists
  must keep in step. That changes two ratified clauses, REN-045 (an instance is
  80 bytes) and REN-046 (it holds its factor, refused unless above 0 and at most 1), and
  ADR-0017 gains a dated entry saying so. The lit and flat module reads past
  the factor, since an untextured unit's colour is already dimmed. The pixels
  agreed with the clause within 1 in 255 on the hardware adapter and on the
  software driver when this was built, which is what was measured; the test
  allows 2 in 255.
- **The frame's time and inputs (REN-154, REN-160).** The window used to step
  the cameras before it asked for the frame's texture, and a frame whose
  texture did not come was not told to the clock, so after an occlusion the
  next drawn frame applied the whole time away and every input gathered
  meanwhile. A frame now steps the cameras only after its texture is acquired
  and one pure function decides the step; a frame that draws no image applies
  nothing, is told to the clock as skipped, drops its inputs, and ends the
  anchor. The time a drawn frame applies is capped at 0.25 seconds, so neither
  the glide nor a held key moves the view by a stall. The cap is this
  project's choice, which the head's short look judges. The replay's own
  clock, which paces the simulation, is untouched.
- **A faster highest-ground query (REN-159).** The camera derives its elevation
  from the ground in every drawn frame and the query scanned every cell its
  disc touched, 4.6 to 9.9 milliseconds in the worst step on the installed
  maps of 2,048 cells a side. The head lifted the ban on performance work for
  this query alone. The mesh builds a hierarchy of block maxima once; a block
  the disc misses is skipped, a block it covers answers by its maximum, and
  only the blocks its edge crosses are opened, with the answer exactly the
  clause's, the highest vertex among the cells whose closed rectangle meets the
  closed disc. A disc over most of a grid of 1,024 cells a side opens 15,957
  blocks and cells, against a bound of 20,000 and the grid's million cells.
  A comparison made once, recomputed by no test, took each cell's rectangle
  from its own drawn vertices and compared the new query with a scan of every
  cell over 168,000 discs on 42 literal grids: the new query equalled the scan
  in every one, and the earlier query answered higher than the scan in 2,645 of
  them and never lower, 2,625 with the disc's centre outside the extent and 20
  with the centre exactly on the east edge, for example a disc of radius 20
  about (40, 30) on a grid of 4 by 4 cells over 40 by 40, which meets the
  first row only at the south-east corner of its last cell and which still took
  the vertex at (20, 0), a corner of no cell the disc meets. The new query
  follows the clause. The camera holds no hierarchy and no reference to the
  mesh. No test asserts a time. Measured once, on 2026-11-29, on one desktop
  machine, in a release build, and recomputed by no test, the worst settling
  step across the zoom takes 0.10 to 0.15 ms on the six installed maps of 2,048
  cells a side, where it took 4.6 to 9.9 ms, and 0.07 ms on the maps of 1,024
  cells a side, where it took 0.5 to 2.3 ms.
- **Two numbers of the camera section.** The 36.4 and 43.1 world units of the
  eye's distance along the view were measured once, on 2026-11-29, over the
  install, and nothing recomputes them.
- **What the short look judges.** The feel of the cursor's hold against the
  original, a unit under construction reading as unfinished, and the cap of
  0.25 seconds are this project's choices, and the head's short look at them
  is their evaluator.

### The camera as the original was observed

The head's third look, on 2026-11-30, put `supercom view` and `supercom replay`
beside the original and found three things against it: the tilt, the speed of
the wheel's zoom, and how close the zoom goes. The head then ran the original
with its own console logging its camera, and the numbers below are what that
log held. The head's words and the numbers are in
tools/spec_eval/sim/observed/REN-161.toml. This section replaces the camera
section's statements of the near distance of 8, the near pitch of 35 degrees,
and the eye's height of 8 sin(35 degrees) over the target at the closest zoom,
and its 45-degree lens and the step of 0.02 of the range that
docs/adr/0016-first-light-renderer.md gives.

- **What the head said and chose.** At the look: "the camera tilts too much
  while zooming. in Forged Alliance it is just a slight tilt, if at all, but
  look like its almost top down all the way. maybe the last 10% of zoom tilts
  10%. and the zoom in needs to be faster; i can zoom all the way in from all
  the way out in FA with 3 rolls of the scroll wheel. the zoom to cursor seems
  to be correct, though." Asked when to fix the tilt and the step, the head
  answered "Now, before the close as recommended. the FA scroll is 19 clicks on
  the scroll wheel to zoom all the way in; supercom is 40 almost. and FA zooms
  in on that map to have the commanders torso to his feet in view, so closer
  than supercom as well". The head admitted REN-009, REN-068, and REN-087 to
  change with the camera, by dialog; REN-010 and REN-012 were the clauses the
  two complaints named.
- **What was logged, and how.** The head started the original with a log file
  and typed into its console three lines that log the world camera's saved
  settings and the place under the mouse five times a second. In the second
  run the head zoomed all the way in and back out one wheel click at a time on
  a square map 256 units a side, which gave the rested values of the zoom and
  the pitch after each click, 19 each way. In the third run the head held the
  mouse in each corner of the screen at three zooms, which gave the lens. The
  screen was 3440 by 1440 pixels, as the head states, and the fit gave a ratio
  of 2.390 beside it.
- **The numbers and what each rests on.** Measured: one click multiplies the
  original's zoom by 2 to the power -0.4 in (0.75786) and 0.4 out (1.31951),
  as every full click of the two runs does within a relative 1e-5; the zoom's
  number, the width of the view at the point looked at, is 5 world units at
  the closest, which is 3.92421 from the target here (the fit of the eye's
  distance there is 3.9164); the pitch there is 40 degrees; the lens there is
  65.05 degrees wide and 29.87 high on that screen. The pitch is linear in the
  logarithm of the zoom in the original. This project's choice, judged by the
  head at the fourth look: the horizontal angle of 65 degrees held on screens
  of other shapes (the vertical field being the horizontal tangent over the
  aspect ratio) and at every zoom; the far end as the strategic view of
  REN-010 with the pitch straight down there, where the original's far end
  lies farther out and its pitch is 89.9 degrees; and the fast speed of four
  lines' worth.
- **What was not measured.** The original's lens on a screen of another
  shape, its lens at its far end (it narrows a little toward it), its fast
  zoom, its pan, and its glide. None of them is built.
- **The clauses.** REN-009 (the lens), REN-010 (the step, the near end, the
  far end's tangents), and REN-012 (the pitch) change in their rules, and
  REN-161, in the observed class, states the numbers measured and is tested
  against the record. REN-144 (the corner angle's formula), REN-145 (the near end's
  distance and pitch), and REN-146 (the ray's two tangents) change in their
  rules with the lens. REN-068 and REN-087 change in the literal ends of their
  tests only, as do REN-142 (its elevations), REN-147 (the south-edge place
  moves from 0.97 to 0.99 of the side, where the clamp still binds under the
  new lens), and REN-090 (its counts). REN-016 and REN-017 stand. With the
  horizontal field held, the extent's width alone bounds the far end from
  below, so an extent wider than 5 world units is never refused for its aspect
  ratio; a narrower one is still refused when its height times the aspect
  ratio is also 5 or less, and REN-016's test keeps such a case.
- **What the lens moves that passed before, and is judged again.** The pan's
  speed across the screen (it is 1.0 times the distance a second, and the view
  is 1.27 times the distance wide), the size of the markers on the screen
  (0.02 of the distance), and the number of wheel lines for the whole zoom on
  a map 256 units a side: 17.3 on the head's screen, which is 18 clicks with
  the last cut short, and 16.3 on a screen 16 by 9, against the original's
  18.6 and its 19 clicks, because this project's far end shows the map filling
  the screen's height.

## Consequences

- A later renderer unit receives decoded levels and masks without trusting a
  header, and can compare its own sampling against the same sets.
- The decoder's memory for a worst-case file is bounded by its data, not by
  its header; a consumer that decodes a whole set at once still pays the sum
  of the decoded sizes, about 3 GiB for the units' two textures,
  unless it decodes one file at a time.
- The rounding is the project's, not the original's; if a side-by-side
  observation shows a last-bit difference that matters, this section is the
  place to revise it, and the three digests change with it.
- The map loader now refuses a file that the earlier one accepted when what
  follows its strata does not run through its masks; the 60 installed maps all do.
- A map's textures cost time at the start of a run: the install's archives
  mount in several seconds on the machine of the first measurement, and the six
  textures and the mask decode in a fraction of that. `view` mounts them once,
  after the window opens, and draws no frame until the mount and the decode
  are done; `replay` reads the textures through the archives it mounted before
  the window to resolve its unit kinds, so a run mounts them once. Nothing is
  cached or threaded in this version.
- A unit's textures cost time at the start of a run, after the window opens:
  the ten files of the committed log decode in a fraction of the archives'
  mount. A map of many kinds reads and decodes each kind's two files, without
  a cache; if that is slow on a larger match, the measurement is the ground for
  a cache or a thread, which this record does not add.
