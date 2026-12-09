//! The runtime asset pack: a zero-copy container for converted geometry and
//! textures.
//!
//! ## Design goal: no parsing on the PSP
//!
//! The PSP has a 333 MHz CPU and no memory to spare for a second copy of the
//! asset set. So the pack is laid out exactly as the hardware wants it:
//!
//! * Vertex, index, texel and palette blocks are **16-byte aligned**, because
//!   the GE DMAs them directly and unaligned data silently renders garbage.
//! * Everything is **little-endian**, matching the PSP, so loading is a
//!   `read()` into an aligned buffer and nothing else. No byte swapping, no
//!   struct decoding, no allocation per asset.
//! * Textures are stored **already swizzled and already in their PSM**, so
//!   `sceGuTexImage` can point straight at the mapped bytes.
//!
//! The reader therefore hands out `&[u8]` slices into the loaded buffer, and
//! the renderer passes those pointers to the GE unchanged.
//!
//! ## Layout
//!
//! ```text
//! Header (64 bytes, 16-byte aligned)
//! MeshDesc[mesh_count]
//! PrimDesc[prim_count]
//! TextureDesc[texture_count]
//! ObjectDesc[object_count]
//! NodeDesc[node_count]
//! StageDesc[stage_count]
//! LineDesc[line_count]
//! CollisionVertex[coll_vertex_count]
//! MapPoint[point_count]
//! FighterDesc[fighter_count]
//! AnimDesc[anim_count]
//! AnimJoint[anim_joint_count]
//! MatAnimDesc[mat_anim_count]
//! MatAnimPalette[mat_anim_palette_count]
//! CostumeOverride[costume_override_count]
//! ParticleBankDesc[particle_bank_count]
//! ParticleScriptDesc[particle_script_count]
//! ParticleTextureDesc[particle_texture_count]
//! LodBlendDesc[lod_blend_count]
//! SpriteDesc[sprite_count]
//! TexturePartDesc[texture_part_count]
//! FighterModelDesc[fighter_model_count]
//! ---- 16-byte aligned blob region ----
//! vertex data | index data | texel data | palette data | animation scripts
//! ```
//!
//! The four stage tables are descriptors, not blobs: the CPU walks them, the
//! GE never sees them, so they sit with the other tables rather than in the
//! DMA region.
//!
//! Descriptors carry offsets into the blob region, so the whole file can be
//! relocated freely: nothing stores an absolute address.

use alloc::vec::Vec;

/// Magic at the start of every pack: `SSBP`.
pub const MAGIC: u32 = 0x5342_5350;

/// Bumped whenever the layout changes incompatibly.
///
/// 2 added the object and node tables.
/// 3 added the stage tables: collision lines, their vertices, and map points.
/// 4 added the fighter table.
/// 5 added the figatree animation lengths to the fighter table.
/// 6 added the animation tables, and each node's local rest transform.
/// 9 added `ALPHA_TEST`/`TRANSLUCENT` to `PrimDesc::flags` (RE-069).
/// 10 added `TEXTURE_BLEND` and its base/target colours to `PrimDesc`
///    (RE-073).
/// 11 added `FLAT_COLOR` and its colour to `PrimDesc` (RE-079).
/// 12 added the `MatAnimDesc`/`MatAnimPalette` tables and `TextureDesc::
///    mat_anim` (RE-091), so a `PaletteID`-cycling material animation's
///    resolved palette variants (RE-089/RE-090) travel with the pack. Filled
///    `TextureDesc`'s existing 4 bytes of tail padding, so `TextureDesc::SIZE`
///    itself is unchanged.
/// 13 added the `CostumeOverride` table and `Header::costume_override_count`
///    (RE-098): a fighter's alternate costumes share one baked object/node
///    table and only the (node, costume) pairs whose colour or palette
///    genuinely differs from costume 0 (RE-098 measured this at roughly a
///    third to two-thirds of a fighter's nodes, never all of them) get their
///    own substitute mesh, looked up by the node's *global* index so no
///    per-object bookkeeping is needed at draw time.
/// 14 added `TextureDesc::role` (RE-099/RE-100): the LB "loading transition"
///    system's `G_SETTIMG` names segment `0x1`
///    (`mobj::LB_TRANSITION_SEGMENT`), a one-time framebuffer snapshot the
///    device fills in at run time, not any archive location. Such a texture
///    has no baked bytes at all (`data_len`/`palette_len` are 0), so a reader
///    needs a way to tell it apart from an ordinary texture that simply
///    failed to convert -- `role` is that marker. Grows `TextureDesc::SIZE`
///    32 -> 36, the same shape `mat_anim` (`VERSION` 12) would have needed
///    had it not found spare tail padding to fill instead.
/// 15 added `TextureDesc::wrap` (RE-102): `G_SETTILE`'s `cms`/`cmt` clamp bit
///    per axis, threaded through so the device can call `sceGuTexWrap` with
///    `Clamp` instead of always `Repeat`. A primitive whose drawn UV rect
///    legitimately exceeds a texture's own tile -- true of the small
///    decal-style textures fighter faces are built from -- was wrapping and
///    repeating texels real hardware would have clamped at the edge, the
///    remaining cause (after RE-101's `G_TEXTURE` UV-scale fix) of fighter
///    faces reading as a jumbled, "melted" texture. Grows `TextureDesc::SIZE`
///    36 -> 40.
/// 16 added `flags::ALPHA_BLEND` to `PrimDesc::flags` (RE-129/RE-130): a
///    `TRANSLUCENT` primitive whose alpha-blend formula was also classified,
///    so its vertices were baked for real blending rather than left at
///    today's safe "detected, not blended" default. No struct grows, but an
///    older pack's vertices were never baked with this in mind, so a reader
///    enabling blend from `TRANSLUCENT` alone against one would darken or
///    hide geometry that render mode never intended -- the same silent-
///    format-change risk RE-049 already flagged once, hence the bump despite
///    no size change (matching `VERSION` 9's own precedent for exactly this
///    shape of change).
/// 17 turned `StageDesc`'s trailing `_pad` into `camera_light_angle_z`
///    (RE-131): `MPGroundData.light_angle.z`, needed by the real camera
///    system's own eye-direction formula. No struct grows, but an older
///    pack's `_pad` is always `0` where a real stage's angle is usually
///    `-0.1745` radians (`-10°`) -- reading it back before this version as
///    real data would aim the camera at a wrong, silently-plausible angle
///    rather than visibly failing, the same silent-reinterpretation risk
///    `VERSION` 9/16 already bumped for.
/// 18 added `NodeDesc::FLAG_BILLBOARD_PITCH_LOCKED` (RE-132): distinguishes
///    `Kind48`'s real, camera-pitch-locked billboard transform from
///    `Kind46`'s fully screen-aligned one, both previously folded into one
///    bit. Safe either way against an older pack (`Kind48` nodes simply keep
///    the old screen-aligned approximation, exactly what shipped before),
///    but bumped anyway to keep this struct's own provenance unambiguous,
///    matching every other flag addition's own precedent.
/// 19 preserves Kind46's Z-spin separately from spin-free kinds 44/48/50.
///    Older packs lack the selector and must be rebuilt (RE-141).
/// 20 preserves `MPGroundData.light_angle.x/.y` in `StageDesc` (RE-164).
///    These are the original stage-light angles in degrees, consumed by
///    `ftDisplayLightsDrawReflect` for every fighter draw.  Earlier packs
///    discarded them after pack-time shading, making a faithful runtime-light
///    path impossible even though the ROM data had already been decoded.
/// 21 adds the original signed vertex normal to every packed vertex (RE-164).
///    The GE needs it to reproduce the original's per-fighter directional
///    light; previous packs contain only the already-baked RGB result.
/// 22 adds the directional/ambient colours written through `G_MW_LIGHTCOL` to
///    `PrimDesc` (RE-165). The values are per-material state, not derivable
///    from a normal or stage angle, so runtime GE lighting cannot faithfully
///    use a v21 pack.
/// 23 adds presence bits for `PrimDesc`'s two `G_MW_LIGHTCOL` values
///    (RE-166). Zero is an authored, meaningful light colour, not an absent
///    update; a previous pack could not distinguish the two. The bits also
///    make the PSP state cache reapply a changed colour when the rest of a
///    primitive's material flags are identical.
/// 24 adds manager-effect material-animation texture and colour state.
/// 25 adds build-time-decoded LBParticle bank/script/texture-series tables.
/// 26 adds `PrimDesc::alpha_compare_ref` for `flags::ALPHA_COMPARE_THRESHOLD`
///    (RE-195).
/// 27 adds `PrimDesc::texgen_scale_s`/`_t` and `texgen_origin_s`/`_t`,
///    growing `PrimDesc` from 52 to 60 (RE-214). `G_TEXTURE_GEN` discards
///    authored UVs and applies the `gSPTexture` scale to the coordinate the
///    RSP generates instead, then addresses TMEM relative to the render
///    tile's own origin. A v26 pack retains neither: it has only the
///    already-scaled, already-rebased authored UVs the RSP never reads on
///    such a primitive, so it cannot reproduce the reflection's texture
///    period or phase.
/// 28 adds `flags::{DEPTH_TEST, DEPTH_WRITE, DEPTH_MODE_BIT0,
///    DEPTH_MODE_BIT1}` (RE-244): `G_SETRENDERMODE`'s `Z_CMP`/`Z_UPD`/
///    `ZMODE`, independent of `Z_BUFFER` (`G_ZBUFFER`). A v27 pack has only
///    `Z_BUFFER` and cannot distinguish real depth-test-without-write
///    translucency from ordinary opaque depth-tested geometry.
/// 29 adds `flags::SIGNED_CLAMP_UV`: the N64's authored S10.5 coordinates are
///    signed, while the PSP GE reads `GU_TEXTURE_16BIT` as unsigned. Repeat
///    axes preserve their phase across the unsigned wrap, but a negative
///    coordinate on a clamped axis becomes a large positive value and clamps
///    to the wrong edge. Marking the affected primitive selects the exact
///    float-UV draw path on device; a v28 pack cannot identify those draws.
// `MatAnimDesc` grew its per-material MObj rest state in version 30.  This
// cannot be read compatibly by an older runtime because the following table
// starts at a different byte offset.
//
// 32 widens every texture row to at least 16 bytes (RE-319,
// `psp_texture::ge_buffer_stride`), so `TextureDesc::stride` can exceed the
// power of two of `width`. A v31 runtime declares the GE size from `stride`
// and would double those textures' wrap period.
//
// 33 adds `flags::LOD_BLEND` and the `LodBlendDesc` table after the particle
// textures (RE-321); the header grows by its count.
//
// 34 adds `flags::PRIM_ANIM`/`LIGHT1_ANIM`/`LIGHT2_ANIM` (RE-322). A v33
// runtime would apply every stage colour track a primitive's `mat_anim`
// carries, including to primitives that replaced the register.
//
// 35 adds `flags::IMAGE_ANIM`/`PALETTE_ANIM`/`TILE0_ANIM`/`SCALE_ANIM`
// (RE-326). A v34 runtime would swap the texture, palette and window of
// every primitive a `mat_anim` names, including ones whose display list
// loaded its own.
//
// 36 grows `TextureDesc` to 48 bytes with the render tile it was converted
// through, and `MatAnimDesc` to 132 with `uv_half` for `MObjSub.unk10 == 1`
// (RE-327). Every later table starts at a different offset.
//
// 37 grows `TextureDesc` to 52 bytes with `texels` and `source_digest`
// (RE-336): whether level 0 holds the source texels or their 3-point filter
// compensation, and a digest of the source tile bytes, so a check can pair a
// compensated texture with its image. Every later table starts at a
// different offset.
// 38 uses CollisionVertex's trailing u16 for the original vertex-data ID.
// Original map endpoint connectivity compares IDs, so the zero padding in
// older packs cannot recover authored topology even when coordinates match.
//
// 39 adds the 25 shared reaction animation slots (`anim::SLOT_WALL_DAMAGE`
// on: WallDamage, StopCeil, the Down/Passive family, Rebound, EscapeF/B and
// the ShieldBreak chain) for all twelve fighters (RE-351). `SLOT_COUNT` is
// 471; a v38 runtime rejects the new slots, and a v39 runtime reading a v38
// pack would find no clip for them.
// 40 adds sixteen cliff clips per playable fighter (slots 471..487).
// 41 adds the shared damage and attack slots (`anim::SLOT_DAMAGE_HI1` and
// `anim::SLOT_APPEAL`, 487..540) for all twelve fighters and Mario's
// `Attack13` (540).
// 42 adds the stage controller object animations (`AnimDesc::GROUND`,
// keyed by `ground_obj::ANIMS` index; RE-357). A v41 runtime finds none and
// runs Dream Land without Whispy.
// 43 preserves borrowed RSP vertices' loading joints and local positions.
// MeshDesc grows by a blob offset; old packs cannot animate joint seams.
// 44 appends the hazard controller data to `StageDesc` (72 -> 104): the
// seven words at `GR*Map` + 0xBC and the Zebes acid surface. A v43 stage
// has neither, so a v44 runtime would run Zebes acid with no damage.
// 45 adds the Zebes acid object's animation (`ground_obj::ACID_ANIM`, ground
// slot 29). A v44 pack has none, so its acid would neither draw nor move.
// 46 adds the controllers' material animations (`AnimDesc::GROUND_MAT`) and
// attaches `MatAnimDesc`s to Whispy's eyes and mouth and the acid. A v45
// pack has none, so those objects would keep their rest materials.
// 47 packs the display-list controller objects (RE-365): the Yoshi's Island
// cloud leaf, the Mushroom Kingdom platform and the Castle ground root, the
// `ScaleRetract` and `CastleGround` clips (ground slots 30 and 31), and
// names the cloud leaf's `MatAnimDesc` in the cloud fades. A v46 cloud fade
// names none, so its clouds would skip the solid fade.
// 48 adds the 66 remaining shared status clips (`anim::SLOT_REBIRTH_DOWN`
// on, 541..607; RE-366): Rebirth, WalkEnd, TurnRun, the guard and teeter
// motions, Twister, the pipe, item pickup, throw, swing, shoot and hammer
// motions, and five thrown statuses. `SLOT_COUNT` is 607, so every stage
// animation key moves; a v47 runtime would read them at the wrong keys.
// 49 adds the fighters' shield poses (`AnimDesc::SHIELD_POSE`, RE-367): eight
// stick-sector tables per fighter from its `*ShieldPose` file. A v48 pack has
// none, so its shield would hold `GuardOn`'s last frame.
// 50 adds the ROM's per-joint translation scale vectors for Luigi, stored as
// an animation data row (`AnimDesc::TRANSLATE_SCALES`).
// 51 adds Luigi's Fireball mesh: file 297's list bound to `palettes[1]`,
// keyed (297, 0x08). A v50 pack has only Mario's palette.
// 52 adds Samus's Charge Shot mesh (321, 0x270) and her Bomb's two blink
// palettes, keyed (320, 0xE0D8) and (320, 0xDF38).
// 53 adds weapon DObj animations (`AnimDesc::WEAPON`): slot 0 is Link's
// Boomerang spin, file 325's `anim_joints` at 0x6C0.
// 54 adds Yoshi's Bomb star: file 86's list at 0x5458 under the weapon
// seed, keyed (247, 0x40) by the attributes record that names it.
// 55 converts Kirby's Final Cutter wave tree (328, 0x1D388) under the
// weapon seed and adds its `anim_joints` (328 + 0x1D410) as weapon slot 1.
// 56 adds Pikachu's Thunder Jolt: the aerial list (342, 0x270) as a
// one-node object and the ground tree (342, 0x1888) with its MObjSub and
// material scripts, both under the weapon seed, with weapon slots 2 and 3.
// It also re-pairs the ThunderJolt effect (342, 0x2258) with its own MObjSub
// table (0x20A0).
// 57 adds Ness's PK Fire spark (336, 0x168) and PK Thunder trail
// (335, 0x8B40) as one-node objects and the PK Thunder head tree
// (335, 0x7C98), with their MObjSub tables and material scripts under the
// weapon seed, and the head's scale pulse as weapon slot 4.
// 58 adds item animations (`AnimDesc::ITEM`): slot 0 is the PK Fire flame
// (336 + 0xAF0).
// 59 adds Link's Bomb as item slot 1 (353 + 0x1990), and pairs the Spin
// Attack weapon graphic (324, 0x11908) with its MObjSub table (0x110A8).
// 60 seeds the shield tree (163, 0x300) with `efManagerShieldProcDisplay`'s
// ENV colour, so its prims carry the red-to-white texture blend (RE-384).
// 61 adds `SpriteDesc`: libultra `Sprite`s for `SObj` draws, converted
// through `lbCommonPrepSObjAttr`'s combiner. File 164's damage digits first.
// 62 gives `SpriteDesc` an owning fighter and role (emblems and per-costume
// stock icons) and `StageDesc` the emblem colours.
// 63 adds the battle-entry clips (`anim::SLOT_APPEAR_R` on, 607..614;
// RE-401): 32-bit `AnimJoint` clips whose tables lead with one runtime
// joint.
// 64 adds the demo clips (`anim::SLOT_WIN1` to `SLOT_LOSE`, 614..619;
// RE-408): the figatrees `nFTDemoStatusWin1` to `nFTDemoStatusLose` play on
// the VS results screen and the character selects.
// 65 gives `StageDesc` the stage's fog colour (`MPGroundData.fog_color`),
// which a star KO fades towards (RE-412).
// 66 adds the electric-damage skeletons as costume overrides keyed
// `SKELETON_COSTUME_BASE + set` (RE-414).
// 67 adds the quakes' animations (`AnimDesc::EFFECT` slots
// `effect::QUAKE_ANIM_SLOT` + magnitude, file 83 at 0xCBC0 to 0xCDC0), one
// node-less script each, whose translation shakes the camera (RE-416).
// 68 adds Pikachu's Thunder frames (file 341's list at 0x94F8 under the
// weapon seed, one mesh per `MObjSub` sprite, keyed by the sprite), Kirby's
// copy hats (joint 6's `FTModelPart`s as costume overrides keyed
// `modelpart_costume(part, costume)`) and the Egg Lay egg's Wait and Break
// animations (`AnimDesc::EFFECT` slots `effect::YOSHI_EGG_LAY_ANIM_SLOT`
// on) (RE-417).
// 69 adds `flags::SHADE_MINUS_ENV` to prims whose combiner is
// `(SHADE - ENV) * TEXEL0` (Yoshi's egg shield, 338 + 0xA860), so a draw
// can subtract the live ENV (RE-418). No layout change.
// 70 adds the wallpapers (RE-419): each VS stage's `MPGroundData.wallpaper`
// as a `SpriteDesc::ROLE_WALLPAPER` row whose `costume` is its `GRKind`,
// Training's three (`sprite::TRAINING_WALLPAPER_FILES`), all in 5551, and
// the stage select's file 30 sprites. No layout change.
// 71 adds the Training character select's sprites: file 23's
// `RedCardSprite` as two `SpriteDesc::ROLE_LUT` rows (`costume` 0 the
// player's `GateMan1PLUT`, 1 the CPU's `GateCPLUT`) and file 18's
// `TrainingModeTextSprite`. No layout change.
// 72 binds the series emblems' material animations (file 35's
// `llFTEmblemModels*MatAnimJoint`, `effect::EMBLEMS`), so their prims carry
// `LIGHT1_ANIM` and `LIGHT2_ANIM`, and keeps the texture of a flat-colour
// prim whose blended alpha reads `TEXEL0` as a `TEXTURE_BLEND` from the
// colour to itself (the rebirth halo's rays, RE-420). No layout change.
// 73 seeds the head-1 lists of the shield and the other `DObjDLLink`
// effects on DL links 15 and 18 with `efDisplayCLDProcDisplay`'s state
// (`G_RM_CLD_SURF`, `G_AC_THRESHOLD`, `G_ZBUFFER` cleared), so the 31
// prims that set no render mode of their own lose `DEPTH_TEST` and
// `ZMODE_XLU` (RE-421). No layout change.
// 74 marks the prims of every head-1 list (`DObjDLLink` `list_id` 1) with
// `flags::HEAD1`, so a stage layer's translucent head-1 prims can draw after
// the fighters in their camera pass (RE-422). No layout change.
// 75 reads a `G_LOADTILE` rectangle from its corner at the image's pitch
// (Yoshi's Island's fruit panel), recovers `G_LIGHTING` from the colour's
// shape only where the stream never set or cleared it, and seeds the stage
// controllers' DL-link-6 objects with layer 1's depth state (Saffron City's
// gate) (RE-423). No layout change.
// 76 decides lighting from the `G_LIGHTING` bit alone: every object's
// first list starts under the scene's lit state, light colour writes leave
// the bit alone, and a colour's shape no longer stands in for it (RE-424).
// No layout change.
// 77 packs every fighter's motion-script and code-set model parts (hands,
// faces, Link's shield in hand, Fox's Blaster) as `modelpart_costume`
// overrides, the headgear accessories (Pikachu's hat, Jigglypuff's bow) as
// `accessory_costume` overrides for every costume but 0, and the entry
// vehicles' animations (RE-425). No layout change.
// 78 adds the `TexturePartDesc` table after the sprites (the header grows
// to 100 bytes): each fighter primitive whose image is a texture part's
// `MObj` sprite, with that sprite's textures by `texture_id` (eyes and
// mouths, `ftParamSetTexturePartID`). It also converts the fighters'
// low-detail graphs with the high-detail list of every joint whose
// low-detail descriptor has none, gives them the high-detail graph's
// model parts, accessories and electric skeletons, and names each
// fighter's two objects in a `FighterModelDesc` table after it (the
// header grows to 104 bytes) (RE-426).
// 79 packs Sector Z's Arwing: files 153 and 161 whole under
// `AnimDesc::SECTOR`, and the lasers' display list keyed by their
// `WPAttributes` (RE-428). No layout change.
// 80 packs Mushroom Kingdom's stage items as ground objects: the POW
// Block's pop-in and squash, and the Piranha Plants' rise and their two
// root-`MObj` material scripts (RE-429). No layout change.
// Version 81 adds Saffron's five item animations and direct texture frames.
// Existing descriptors retain their indices; no layout change.
// 82 adds the normal Egg item's scale animation (86 + 0x10550).
// 83 adds the Crate/Barrel smash piece's direct display list (86 + 0x68F0)
// and binds hidden model parts, such as the item-heavy joint, by the
// original tree walk (RE-432).
// 84 gives `StageDesc` the stage's `MPGroundData.item_weights` (RE-433).
// 85 packs the Poké Ball Pokémon's appear/status scripts and weapon
// joint/material animations, under the weapon render seed (RE-435).
// No layout change.
// 86 adds the Ray Gun's ammo list under the weapon seed, keyed (251, 0x2B0).
// 87 adds Training's sprite tables and their original label positions.
// 88 adds the player magnifier frame, pointer and arrow joint animation.
// 89 adds the item pickup arrow sprite (87 + 0x50) and `flags::ENV_LERP`.
// 90 binds the Star's and Ray Gun's `ITAttributes` material tables and the
// Bob-omb walk and Shell spin scripts, and adds the Bob-omb's left-walk
// list, the Shells' spin animation and the Bumper's lit and attached lists
// (RE-442). No layout change.
// 91 adds Pokémon status materials, Poké Ball throw materials, conditional
// translucent Pokémon meshes, rock texture variants and the scale-X
// effects' head-1 CLD state (RE-443). No layout change.
// 92 adds Race to the Finish's four Bumper root scripts, keyed by the
// ground animation table. Its ground layers and barrel graph were already
// discovered. No layout change.
// 93 adds the 1P Game select's sprites (files 23, 24, 25 and 33) and the
// Training card through `GateMan2PLUT` to `...4PLUT`. No layout change.
// 94 gives `StageDesc` the 1P Game's `camera_bound_team_*` and
// `map_bound_team_*` (RE-450).
// 95 adds authored campaign sprites, demo clips and initial camera payloads.
// 96 adds Break the Targets' item-root clips (ITEM slots 64..183).
// 97 reconciles the campaign branches, including all fifteen demo-script
// rows and their reachable model/texture parts. No layout change.
// 98 adds Board the Platforms' six trees' clips/materials and course Bumpers.
// 99 adds Race to the Finish's bomb-barrel smash display list.
// 100 adds the ground's `zoom_start` and `zoom_end` bonus pause camera points.
// 101 adds Master Hand's 30 motion slots (`SLOT_COUNT` 653) and his baked
// intro and defeat camera animations.
// 102 gives Metal Mario, the Polygons and Giant Donkey Kong every motion slot
// their base fighter has, and their own model and texture parts and
// low-detail models (RE-458). No layout change.
// 103 adds the 1P Game's last scenes: the unlock message, challenger,
// congratulations and staff roll sprites, the staff roll's letters and
// credits tables, the ending's baked camera, the room's and staff roll's
// script files, and the room's tissues graph. No layout change.
// 104 makes the wipes' photo the whole 300 x 220 RGB565 picture, with the
// strips' absolute texel coordinates (RE-464). No layout change.
// 105 adds How to Play's stage wallpaper (`ROLE_WALLPAPER`, `GRKind` 11) and
// the menu packs' How to Play scene (RE-465). No layout change.
// 106 adds the opening movie's demo clips (`SLOT_COUNT` 667: the run, jump,
// pulled, clash and stance rows and nine fighter-specific opening rows), the
// opening graphs' material animations and display-list graphs, and the
// menu packs' N64 logo and opening scenes. No layout change.
// 107 groups the blob by archive file (RE-475): the shared region, then each
// file's bytes, with the `FileDesc` table and each file's extern IDs, so a
// runtime holds the tables and the shared region and reads each scene's
// files. `Header::SIZE` 104 -> 116.
// 108 appends the audio section after the blob (D-049, `crate::audio`):
// the sequence bank, both sound banks, the FGM files and the synthesizer's
// constant tables, read at boot into their own buffer. `Header::SIZE`
// 116 -> 124 (`audio_offset`, `audio_len`); [`resident_len`] is unchanged.
// 109 stores a 16- or 32-bit texture whose level 0 has at most 256 colours
// as `PsmT4`/`PsmT8` with its own CLUT, level 0 only
// (`TextureDesc::TEXELS_PALETTIZED`, RE-491). No layout change.
// 110 adds the Thunder Shock spark's animations 1 and 2
// (`AnimDesc::EFFECT` slots `effect::PIKACHU_THUNDER_SHOCK_ANIM_SLOT` on,
// file 347 at 0x1850 and 0x1970). No layout change.
// 111 gives each transparent sprite texel next to a visible one that
// neighbour's colour (`sprite::psp_image`, RE-517), and carries the impact
// wave's translucent seed (RE-516), which changed content under 110. No
// layout change.
// 112 blends an unlit, untextured primitive whose combined alpha is `PRIM`
// alone by that alpha whatever its colour (`mesh::material_now`): the
// opening room's floor shadows. It adds `flags::ALPHA_NO_PRIM`. No layout
// change.
// 113 whitens the colour of a texture whose combiner colour formula reads no
// texel (`mesh::TextureRef::rgb_unused`): the opening room's spotlight and
// lid glow. No layout change.
// 114 extends 112 to lit lists, whose colour alone is lit: Samus's entry
// capsule tube (`349+0xAD0`). No layout change.
// 115 adds the bonus stages' static wallpaper (`ROLE_WALLPAPER`, `GRKind`
// 17 to 40, one texture: `119+0x26C88`, RE-524). No layout change.
// 116 blends a two-cycle `TEXEL0 * PRIM` alpha whose second cycle passes it
// through (`mesh::combiner_alpha_is_texel_times_prim`): Yoshi's Island's
// clouds fade in by their `MObj`'s primitive alpha. No layout change.
// 117 blends a texture's colour between two constants when the combiner
// multiplies such a blend by the shade (`mesh::TextureRef::rgb_lerp`), and
// classifies a two-cycle alpha whose second cycle passes it through: the
// Yoshi's Island opening's clouds (`67+0xB608`). No layout change.
// 118 adds the Reflector hexagon's Loop, Hit and End tables
// (`effect::FOX_REFLECTOR_ANIM_SLOT`, file 346). No layout change.
// 119 adds the Spin Attack weapon's table (324 + 0x11990) as weapon slot 7
// and its material scripts (324 + 0x11A40). No layout change.
// 120 attaches the ground Thunder Jolt's node 4 texture script (342 +
// 0x1B68): its `MObjSub.sprites[1]` is NULL and never selected (RE-542).
// No layout change.
// 122 seeds the PK Thunder trail effect's list (335 + 0x9050) with
// `efManagerNessPKThunderTrailProcDisplay`'s `G_RM_AA_XLU_SURF`: no depth
// test. No layout change.
// 123 seeds the PK Thunder trail weapon's list (335 + 0x8B40) with
// `wpDisplayPKThunderProcDisplay`'s PRIM and ENV, so its
// `(PRIM - ENV) * TEXEL0 + ENV` resolves to `TEXTURE_BLEND`. No layout
// change.
// 124 binds two-lead clips (`TransN` and `XRotN` both in `anim_desc`:
// Link's entry, Kirby's and Purin's quick cliff escape) model joints from
// the third entry, not the second. No layout change.
// 125 packs the PK Thunder trail's three sprite frames (335, keyed by
// sprite, RE-550) and converts the Kirby star list (86 + 0x5458, RE-551)
// and the Fire Spark tree (84 + 0x2040, RE-427) under the effect CLD seed
// on head 1. No layout change.
// 126 marks head 1 on every object the N64 draws whole on task head 1, from
// the effect descs' `proc_display` and the weapon descs' flags
// (`task_head`): the unlinked weapons, Falcon Punch and Yoshi's egg (CLD
// seed, depth off), Yoshi's entry egg and Pikachu's Thunder frames (their
// link's `list_id`); the boss's bullets take the weapon seed. No layout
// change.
// 127 converts the Fireball list (297) from `WPAttributes.data` (0x1A8), not
// the decomp label 0x1D8 (still the mesh key): its own TLUT, alpha compare,
// combiner and `G_RM_AA_TEX_EDGE` make it an alpha-edge material (RE-424),
// as Falcon Punch and the Charge Shot. No layout change.
// 128 seeds Mario's entry pipe (356 + 0x608), Samus's entry point
// (349 + 0xB90), Donkey Kong's barrel (355 + 0x7C8) and the rebirth halo
// (85 + 0x2AC0) with the fighters' head-0 depth state, as the Arwing and
// the car: N64 RDRAM walks find their lists under `G_RM_AA_ZB_OPA_SURF`
// with `G_ZBUFFER` (RE-567). No layout change.
// 129 seeds the boss comets' tree (114 + 0x8960) with
// `SC1PGameBossWallpaper0ProcDisplay`'s PRIM and ENV, so its
// `(PRIM - ENV) * TEXEL0 + ENV` lists convert as texture blend, and binds
// the boss wallpaper effects' `o_matanim_joint` scripts (file 114) to their
// `MObj`s (RE-457). No layout change.
// 130 takes four special anim slots from the ROM status descs' motion ids:
// Fox SpecialLwLoop/AirLwLoop (212/216), Captain SpecialLwBound/AirHi
// (209/213); the old ids played another motion's clip (the reflector loop
// played LwEnd, RE-566). No layout change.
// 131 widens `FighterDesc` to 240 bytes with `FTAttributes::shade_color[3]`
// and `fog_color` (the team and Yoshi Team shade fog,
// `ftDisplayMainDecideFogColor`).
// 132 adds each set model part's `FTModelPart::flags` above the list kind
// as `modelpart_flags_key(part)` costume overrides whose `mesh` is the flags
// (Ness's joint 12 part 1 `FTPARTS_FLAG_NOFOG`, RE-453). No layout change.
// 133 tags each texture part with the `texture_id_curr` its costume script
// makes the `MObj` with (`ssb_game::modelpart::texture_part_made`): Luigi's
// eye packs sprite 1 (RE-569). No layout change.
// 134 draws the Zebes acid's two-tile blend under its shade alpha (vertices
// premultiplied, `TEXEL1` images packed; RE-321) and seeds Link's Spin
// Attack band with `wpDisplayDrawNormal`'s state (RE-540). No layout change.
// 135 seeds Master Hand's wallpaper display procs' render modes and PRIM
// into each wallpaper's first list (`BOSS_WALLPAPER_GRAPHS`; RE-457). No
// layout change.
// 136 grows `LodBlendDesc` to 56 bytes with `origin_delta`, tile 0's static
// origin less tile 1's: the two-tile blend accepts tiles whose origins
// differ (Master Hand's Fall wallpaper, RE-321).
// 137 lays the audio section out for streaming (section version 2,
// RE-572 A): a resident prefix with each wave's first 2 KiB
// (`ssb_engine::audio::stream::HEAD`), then both tbl parts from a 16 KiB
// page boundary; the section starts on a page boundary in the file
// ([`AUDIO_ALIGN`]). No table layout change.
// 138 grows `LodBlendDesc` to 60 bytes with `texel_alpha`: Master Hand's
// Fall wallpaper draws its two-tile blend translucent by its texels' alpha
// (`AlphaBlend::Prim` per pass, RE-321).
// 139 adds the ground effects' animation rows (`AnimDesc::EFFECT` from
// `effect::GROUND_EFFECT_ANIM_SLOT`, one per `EFGroundDesc`), their
// `MObjSub` pairings and their material-animation bindings. No table
// layout change.
// 140: `objanim`-baked frames (cameras, title) divide linear rates as
// objanim.c:397/2616 do; 1-ulp value changes in the bakes owned by files
// 56, 69, 167 and 250. No table layout change.
// 141 trims the wallpapers' stride to one texel past the image, in whole
// 16-byte rows, over the power-of-two rows (300 x 220 stores 304 x 256,
// `psp_texture::pack_rgba_trimmed`, RE-419); a two-tile blend's
// `MatAnimDesc::textures` past the replay's highest `TextureIDCurrent` are
// `NO_ANIM` (Zebes' acid, RE-364). No table layout change.
// 142 appends the `TABLES` section after the audio section: the ROM-derived
// tables a runtime reads at boot instead of compiling them in (D-048,
// `ssb-tables`; format `ssb_tablegen::tables`). `Header::SIZE` 124 -> 132
// (`tables_offset`, `tables_len`); [`resident_len`] is unchanged.
// 143 adds `TABLES` entries: the decomp's small `d*` arrays (one group
// table per element kind, `ssb_tablegen::d_arrays`) and `ssb-rom`'s
// generated tables (fighter, transition, effect, weapon, bonus, campaign,
// ending and animation tables). Everything outside the section is unchanged.
// 144 adds `TABLES` entries: `ssb-game`'s menu, 1P Game, staff roll, opening
// and interface tables (`ssb_tablegen::{menu_data, sc1p_data, ending_data,
// opening_data, ifcommon}`). Everything outside the section is unchanged.
// 145 adds `TABLES` entries: `ssb-game`'s item, weapon, throw, Kirby copy,
// costume, handicap, shield, boss, effect, stage and 1P stat-flag tables
// (`ssb_tablegen::{item_attributes, item_sounds, monster_weapons,
// throw_descs, battle_data, kirby_copy, ...}`). Everything outside the
// section is unchanged.
// 146 adds `TABLES` entries: `ssb-game`'s hot tables (hurtboxes, joint
// masks, hidden and texture parts, Mario's physics, colour-animation
// scripts and descs, CPU input scripts and attacks; `ssb_tablegen::{hurtbox,
// model_parts, physics, colanim, computer}`). Everything outside the
// section is unchanged.
// 147 adds `TABLES` entries: the fighters' motion scripts, motion descs,
// `END_BLOCKS`, combat attributes and demo scripts (`ssb_tablegen::motion`).
// Everything outside the section is unchanged.
// 148 adds `mvOpeningRunMakeFighters`' `offsets` to `ssb-game`'s `d*`
// arrays (`DArrU32` grows by 32 bytes; RE-589 item 9). Everything outside
// the section is unchanged.
// 149 packs each material-animation file as a script window: only the words
// its scripts reach, jumps rebased, with its roots and pre-resolved
// `mobj_script` restarts (`MatAnimWindowHeader`); `MatAnimDesc::script`
// names the window.
// 150 adds the Saffron Pokémon event tables to `TABLES`: Electrode's
// `llGRYamabukiMapMarumineAttackEvents` as a ninth `ItemAttackEvents` row
// and `MonsterEvents` (Porygon's and Venusaur's `ll*HitParties`;
// `ssb_tablegen::item_attributes`). Everything outside the section is
// unchanged.
pub const VERSION: u32 = 150;

/// FNV-1a over a texture's source tile bytes: the identity
/// [`TextureDesc::source_digest`] records (RE-336).
pub fn source_digest(bytes: &[u8]) -> u32 {
    bytes.iter().fold(0x811C_9DC5u32, |h, &b| {
        (h ^ u32::from(b)).wrapping_mul(0x0100_0193)
    })
}

/// Alignment for every blob the GE reads.
pub const ALIGN: usize = 16;

/// Bytes per packed vertex. Must equal `size_of::<PackedVertex>()`.
///
/// 20: UV (4), colour (4), signed normal plus pad (4), position (6), tail
/// padding (2). The GE requires a stride aligned to the largest component.
pub const VERTEX_SIZE: usize = 20;

/// Header. 64 bytes through `VERSION` 11; `mat_anim_count`/
/// `mat_anim_palette_count` (`VERSION` 12) extend it to 72, and
/// `costume_override_count` (`VERSION` 13) to 76, three particle counts
/// (`VERSION` 25) to 88, `lod_blend_count` (`VERSION` 33) to 92, and
/// `sprite_count` (`VERSION` 61) to 96, `texture_part_count` and
/// `fighter_model_count` (`VERSION` 78) to 104. The original 64 was a coincidence of having exactly
/// 16 `u32` fields, not a hard alignment requirement (only the blob region,
/// computed separately via `blob_offset`, needs 16-byte alignment for GE DMA).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub magic: u32,
    pub version: u32,
    pub mesh_count: u32,
    pub prim_count: u32,
    pub texture_count: u32,
    /// Byte offset of the blob region.
    pub blob_offset: u32,
    pub blob_len: u32,
    pub object_count: u32,
    pub node_count: u32,
    pub stage_count: u32,
    /// Collision polylines, summed over every stage.
    pub line_count: u32,
    pub coll_vertex_count: u32,
    pub point_count: u32,
    /// Characters in the fighter table. 27 when built from a full ROM.
    pub fighter_count: u32,
    /// Animations: one per `(fighter, movement status)` pair.
    pub anim_count: u32,
    /// Joint entries, summed over every animation.
    pub anim_joint_count: u32,
    /// Animated palette tables, one per `PaletteID`-cycling material
    /// animation script found (RE-089/RE-090).
    pub mat_anim_count: u32,
    /// Palette variants, summed over every `MatAnimDesc`.
    pub mat_anim_palette_count: u32,
    /// Per-(node, costume) mesh substitutions (RE-098).
    pub costume_override_count: u32,
    pub particle_bank_count: u32,
    pub particle_script_count: u32,
    pub particle_texture_count: u32,
    /// Two-tile fractional blend records (RE-321).
    pub lod_blend_count: u32,
    /// `SObj` sprites (RE-392).
    pub sprite_count: u32,
    /// Fighter texture-part primitives (RE-426).
    pub texture_part_count: u32,
    /// Fighters' high- and low-detail objects (RE-426).
    pub fighter_model_count: u32,
    /// The blob's leading bytes every scene keeps (RE-475); each archive
    /// file's bytes follow, in [`FileDesc`] order.
    pub shared_len: u32,
    /// Archive files with bytes or dependencies (RE-475).
    pub file_count: u32,
    /// `u16` file IDs in the dependency list, summed over every file.
    pub file_dep_count: u32,
    /// File offset of the audio section ([`crate::audio`], D-049), 64-byte
    /// aligned after the blob; 0 with `audio_len` 0 when the pack has none.
    pub audio_offset: u32,
    pub audio_len: u32,
    /// File offset of the `TABLES` section (`ssb-tables`, D-048),
    /// [`TABLES_ALIGN`]-aligned after the audio section (or the blob); 0
    /// with `tables_len` 0 when the pack has none.
    pub tables_offset: u32,
    pub tables_len: u32,
}

impl Header {
    pub const SIZE: usize = 132;
}

/// A vertex in the GE's expected layout.
///
/// Field order is dictated by hardware: the GE reads texture coordinates,
/// then colour, normal, and position, and the `VertexType` flags must describe
/// exactly that order. Reordering renders garbage with no error.
///
/// 20 bytes, against 36 with float position, normal, and UV. N64 data is
/// already `i16` positions, signed-byte normals and S10.5 UVs, so pack-time
/// storage is lossless. The PSP GE interprets `GU_TEXTURE_16BIT` as unsigned,
/// however; [`flags::SIGNED_CLAMP_UV`] selects transient float UVs where that
/// interpretation would change clamped addressing.
///
/// Colour stays 8888 rather than dropping to 5551 (which would fit in 12
/// bytes): when a material is lit these bytes carry a packed *normal*, and
/// quantising a normal to 5 bits per axis bands the lighting visibly.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PackedVertex {
    pub u: i16,
    pub v: i16,
    /// Packed ABGR, matching what `sceGuColor` and vertex colours expect.
    pub color: u32,
    /// Original N64 normal bytes. Literal-colour vertices retain harmless
    /// copies of their RGB bytes here; only a future runtime-lit primitive
    /// enables the GE lighting state that reads this attribute.
    pub nx: i8,
    pub ny: i8,
    pub nz: i8,
    pub _normal_pad: u8,
    pub x: i16,
    pub y: i16,
    pub z: i16,
}

/// Reconstruct a borrowed cache slot in the drawing joint's animated space.
/// UVs and resolved material colour stay attached to the slot.
pub fn pose_cached_vertex(
    vertex: PackedVertex,
    binding: &[u8],
    inverse_current: crate::scene::Mat4,
    source: crate::scene::Mat4,
) -> PackedVertex {
    CachedVertexPose::new(inverse_current, source).pose(vertex, binding)
}

/// [`pose_cached_vertex`]'s matrices for one source joint: the same for
/// every vertex the joint lends a mesh, so a caller posing many builds
/// them once per joint (RE-471).
#[derive(Debug, Clone, Copy)]
pub struct CachedVertexPose {
    relative: crate::scene::Mat4,
    normals: Option<crate::scene::Mat4>,
}

impl CachedVertexPose {
    pub fn new(inverse_current: crate::scene::Mat4, source: crate::scene::Mat4) -> Self {
        let mut relative = inverse_current.mul(&source);
        // GE i16 positions are normalized by 32768, whereas packed/posed joint
        // matrices already have normalized translations. Work in source units.
        for c in &mut relative.0[12..15] {
            *c *= MODEL_SCALE;
        }
        Self {
            relative,
            normals: relative.inverse_affine(),
        }
    }

    /// One vertex, as [`pose_cached_vertex`] poses it.
    pub fn pose(&self, vertex: PackedVertex, binding: &[u8]) -> PackedVertex {
        self.pose_with_sqrt(vertex, binding, ssb_engine::math::sqrt_exact)
    }

    /// [`Self::pose`] with the caller's square root, which must round
    /// correctly as [`ssb_engine::math::sqrt_exact`] does so the result is
    /// bit-identical.
    #[inline(always)]
    pub fn pose_with_sqrt(
        &self,
        mut vertex: PackedVertex,
        binding: &[u8],
        sqrt: impl Fn(f32) -> f32,
    ) -> PackedVertex {
        let pos = [2, 4, 6].map(|i| i16::from_le_bytes([binding[i], binding[i + 1]]) as f32);
        // `as i16`'s saturation without `trunc.w.s` on an out-of-range value
        // (a joint scaled almost to 0 makes `relative` huge), which a PSP
        // traps.
        let round = |c: f32| {
            ssb_engine::math::f32_to_i32_sat(if c < 0.0 { c - 0.5 } else { c + 0.5 })
                .clamp(i32::from(i16::MIN), i32::from(i16::MAX)) as i16
        };
        let p = self.relative.transform_point(pos).map(round);
        [vertex.x, vertex.y, vertex.z] = p;
        // Normals were loaded under the same source matrix as the positions.
        // Express their inverse-transpose transform in the destination frame so
        // its GE lighting matrix reconstructs the source joint's lighting.
        if let Some(inv) = self.normals {
            let n = [vertex.nx as f32, vertex.ny as f32, vertex.nz as f32];
            let transformed =
                [0, 4, 8].map(|i| inv.0[i] * n[0] + inv.0[i + 1] * n[1] + inv.0[i + 2] * n[2]);
            let length = sqrt(transformed.iter().map(|v| v * v).sum());
            let original = sqrt(n.iter().map(|v| v * v).sum());
            if length > 0.0 {
                let n = transformed.map(|v| {
                    // Out of line: LLVM may divide before the branch (RE-469).
                    round(ssb_engine::math::div_nonzero(v * original, length))
                        .clamp(i8::MIN as i16, i8::MAX as i16) as i8
                });
                [vertex.nx, vertex.ny, vertex.nz] = n;
            }
        }
        vertex
    }
}

/// Material flags, kept as a bitfield so a primitive's state fits in one word.
pub mod flags {
    pub const CULL_BACK: u32 = 1 << 0;
    pub const CULL_FRONT: u32 = 1 << 1;
    /// Whether real hardware would light this primitive (RE-103/RE-105).
    /// The actual lighting effect is already baked into the primitive's
    /// vertex colours at pack time (RE-065's key light, applied per vertex
    /// before `push_vertex`); `psp/src/meshdraw.rs` never reads this bit
    /// back, kept for inspection like `prim_color`/`env_color` above.
    pub const LIT: u32 = 1 << 2;
    pub const SMOOTH: u32 = 1 << 3;
    pub const Z_BUFFER: u32 = 1 << 4;
    /// RE-069: `G_SETRENDERMODE`'s `CVG_X_ALPHA | ALPHA_CVG_SEL` -- a cutout
    /// surface: alpha test at [`super::TEX_EDGE_MIN_ALPHA`] and a blend by
    /// alpha for the coverage it keeps (RE-424).
    pub const ALPHA_TEST: u32 = 1 << 5;
    /// RE-069: `G_SETRENDERMODE`'s blend equation genuinely reads back the
    /// framebuffer weighted by `1 - alpha` -- real translucency.
    pub const TRANSLUCENT: u32 = 1 << 6;
    /// RE-073: a combiner blending from a base colour to a target colour
    /// driven by the texture, with no shade involved -- `PrimDesc`'s
    /// `texture_blend_base`/`texture_blend_target` carry the two colours.
    /// Consumed on the device side by `psp/src/meshdraw.rs`'s
    /// `apply_material` (RE-074); see `MeshMaterial::texture_blend`.
    pub const TEXTURE_BLEND: u32 = 1 << 7;
    /// RE-079: a combiner that reduces to a plain constant colour -- no
    /// shade, no texel. `PrimDesc::flat_color` carries it; already baked
    /// into the primitive's vertices (`push_vertex`) and `texture` is
    /// already forced to `PrimDesc::NO_TEXTURE`, so this flag exists for
    /// inspection, matching `TEXTURE_BLEND`'s precedent, not because the
    /// device needs it to render correctly.
    pub const FLAT_COLOR: u32 = 1 << 8;
    /// RE-129/RE-130: `TRANSLUCENT` alone is not enough to safely enable
    /// real blending -- this bit additionally means the primitive's own
    /// alpha-blend formula was classified into one of the two shapes this
    /// model reproduces (`MeshMaterial::alpha_blend`), and the vertices
    /// were baked accordingly (`push_vertex`). `psp/src/meshdraw.rs` only
    /// enables `GuState::Blend` when both `TRANSLUCENT` and this bit are
    /// set; a `TRANSLUCENT` primitive without it keeps today's safe
    /// default (detected, not blended) exactly as before this flag
    /// existed.
    pub const ALPHA_BLEND: u32 = 1 << 9;
    /// The primitive inherits a real LIGHT_1 register value, including an
    /// authored zero. This is distinct from its packed colour being nonzero.
    pub const LIGHT1_COLOR: u32 = 1 << 10;
    /// The primitive inherits a real LIGHT_2 (ambient) register value,
    /// including an authored zero. This is distinct from its packed colour
    /// being nonzero.
    pub const LIGHT2_COLOR: u32 = 1 << 11;
    /// RE-195: `G_MDSFT_ALPHACOMPARE == G_AC_THRESHOLD`. May coexist with
    /// `ALPHA_TEST`: both reduce to one GE alpha comparison because the
    /// existing cutout approximation only rejects alpha zero.
    /// `PrimDesc::alpha_compare_ref` carries the reference alpha
    /// (`G_SETBLENDCOLOR`'s own alpha channel) to compare against.
    pub const ALPHA_COMPARE_THRESHOLD: u32 = 1 << 12;
    /// Ordinary `G_TEXTURE_GEN`, consumed through the GE's native
    /// normal-based environment mapping mode.
    pub const TEXTURE_GEN: u32 = 1 << 13;
    /// `G_TEXTURE_GEN_LINEAR`. This has a distinct `acos` curve from
    /// [`TEXTURE_GEN`], retained in the pack for an exact CPU-side path.
    /// Never set on its own: the RSP's linear form is a *modifier* on
    /// `G_TEXTURE_GEN`, so [`TEXTURE_GEN`] is always set alongside it.
    pub const TEXTURE_GEN_LINEAR: u32 = 1 << 14;
    /// RE-244: `G_SETRENDERMODE`'s `Z_CMP` bit -- the RDP's real, independent
    /// per-primitive depth-compare signal, distinct from `Z_BUFFER`
    /// (`G_ZBUFFER`, RSP geometry mode) above. Archive-wide this diverges
    /// from `Z_BUFFER` on most non-fighter-skeleton primitives (`romtool`'s
    /// `census_independent_depth_state_vs_z_buffer_geometry_bit`, kept
    /// permanently). RE-245 through RE-250 traced and seeded every external
    /// wrapper this project could find (fighter skeleton draws, stage
    /// render-layer 1, the 11 loading-break transitions, and layer 1's own
    /// list-1 translucent entries); RE-249 confirmed the remainder is real
    /// archive content, not a missing seed. RE-251 wires `GuState::DepthTest`
    /// (`psp/src/meshdraw.rs`) to this bit directly, superseding the interim
    /// `Z_BUFFER` proxy (RE-068) now that the data model is measured
    /// complete -- see RE-251 for the
    /// before/after golden-scene impact.
    pub const DEPTH_TEST: u32 = 1 << 15;
    /// RE-244: `G_SETRENDERMODE`'s `Z_UPD` bit -- whether this primitive
    /// writes the depth buffer, independent of [`DEPTH_TEST`] above (a real
    /// translucent surface tests without writing, `ZMODE_XLU`). RE-251 wires
    /// this to `sceGuDepthMask` (`psp/src/meshdraw.rs`); see [`DEPTH_TEST`]'s
    /// doc comment.
    pub const DEPTH_WRITE: u32 = 1 << 16;
    /// RE-244: `G_SETRENDERMODE`'s 2-bit `ZMODE` field, low bit. The PSP GE
    /// has no equivalent depth-bias hardware feature; recorded for
    /// inspection only (`crate::mesh::ZMode`).
    pub const DEPTH_MODE_BIT0: u32 = 1 << 17;
    /// RE-244: `ZMODE`'s high bit; see [`DEPTH_MODE_BIT0`].
    pub const DEPTH_MODE_BIT1: u32 = 1 << 18;
    /// At least one authored coordinate used by this primitive is negative on
    /// an axis whose texture clamps. N64 S10.5 UVs are signed, but the PSP's
    /// `GU_TEXTURE_16BIT` format is unsigned; the device must expand this
    /// primitive to float UVs instead of reinterpreting the sign bit.
    ///
    /// Repeat axes need no fallback: the unsigned reinterpretation adds 2048
    /// texels, an exact multiple of every power-of-two N64 mask period.
    pub const SIGNED_CLAMP_UV: u32 = 1 << 19;
    /// RE-321: the RDP two-tile fractional image blend. The primitive's
    /// [`super::PrimDesc::mat_anim`] names a [`super::LodBlendDesc`]; the
    /// device draws `TEXEL1` in a second pass weighted by the live
    /// `PRIM_LOD_FRAC`. Only set once the packer has verified the two-pass
    /// decomposition is exact for this primitive.
    pub const LOD_BLEND: u32 = 1 << 20;
    /// RE-322: the primitive's `PRIMITIVE` register still holds the value
    /// its [`super::PrimDesc::mat_anim`]'s `MObj` emitted, so the live
    /// `PrimColor` track replaces the packed primitive colour. Clear when a
    /// later `G_SETPRIMCOLOR` replaced it.
    pub const PRIM_ANIM: u32 = 1 << 21;
    /// RE-322: as [`PRIM_ANIM`], for `LIGHT_1` (`Light1Color`). Set only on
    /// a [`LIT`] primitive, the only kind that reads the light.
    pub const LIGHT1_ANIM: u32 = 1 << 22;
    /// RE-322: as [`LIGHT1_ANIM`], for `LIGHT_2` (`Light2Color`, ambient).
    pub const LIGHT2_ANIM: u32 = 1 << 23;
    /// RE-326: the primitive's texture image is its `mat_anim`'s
    /// `sprites[texture_id_curr]`, so `TextureIDCurrent` selects it. Clear
    /// when a display list loaded its own image after the `MObj`.
    pub const IMAGE_ANIM: u32 = 1 << 24;
    /// RE-326: as [`IMAGE_ANIM`], for the TLUT and `PaletteID`.
    pub const PALETTE_ANIM: u32 = 1 << 25;
    /// RE-326: tile 0's window is the `MObj`'s, so `TraU`/`TraV`/`ScaU`/
    /// `ScaV` move it.
    pub const TILE0_ANIM: u32 = 1 << 26;
    /// RE-326: `G_TEXTURE`'s scale is the `MObj`'s, so `ScaU`/`ScaV` scale
    /// the coordinates.
    pub const SCALE_ANIM: u32 = 1 << 27;
    /// RE-418: `MeshMaterial::shade_minus_env`, RGB
    /// `(SHADE - ENVIRONMENT) * TEXEL0`. The vertex colour is the shade; a
    /// draw that sets ENV (Yoshi's egg shield) subtracts it per vertex.
    pub const SHADE_MINUS_ENV: u32 = 1 << 28;
    /// RE-422: `MeshMaterial::head1`, the primitive draws from task
    /// display-list head 1. A camera pass runs all its links' head-0 lists
    /// before their head-1 lists.
    pub const HEAD1: u32 = 1 << 29;
    /// `MeshMaterial::env_lerp`: the second colour cycle blends towards
    /// ENV by its alpha. An item colour animation's draw sets ENV.
    pub const ENV_LERP: u32 = 1 << 30;
    /// `MeshMaterial::alpha_blend` is `TexelOnly` or `Shade`: the combined
    /// alpha reads no `PRIMITIVE`, so a live prim track
    /// (`EffectColors::vertex_color`) leaves the vertex alpha alone. The
    /// opening room's "Nintendo" glow pass (`52+0x1BFC8`, alpha `TEXEL0`
    /// under a prim-animated `MObj` at alpha 0x80) drew at half alpha.
    pub const ALPHA_NO_PRIM: u32 = 1 << 31;
}

/// The one GE alpha comparison that reproduces a primitive's RDP alpha
/// discard gates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlphaGate {
    /// No alpha discard at all.
    Off,
    /// `alpha > reference`.
    Greater(u8),
    /// `alpha >= reference`.
    GreaterOrEqual(u8),
}

/// The least combined alpha a `TEX_EDGE` pixel of full coverage keeps
/// (RE-424). `CVG_X_ALPHA` scales the pixel's coverage (0-8 subpixels) by
/// its alpha, `cvg' = (alpha * cvg + 4) >> 8`, and with `AA_EN` (set by
/// every `TEX_EDGE` mode in the archive) the RDP writes nothing where
/// `cvg'` is 0: at `cvg = 8` that is `alpha < 32`. The GE has no coverage,
/// so every pixel counts as fully covered.
pub const TEX_EDGE_MIN_ALPHA: u8 = 32;

/// Resolves a primitive's two independent RDP alpha gates onto the GE's single
/// alpha-test unit.
///
/// The two gates are genuinely different hardware (RE-195):
///
/// * [`flags::ALPHA_TEST`] is the `CVG_X_ALPHA | ALPHA_CVG_SEL` cutout: the
///   RDP drops a pixel whose alpha-scaled coverage is zero, which for a
///   fully covered pixel is `alpha >= 32` ([`TEX_EDGE_MIN_ALPHA`], RE-424).
///   RE-069 approximated it as `alpha > 0`.
/// * [`flags::ALPHA_COMPARE_THRESHOLD`] is `G_AC_THRESHOLD`, a real
///   comparison of final pixel alpha against `G_SETBLENDCOLOR`'s alpha. Under
///   `ALPHA_CVG_SEL | CVG_X_ALPHA` the compared alpha is
///   `(alpha * cvg + 4) >> 3`, the combined alpha itself at full coverage.
///
/// A pixel must pass both, so the GE compares against the larger bound;
/// threshold zero without the cutout is a real no-op gate and is expressed
/// as such rather than strengthened into one.
///
/// Extracted from the draw path so it can be tested on the host; the PSP side
/// only maps the result onto `sceGuAlphaFunc`.
pub fn alpha_gate(prim_flags: u32, alpha_compare_ref: u32) -> AlphaGate {
    let cutout = prim_flags & flags::ALPHA_TEST != 0;
    let floor = if cutout { TEX_EDGE_MIN_ALPHA } else { 0 };
    if prim_flags & flags::ALPHA_COMPARE_THRESHOLD != 0 {
        // Only the alpha channel of the packed ABGR reference is meaningful.
        let reference = ((alpha_compare_ref >> 24) & 0xFF) as u8;
        return AlphaGate::GreaterOrEqual(reference.max(floor));
    }
    if cutout {
        return AlphaGate::GreaterOrEqual(floor);
    }
    AlphaGate::Off
}

/// Resolves a primitive's pre-pack material into the same [`AlphaGate`]
/// `alpha_gate` computes from packed `PrimDesc` flags, plus whether the GE
/// blend unit will actually be enabled for it -- so build-time texture
/// compensation (`filter_compensation`) can ask "what will the GE really
/// alpha-test/blend against" without assuming a threshold or duplicating the
/// composition rule `alpha_gate` already owns.
pub fn material_alpha_state(m: &crate::mesh::MeshMaterial) -> (AlphaGate, bool) {
    let mut f = 0u32;
    if m.alpha_test {
        f |= flags::ALPHA_TEST;
    }
    let alpha_compare_ref = if m.alpha_compare_threshold {
        f |= flags::ALPHA_COMPARE_THRESHOLD;
        m.blend_color.map_or(0, crate::psp_texture::pack_abgr)
    } else {
        0
    };
    // Mirrors `add_mesh`'s own `flags::ALPHA_BLEND` gate (RE-129/RE-130):
    // `translucent` alone never enables real GE blending without a
    // classified alpha-blend formula to bake vertices for.
    let translucent_blend = m.translucent && m.alpha_blend.is_some();
    (alpha_gate(f, alpha_compare_ref), translucent_blend)
}

/// One draw: a range of indices plus the state to draw them under.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimDesc {
    /// Index into the texture table, or `u32::MAX` for untextured.
    pub texture: u32,
    pub flags: u32,
    /// `combiner_shade_scale`'s resolved scale (RE-106), already folded into
    /// affected vertices at pack time (`add_mesh`) for the baked-light path.
    /// Runtime GE lighting also reads this back as the ambient/diffuse
    /// material colour, preserving the N64 combiner's scale on `SHADE`.
    pub prim_color: u32,
    /// The raw `G_SETENVCOLOR` value a primitive resolved, when one exists.
    /// Not consumed by `psp/src/meshdraw.rs` either -- primitives that need
    /// it at runtime already carry it via `texture_blend_base` (RE-073);
    /// this copy is for inspection only, same as `prim_color` above. R0.6's
    /// "environment color verified" acceptance item, not this field, is
    /// where the remaining real gap (primitives whose combiner reads
    /// `ENVIRONMENT` in a shape this converter can't yet resolve) is
    /// tracked.
    pub env_color: u32,
    /// Byte offset into the blob of the first index.
    pub index_offset: u32,
    pub index_count: u32,
    /// `flags::TEXTURE_BLEND`'s base colour (packed ABGR), zero otherwise
    /// (RE-073).
    pub texture_blend_base: u32,
    /// `flags::TEXTURE_BLEND`'s target colour (packed ABGR), zero otherwise
    /// (RE-073).
    pub texture_blend_target: u32,
    /// `flags::FLAT_COLOR`'s colour (packed ABGR), zero otherwise (RE-079).
    pub flat_color: u32,
    /// `G_MW_LIGHTCOL` LIGHT_1 (directional) colour, packed ABGR. Consult
    /// [`flags::LIGHT1_COLOR`] for whether it is present: zero is valid.
    pub light1_color: u32,
    /// `G_MW_LIGHTCOL` LIGHT_2 (ambient, with one directional light) colour,
    /// packed ABGR. Consult [`flags::LIGHT2_COLOR`] for whether it is present:
    /// zero is valid.
    pub light2_color: u32,
    /// `flags::ALPHA_COMPARE_THRESHOLD`'s reference alpha (packed ABGR;
    /// only the alpha byte is meaningful), zero otherwise (RE-195).
    pub alpha_compare_ref: u32,
    /// Object/material animation driving this primitive, or
    /// [`TextureDesc::NO_ANIM`]. This lives on the primitive because effect
    /// scripts also animate untextured colour state.
    pub mat_anim: u32,
    /// `G_TEXTURE`'s raw `scale_s` where this primitive's texgen coordinates
    /// are generated; `0` when [`flags::TEXTURE_GEN`] is clear.
    ///
    /// The RSP replaces authored UVs entirely under `G_TEXTURE_GEN` and then
    /// applies this scale to the *generated* coordinate, so it cannot be
    /// recovered from the pre-scaled `u`/`v` a packed vertex carries. See
    /// [`crate::mesh::MeshMaterial::texgen_scale`].
    pub texgen_scale_s: u16,
    /// `G_TEXTURE`'s raw `scale_t`; see [`Self::texgen_scale_s`].
    pub texgen_scale_t: u16,
    /// The render tile's own `uls` origin, raw S10.2 (quarter-texel), for a
    /// texgen primitive; `0` when [`flags::TEXTURE_GEN`] is clear.
    ///
    /// The RDP subtracts the tile origin from *any* texture coordinate before
    /// addressing TMEM, generated ones included. `mesh::Builder::push_vertex`
    /// bakes that subtraction into authored UVs at pack time (RE-359) —
    /// a generated coordinate has no pack-time value to bake it into,
    /// so the same shift has to be applied at draw time through
    /// `sceGuTexOffset`. Measured (`romtool texgen`): 57 of 3012 texgen
    /// triangles bind a tile with a nonzero origin, all in `StageMetalFile2`
    /// and all on a clamped axis, ranging from 0.5 to 3 texels.
    pub texgen_origin_s: u16,
    /// The render tile's own `ult` origin; see [`Self::texgen_origin_s`].
    pub texgen_origin_t: u16,
    /// RE-312: validated per-primitive sampling phase in S10.5 units.
    /// Applied after tile-origin removal and material UV animation, without
    /// changing shared source vertices or any other primitive's mapping.
    pub phase_s_q5: i16,
    pub phase_t_q5: i16,
}

impl PrimDesc {
    pub const SIZE: usize = 64;
    pub const NO_TEXTURE: u32 = u32::MAX;

    /// The `mat_anim` entry whose `TextureIDCurrent` selects this
    /// primitive's image, if its `MObj` still owns it (RE-326).
    pub fn image_anim(&self) -> Option<u32> {
        self.owned_anim(flags::IMAGE_ANIM)
    }

    /// The `mat_anim` entry whose `PaletteID` selects this primitive's CLUT,
    /// if its `MObj` still owns the TLUT (RE-326). Per primitive, not per
    /// texture: `MObj`s with different scripts can share one image.
    pub fn palette_anim(&self) -> Option<u32> {
        self.owned_anim(flags::PALETTE_ANIM)
    }

    fn owned_anim(&self, bit: u32) -> Option<u32> {
        (self.mat_anim != TextureDesc::NO_ANIM && self.flags & bit != 0).then_some(self.mat_anim)
    }
}

/// A mesh: one shared vertex buffer and a run of primitives.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MeshDesc {
    /// Byte offset into the blob of the vertex array.
    pub vertex_offset: u32,
    pub vertex_count: u32,
    /// Index of the first primitive in the primitive table.
    pub first_prim: u32,
    pub prim_count: u32,
    /// Which archive file this came from, for debugging.
    pub source_file: u32,
    /// Byte offset of the source display list, for debugging.
    pub source_offset: u32,
    /// Eight bytes per vertex: loading node (u16), source position (3 i16).
    /// u32::MAX means no borrowed vertices. Node u16::MAX means this mesh;
    /// u16::MAX - 1 means the object root, before any joint matrix.
    pub binding_offset: u32,
}

impl MeshDesc {
    pub const SIZE: usize = 28;
}

/// A texture, stored ready for `sceGuTexImage`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextureDesc {
    pub width: u16,
    pub height: u16,
    /// Row stride in texels (`sceGuTexImage`'s buffer width); a power of
    /// two, may exceed `width`, and at least 16 bytes of row
    /// (`psp_texture::ge_buffer_stride`, RE-319), except a wallpaper's:
    /// whole 16-byte rows past `width` (`psp_texture::trimmed_stride`,
    /// RE-419). The declared GE size comes from `width`/`height`
    /// (`psp_texture::ge_texture_dims`), not from this. Rows stored: the
    /// power of two of `height`.
    pub stride: u16,
    /// `Psm` discriminant.
    pub psm: u8,
    /// Non-zero if the texel data is swizzled.
    pub swizzled: u8,
    pub data_offset: u32,
    pub data_len: u32,
    pub palette_offset: u32,
    /// CLUT entries; zero for non-paletted formats.
    pub palette_len: u32,
    /// Mip levels stored back to back in `data_offset`, level 0 first. Always
    /// at least 1; a pack written before mipmaps existed reads back 0, which
    /// the reader normalises to 1 (RE-053).
    pub levels: u32,
    /// Index into the `MatAnimDesc` table if this texture's palette is
    /// cycled by a material animation script, or [`TextureDesc::NO_ANIM`]
    /// (RE-089/RE-090/RE-091). `palette_offset`/`palette_len` above still
    /// name this texture's palette *at pack time* (costume 0's, matching
    /// every other baked colour) — a device-side player swaps the active
    /// CLUT for one of `MatAnimDesc`'s resolved variants instead of reading
    /// these two fields, but they stay meaningful as the frame-0 fallback.
    pub mat_anim: u32,
    /// [`TextureDesc::ROLE_NORMAL`], [`TextureDesc::ROLE_FRAMEBUFFER`], or
    /// [`TextureDesc::ROLE_FIGHTER_SHADOW`]
    /// (RE-099/RE-100, `VERSION` 14). A framebuffer-role entry has
    /// `data_len`/`palette_len` of 0 by construction — there is no ROM data
    /// to bake, only `width`/`height`/`psm` describing the small buffer the
    /// device must fill at run time before this texture is first drawn.
    pub role: u32,
    /// [`TextureDesc::CLAMP_S`] / [`TextureDesc::CLAMP_T`] (RE-102,
    /// `VERSION` 15): `G_SETTILE`'s `cms`/`cmt` clamp bit per axis, from
    /// [`crate::mesh::TextureRef::clamp_s`]/`clamp_t`. Unset for every axis
    /// that mirrors instead (mirroring is pre-baked into the pixel data at
    /// pack time, RE-067) or that never wraps at all -- both read identically
    /// to `Repeat` on the PSP GE, so leaving the bit off for them costs
    /// nothing and keeps this purely additive over `VERSION` 14 packs.
    pub wrap: u8,
    /// The render tile's `G_SETTILE` format this texture was converted
    /// through, as `TILE_KNOWN | fmt << 2 | siz`, or 0 when none applies
    /// (framebuffer and shadow textures). `VERSION` 36 (RE-327): the
    /// `MObj` never sets tile 0's format, so a check reading a sprite
    /// needs the display list's.
    pub tile: u8,
    /// [`TextureDesc::TILE_MIRROR_S`]/[`TextureDesc::TILE_MIRROR_T`]: axes
    /// baked as mirrored period pairs (RE-067).
    pub tile_mirror: u8,
    /// One source period per axis, in texels: the tile after the mask
    /// narrowing (RE-044). The texture repeats, or mirrors, every period.
    pub tile_period: [u16; 2],
    /// [`crate::mesh::TextureRef::source_width`]: the source row length, in
    /// texels of the tile's size.
    pub tile_source_width: u16,
    /// [`TextureDesc::TEXELS_COMPENSATED`] when level 0 holds the 3-point
    /// filter compensation of the source texels rather than the texels
    /// themselves (RE-305, RE-306; `VERSION` 37, RE-336).
    pub texels: u8,
    /// [`source_digest`] of the source tile's bytes: `tile_period[1]` rows
    /// of `tile_source_width.max(tile_period[0])` texels from the image
    /// pointer, or 0 when none is recorded (`VERSION` 37, RE-336).
    pub source_digest: u32,
}

impl TextureDesc {
    /// 40: `u16 * 3 + u8 * 2` is 8 bytes, plus seven `u32` is 28 (36 total),
    /// plus `wrap`'s 1 byte padded to a 4-byte multiple (there is no
    /// requirement each descriptor itself be 16-byte aligned, only the blob
    /// region as a whole -- `PrimDesc::SIZE` is 36 for a similar reason).
    /// `wrap` (`VERSION` 15) is the second field to grow this struct, after
    /// `role` (`VERSION` 14) did the same to 36; neither found spare tail
    /// padding to fill instead.
    ///
    /// This was declared as 20 and the writer emitted 24, so every descriptor
    /// after the first was read from the wrong offset and textures came out as
    /// coloured noise on device. The size guard test below exists because the
    /// original round-trip test only checked texture 0, where the offset is
    /// correct no matter what the stride says.
    ///
    /// `VERSION` 36 adds the render tile's shape after `wrap` (48).
    /// `VERSION` 37 adds `texels` in the spare byte after `tile_mirror` and
    /// `source_digest` at the end (52).
    pub const SIZE: usize = 52;
    pub const NO_ANIM: u32 = u32::MAX;
    /// Baked from real ROM texel data at pack time -- every texture before
    /// `VERSION` 14.
    pub const ROLE_NORMAL: u32 = 0;
    /// No baked bytes: filled in on the PSP device from a runtime framebuffer
    /// capture the first time it is needed (RE-099/RE-100). `data_offset`/
    /// `data_len`/`palette_offset`/`palette_len` are all 0 for this role.
    pub const ROLE_FRAMEBUFFER: u32 = 1;
    /// The one `ftShadowProcDisplay` texture, extracted from file 84 at
    /// `0x3A68`.  A semantic role avoids a runtime dependency on incidental
    /// texture-table order.
    pub const ROLE_FIGHTER_SHADOW: u32 = 2;
    /// `wrap` bit for `G_TX_CLAMP` on the S axis (RE-102).
    pub const CLAMP_S: u8 = 1 << 0;
    /// `wrap` bit for `G_TX_CLAMP` on the T axis (RE-102).
    pub const CLAMP_T: u8 = 1 << 1;
    /// `tile` bit: the fields after it are recorded (RE-327).
    pub const TILE_KNOWN: u8 = 0x80;
    /// `tile_mirror` bit for a mirrored S axis.
    pub const TILE_MIRROR_S: u8 = 1 << 0;
    /// `tile_mirror` bit for a mirrored T axis.
    pub const TILE_MIRROR_T: u8 = 1 << 1;
    /// `texels` bit: level 0 is a filter compensation, not the source.
    pub const TEXELS_COMPENSATED: u8 = 1 << 0;
    /// `texels` bit: a direct-colour texture stored as `PsmT4`/`PsmT8` with
    /// a CLUT of its own colours ([`crate::psp_texture::palettize_lossless`],
    /// `VERSION` 109, RE-491). No material animation swaps its CLUT.
    pub const TEXELS_PALETTIZED: u8 = 1 << 1;

    /// The recorded render tile's `(fmt, siz)`, or `None`.
    pub fn tile_format(&self) -> Option<(u8, u8)> {
        (self.tile & Self::TILE_KNOWN != 0).then_some(((self.tile >> 2) & 7, self.tile & 3))
    }
}

/// An assembled object: a run of nodes forming one `DObjDesc` hierarchy.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjectDesc {
    /// Index of the first node in the node table.
    pub first_node: u32,
    pub node_count: u32,
    /// Which archive file this came from, for debugging.
    pub source_file: u32,
    /// Byte offset of the source `DObjDesc` array, for debugging.
    pub source_offset: u32,
}

impl ObjectDesc {
    pub const SIZE: usize = 16;
}

/// The order the original draws an object's nodes in, from each node's
/// parent index within the object.
///
/// A `DObjDesc` array is preorder, so a node's descendants follow it
/// contiguously. The packer appends a leaf for each list a node cannot hold
/// (`tools/romtool`'s `node_extra`: a second `DObjDLLink` entry), after
/// every `DObjDesc` node. Such a leaf breaks that contiguity; it goes right
/// after its parent, whose links `gcDrawDObjTreeDLLinksForGObj` draws before
/// the parent's children. A node drawn out of this order can paint over a
/// later translucent list that writes no depth (RE-459: the ending's window
/// jamb over the curtain).
pub fn dobj_draw_order(parents: &[Option<usize>]) -> Vec<usize> {
    let n = parents.len();
    let descends = |mut k: usize, p: usize| loop {
        match parents[k] {
            Some(q) if q == p => return true,
            Some(q) if q > p && q < k => k = q,
            _ => return false,
        }
    };
    let appended: Vec<bool> = (0..n)
        .map(|i| match parents[i] {
            Some(p) if p < i => (p + 1..i).any(|k| !descends(k, p)),
            _ => false,
        })
        .collect();
    fn place(i: usize, parents: &[Option<usize>], appended: &[bool], order: &mut Vec<usize>) {
        order.push(i);
        for j in 0..parents.len() {
            if appended[j] && parents[j] == Some(i) {
                place(j, parents, appended, order);
            }
        }
    }
    let mut order = Vec::with_capacity(n);
    for i in (0..n).filter(|&i| !appended[i]) {
        place(i, parents, &appended, &mut order);
    }
    order
}

/// `order` as runs of consecutive indices: one hiding walk per run draws
/// an object in that order.
pub fn draw_runs(order: &[u32]) -> Vec<core::ops::Range<u32>> {
    let mut runs: Vec<core::ops::Range<u32>> = Vec::new();
    for &i in order {
        match runs.last_mut() {
            Some(run) if run.end == i => run.end += 1,
            _ => runs.push(i..i + 1),
        }
    }
    runs
}

/// One node of an object: an optional mesh under a baked world transform.
///
/// The matrix is **baked at build time**, not composed on device. A static
/// stage then costs one `sceGumLoadMatrix` per node and no trigonometry at all,
/// which matters because the PSP has no fast `sin`/`cos` outside the VFPU.
/// Animation will need the local TRS back, but only for the nodes that actually
/// move, so paying 64 bytes a node for every joint now would be premature.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NodeDesc {
    /// Index into the mesh table, or [`NodeDesc::NO_MESH`]. Just over half the
    /// nodes in the archive are pure transforms with no geometry of their own.
    pub mesh: u32,
    /// Index into the node table, or [`NodeDesc::NO_PARENT`] for a root.
    /// Absolute, not object-relative, so it can be followed without the object.
    pub parent: u32,
    /// Column-major world matrix, laid out for `sceGumLoadMatrix`.
    ///
    /// The translation column is pre-divided by [`MODEL_SCALE`] so it lives in
    /// the same normalised space as the `i16` vertex positions the GE reads.
    ///
    /// This is the **rest pose**, baked. An animated object recomposes its own
    /// from [`NodeDesc::rest`] each tick; a static one uses this as it stands,
    /// which is every stage and every object in the viewer.
    pub world: [f32; 16],
    /// The node's own local transform, before its parent's is applied:
    /// translate, rotate (radians, ZYX), scale.
    ///
    /// `world` is derivable from these and the parent chain, and is stored
    /// anyway because the static path reads it every frame and should not pay
    /// to rebuild it. What it is *not* derivable from is `world` alone —
    /// decomposing a matrix back into a rotation and a scale is lossy, and an
    /// animation needs to overwrite individual tracks of exactly these numbers
    /// while leaving the others at rest (RE-036).
    pub rest_translate: [f32; 3],
    pub rest_rotate: [f32; 3],
    pub rest_scale: [f32; 3],
    /// Renderer flags derived from the source matrix kind (not the raw id).
    pub flags: u32,
}

impl NodeDesc {
    /// `4 + 4 + 64 + 36`, padded to a 16-byte stride.
    pub const SIZE: usize = 112;
    pub const NO_MESH: u32 = u32::MAX;
    pub const NO_PARENT: u32 = u32::MAX;
    /// Camera-relative placement for ROM matrix kinds 44/46/48/50.
    /// Kind46 spins around Z; kinds 44/48/50 ignore authored rotation.
    pub const FLAG_BILLBOARD: u32 = 1 << 0;
    /// Kind46 uses the descriptor's Z angle for screen-plane spin (RE-141).
    pub const FLAG_BILLBOARD_SPIN_Z: u32 = 1 << 2;

    /// Rest-pose spin for ROM-derived billboard kinds. Dynamic animation
    /// angles are not represented by this accessor.
    pub fn billboard_rest_spin(&self) -> f32 {
        if self.flags & Self::FLAG_BILLBOARD_SPIN_Z != 0 {
            self.rest_rotate[2]
        } else {
            0.0
        }
    }

    /// Set alongside [`NodeDesc::FLAG_BILLBOARD`] for `Kind48` specifically
    /// (RE-126/RE-132): real hardware builds this kind's matrix from
    /// `sGCMatrixMod1F`, a *camera-pitch-locked* `LookAt` (`objdisplay.c`
    /// case 48) that collapses the camera's real X/Z position into a single
    /// horizontal distance before building the matrix, rather than
    /// `Kind46`'s fully screen-aligned one -- invariant to the camera's yaw,
    /// but not to its pitch. Confirmed which of `gcPrepCameraMatrix`'s two
    /// branch variables (`var_s3`) SSB64 actually takes during normal
    /// gameplay by tracing `gcSetCameraMatrixMode`'s only three call sites:
    /// `gmCameraDefaultProcDisplay` (the "Default" camera, matching this
    /// project's own `ssb_game::camera`) sets mode `3`, which sets `var_s3
    /// = 1` -- the branch that keeps the real `Y` component, matching a
    /// `Y`-up world. The sibling variable (`spC8`, which would compute
    /// `Kind50`'s own `sGCMatrixMod2F`) is never set away from its `0`
    /// default by that same mode, confirming independently (not just by
    /// archive census, RE-063) that `Kind50` reads an always-zero matrix in
    /// real gameplay -- genuinely dead, not merely unused, so it is left
    /// folded into `Kind46`'s treatment rather than guessed at.
    pub const FLAG_BILLBOARD_PITCH_LOCKED: u32 = 1 << 1;
}

/// One fighter's animation for one movement status.
///
/// Everything the runtime needs to play it is either here or in the joint
/// entries this points at — deliberately, so driving an animation does not
/// require first resolving which object a fighter is, which mask says which of
/// its descriptors became joints, or which archive file any of it came from.
/// That resolution is build-time work (RE-036) and it is already done.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimDesc {
    /// `FTKind` ordinal.
    pub fighter: u32,
    /// Which movement status, matching `crate::anim`'s `SLOT_*`.
    pub slot: u32,
    /// Archive file the scripts came from. Stored so a wrong pose can be
    /// traced back to the bytes it was read from, as meshes store theirs.
    pub source_file: u32,
    /// Length in frames at playback speed 1.0, or 0 when the animation loops.
    pub frames: u32,
    /// First entry in the joint table, and how many.
    pub first_joint: u32,
    pub joint_count: u32,
    /// Byte offset into the blob of the animation file's bytes. Script offsets
    /// in the joint entries are relative to this.
    pub script_offset: u32,
    pub script_len: u32,
}

impl AnimDesc {
    /// `fighter` value marking a stage controller object's animation.
    /// `slot` is the index into `ground_obj::ANIMS` (RE-357).
    pub const GROUND: u32 = u32::MAX - 3;

    /// `fighter` value marking a stage controller's material animation.
    /// `slot` is the index into `ground_obj::MAT_ANIMS` (RE-364). Each
    /// joint's `node` is not a node: it names the [`MatAnimDesc`] of the
    /// `MObj` the script restarts, or [`AnimJoint::NO_NODE`] for an `MObj`
    /// with no packed mesh (a Yoshi's Island cloud).
    pub const GROUND_MAT: u32 = u32::MAX - 4;

    /// `fighter` value marking a fighter's shield pose (RE-367). `slot` is
    /// `kind * SHIELD_SECTORS + sector`, one per `shield_anim_joints` entry.
    /// Joint 0 is `XRotN`, the last is `YRotN`, and the rest drive the
    /// fighter's joints in order. `frames` is not a length: it is the byte
    /// offset of `dobj_lookup`, the neutral pose, within the script bytes.
    pub const SHIELD_POSE: u32 = u32::MAX - 5;

    /// Per-joint big-endian `Vec3f` translation scales. `slot` is `FTKind`,
    /// and `script` contains exactly the scale array from `FTAttributes`.
    pub const TRANSLATE_SCALES: u32 = u32::MAX - 6;

    /// Training's original big-endian sprite layout tables. Slot 0 is
    /// file 254's first 0x1B8 bytes; sprites are keyed by pointer slot.
    pub const TRAINING_LAYOUT: u32 = u32::MAX - 10;

    /// `fighter` value marking a weapon's `WPAttributes.anim_joints` stream.
    /// `slot` is one of the `WEAPON_ANIM_*` keys below.
    pub const WEAPON: u32 = u32::MAX - 7;

    /// `fighter` value marking an item's `ITAttributes.anim_joints` stream.
    /// `slot` is one of the `ITEM_ANIM_*` keys below.
    pub const ITEM: u32 = u32::MAX - 8;
    /// `fighter` value marking a whole file Sector Z's Arwing plays scripts
    /// from (`sector::SLOT_*`): file 153's flight paths or file 161's
    /// Arwing scripts. The joint table is empty.
    pub const SECTOR: u32 = u32::MAX - 9;

    /// [`Self::ITEM`] slot of Ness's PK Fire flame (file 336's table at
    /// 0xAF0).
    pub const ITEM_ANIM_NESS_PK_FIRE: u32 = 0;
    /// [`Self::ITEM`] slot of Link's Bomb (file 353's table at 0x1990).
    pub const ITEM_ANIM_LINK_BOMB: u32 = 1;
    pub const ITEM_ANIM_EGG: u32 = 2;
    /// [`Self::ITEM`] slots of the Poké Ball Pokémon's appear script on
    /// each kind's tree, by kind from Onix (`crate::mmonster::VISUALS`).
    pub const ITEM_ANIM_MMONSTER_APPEAR: u32 = 3;
    /// [`Self::ITEM`] slots of their status scripts, by kind.
    pub const ITEM_ANIM_MMONSTER_STATUS: u32 = 16;
    /// [`Self::ITEM`] slot of the Shells' slide spin
    /// (`llITCommonDataShellAnimJoint`, file 86 + 0x6018) on the root of
    /// their tree at 0x5F88, which `it{G,R}ShellSpinAddAnim` adds.
    pub const ITEM_ANIM_SHELL_SPIN: u32 = 32;

    /// [`Self::WEAPON`] slot of Link's Boomerang (file 325's table at 0x6C0).
    pub const WEAPON_ANIM_LINK_BOOMERANG: u32 = 0;
    /// [`Self::WEAPON`] slot of Kirby's Final Cutter wave (file 328's table
    /// at 0x1D410).
    pub const WEAPON_ANIM_KIRBY_CUTTER: u32 = 1;
    /// [`Self::WEAPON`] slot of the aerial Thunder Jolt (342 + 0x360).
    pub const WEAPON_ANIM_PIKACHU_JOLT_AIR: u32 = 2;
    /// [`Self::WEAPON`] slot of the ground Thunder Jolt (342 + 0x1A20).
    pub const WEAPON_ANIM_PIKACHU_JOLT_GROUND: u32 = 3;
    /// [`Self::WEAPON`] slot of Ness's PK Thunder head (335 + 0x7D20).
    pub const WEAPON_ANIM_NESS_PK_THUNDER: u32 = 4;
    /// [`Self::WEAPON`] slots of the Hydro Pump (86 + 0xFA90) and the Smog
    /// (86 + 0x13190), RE-435.
    pub const WEAPON_ANIM_KAMEX_HYDRO: u32 = 5;
    pub const WEAPON_ANIM_DOGAS_SMOG: u32 = 6;
    /// [`Self::WEAPON`] slot of Link's Spin Attack weapon graphic
    /// (`llLinkMainSpinAttackWeaponAttributes.anim_joints`, 324 + 0x11990).
    pub const WEAPON_ANIM_LINK_SPIN_ATTACK: u32 = 7;

    /// `shield_anim_joints` has one table per 45-degree stick sector.
    pub const SHIELD_SECTORS: u32 = 8;

    /// `fighter` value marking an effect-manager DObj animation. `slot` is
    /// the index into `effect::MANAGER_EFFECT_KEYS` (RE-174).
    pub const EFFECT: u32 = u32::MAX - 2;

    /// `fighter` value marking an LB results-screen transition animation.
    /// Transition entries sit after fighter and stage animations; `slot` is
    /// the original `dLBTransitionDescs` index (RE-146).
    pub const TRANSITION: u32 = u32::MAX - 1;

    /// `fighter` value marking a *stage* animation rather than a fighter's.
    /// Stage entries sit after the dense fighter block, and `slot` is the
    /// stage index (RE-051).
    pub const STAGE: u32 = u32::MAX;

    pub const SIZE: usize = 32;
}

/// One joint of one animation: its script, and the node it drives.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct AnimJoint {
    /// Byte offset of this joint's script within the animation's bytes, or
    /// [`AnimJoint::NO_SCRIPT`]. Roughly a fifth of joints are not animated by
    /// any given animation and keep their rest pose.
    pub script: u32,
    /// Absolute node index this joint drives, or [`AnimJoint::NO_NODE`].
    ///
    /// Absolute rather than object-relative for the same reason `NodeDesc`'s
    /// parent is: it can be followed without first knowing the object.
    pub node: u32,
}

impl AnimJoint {
    pub const SIZE: usize = 8;
    pub const NO_SCRIPT: u32 = u32::MAX;
    pub const NO_NODE: u32 = u32::MAX;
}

/// A `PaletteID`-cycling material animation: the driving script, and where
/// its resolved palette variants (RE-089/RE-090) sit in [`MatAnimPalette`].
///
/// One entry per animated *texture*, not per primitive or per `MObjSub`:
/// `pack_mesh`'s existing texture cache already dedupes by texel location
/// (`(data_file, data_offset)`), so every primitive drawing this texture
/// already shares one [`TextureDesc`] — [`TextureDesc::mat_anim`] points
/// here, and a device-side player ticks one [`crate::matanim::MaterialJoint`]
/// per entry, not one per primitive.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MatAnimDesc {
    /// Byte range in the blob of the source file's script window
    /// ([`MatAnimWindowHeader`]), one per archive file: only the words its
    /// scripts reach, jump targets rebased (`VERSION` 149).
    pub file_offset: u32,
    pub file_len: u32,
    /// Byte offset of the driving script within that window (RE-087/RE-089);
    /// [`crate::matanim::MaterialJoint::tick`] runs on the window's bytes.
    pub script: u32,
    /// First entry in the [`MatAnimPalette`] table, and how many follow —
    /// the exact count [`crate::mobj::read_palettes`]'s bound produced, not
    /// a guess (RE-088 found no sound local bound exists; RE-089 supplies
    /// one from this same script).
    pub first_palette: u32,
    pub palette_count: u32,
    /// Archive file/offset of the driving `MObjSub`, for debugging.
    pub source_file: u32,
    pub source_offset: u32,
    /// Runtime-selectable sprites indexed by `TextureIDCurrent`. For a
    /// script that drives a two-tile blend ([`LodBlendDesc`]), slots past
    /// the replay's highest `TextureIDCurrent` are [`TextureDesc::NO_ANIM`]:
    /// tile 0 never reads them and tile 1 has its own images (RE-364).
    pub texture_count: u32,
    pub textures: [u32; Self::MAX_TEXTURES],
    /// Initial material-track values, preserved as raw `f32` bits.  A live
    /// joint replaces only the tracks it drives; the renderer uses these as
    /// the source-faithful rest transform for UV animation.
    pub base_tracks: [u32; 10],
    /// See [`crate::mobj::MObjMaterial::mat_anim_uv_mode`].
    pub uv_mode: u32,
    /// `MObjSub::{unk0A,unk0C,unk0E}` promoted to `u32`; needed for the
    /// source tile-window equations while UV tracks are live.
    pub uv_tile_params: [u32; 3],
    /// `MObjSub::{unk24, unk28, unk44}` as raw `f32` bits, the inputs of
    /// `gcDrawMObjForDObj`'s `unk10 == 1` halving of `scau`, `trau` and
    /// `scrollu`. Read only under [`crate::mobj::UV_MODE_HALF`] (RE-327,
    /// `VERSION` 36).
    pub uv_half: [u32; 3],
}

impl MatAnimDesc {
    /// Measured maximum across manager-effect material streams.
    pub const MAX_TEXTURES: usize = 8;
    pub const SIZE: usize = 132;
}

/// The head of a material-animation script window (`VERSION` 149): every
/// [`MatAnimDesc`] of one archive file shares it. Little-endian:
///
/// - `root_count`, `restart_count`;
/// - `root_count` × (source offset, window offset), by source offset: each
///   script a joint can start on ([`Pack::mat_anim_script`]);
/// - `restart_count` × [`MatAnimRestart`], by key;
/// - the reached script words, big-endian as in the file, jump targets
///   rebased to window offsets ([`crate::matanim::script_window`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatAnimWindowHeader {
    pub root_count: u32,
    pub restart_count: u32,
}

impl MatAnimWindowHeader {
    pub const SIZE: usize = 8;
    pub const ROOT_SIZE: usize = 8;

    pub fn read(window: &[u8]) -> Option<Self> {
        Some(Self {
            root_count: le32(window, 0)?,
            restart_count: le32(window, 4)?,
        })
    }

    /// Where the restart rows start.
    fn restarts_at(&self) -> usize {
        Self::SIZE + self.root_count as usize * Self::ROOT_SIZE
    }
}

/// One `mobj_script(file, table, subs, node, sub)` resolved at pack time
/// (`crate::matanim::mobj_script`): the source-file script a ground or boss
/// effect restarts its material joint on, so the run time reads no pointer
/// table from the file (`VERSION` 149).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct MatAnimRestart {
    /// `MObjSub`-chain pointer-table offset (the effect's matanim joint).
    pub table: u32,
    /// The effect's `MObjSub ***` offset.
    pub subs: u32,
    pub node: u32,
    /// The `MObjSub` offset, as the desc's `source_offset`.
    pub sub: u32,
    /// The script, as a source-file offset.
    pub script: u32,
}

impl MatAnimRestart {
    pub const SIZE: usize = 20;
}

/// One resolved palette variant of an animated texture — the same shape as
/// [`TextureDesc::palette_offset`]/[`TextureDesc::palette_len`], stored
/// separately since an animated texture has several instead of one.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MatAnimPalette {
    pub palette_offset: u32,
    pub palette_len: u32,
}

impl MatAnimPalette {
    pub const SIZE: usize = 8;
}

/// The second texture of a two-tile fractional image blend (RE-321), keyed by
/// the [`MatAnimDesc`] whose `SetLFrac`/`TextureIDNext`/`ScrU`/`ScrV` tracks
/// drive it. Only primitives with [`flags::LOD_BLEND`] look one up.
///
/// `next_textures[i]` is `sprites[i]` converted through tile 1's own shape,
/// indexed by `TextureIDNext`. When tile 1's shape equals tile 0's they are
/// the same textures [`MatAnimDesc::textures`] already names.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct LodBlendDesc {
    pub mat_anim: u32,
    pub next_count: u32,
    pub next_textures: [u32; MatAnimDesc::MAX_TEXTURES],
    /// `MObjSub::{unk0A, unk38, unk3A}`: tile 1's live window equation
    /// inputs, the counterparts of [`MatAnimDesc::uv_tile_params`].
    pub tile1_params: [u32; 3],
    /// [`crate::mesh::LodBlend::origin_delta`]: tile 0's static origin less
    /// tile 1's, quarter texels (one word: S low, T high).
    pub origin_delta: [i16; 2],
    /// The texel-alpha translucent lowering (Master Hand's Fall wallpaper,
    /// RE-321): the mean alpha over the `TEXEL0` images, which pass 2's
    /// vertex alpha compensates by
    /// ([`crate::lod_blend::texel_alpha_pass_alphas`]). `None` for the
    /// opaque and the premultiplied shade-alpha lowerings. One word: bit 8
    /// set when present, the mean in bits 0-7.
    pub texel_alpha: Option<u8>,
}

impl LodBlendDesc {
    pub const SIZE: usize = 60;

    /// [`Self::texel_alpha`]'s packed word.
    pub fn texel_alpha_word(&self) -> u32 {
        self.texel_alpha.map_or(0, |m| 0x100 | u32::from(m))
    }

    /// Reads [`Self::texel_alpha_word`] back.
    pub fn texel_alpha_from_word(w: u32) -> Option<u8> {
        (w & 0x100 != 0).then_some(w as u8)
    }
}

/// A fighter primitive whose image is a texture part's `MObj` sprite
/// (RE-426): `FTTexturePart` `part` names a joint and, per detail, the
/// position of the `MObj` in its chain; `ftParamSetTexturePartID` sets that
/// `MObj`'s `texture_id_curr`, and `gcDrawMObjForDObj` loads
/// `sprites[texture_id_curr]` (the eyes and mouths). `textures[id]` is that
/// sprite converted through the primitive's own tile and palette, packed
/// for every id the fighter's motion scripts set
/// ([`TextureDesc::NO_ANIM`] elsewhere); id 0 is the primitive's own
/// texture. Sorted by `(mesh, prim)`; `prim` counts within the mesh.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TexturePartDesc {
    pub mesh: u32,
    pub prim: u32,
    pub part: u32,
    pub textures: [u32; TexturePartDesc::MAX_IDS],
}

/// A fighter's two models (RE-426): the objects of its
/// `FTCommonPartContainer`'s high- and low-detail `FTCommonPart`s, whose
/// node trees are the same shape. [`NodeDesc::NO_MESH`]-style
/// `u32::MAX` for a missing one.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FighterModelDesc {
    /// `FTKind` ordinal.
    pub kind: u32,
    pub high: u32,
    pub low: u32,
}

impl FighterModelDesc {
    pub const SIZE: usize = 12;
}

impl TexturePartDesc {
    /// The highest `texture_id` a fighter script sets is 11 (RE-426).
    pub const MAX_IDS: usize = 16;
    pub const SIZE: usize = 12 + 4 * Self::MAX_IDS;
}

/// A libultra `Sprite` an `SObj` draws, keyed by where it sits in its file
/// (RE-392). `texture` holds the image already through the format's
/// combiner, its transparent edge texels bled ([`crate::sprite::psp_image`]);
/// a draw modulates it by the
/// primitive colour when [`SpriteDesc::TINTED`] is set, else by white.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpriteDesc {
    pub source_file: u32,
    pub source_offset: u32,
    pub texture: u32,
    pub width: u16,
    pub height: u16,
    /// `red`, `green`, `blue`, `alpha`.
    pub color: [u8; 4],
    pub attr: u16,
    pub flags: u16,
    /// The `FTKind` of a fighter's sprite, with its [`SpriteDesc::role`]
    /// (`VERSION` 62, RE-393).
    pub fighter: u8,
    pub role: u8,
    /// A stock icon's costume, whose `stock_luts` entry it was decoded
    /// through.
    pub costume: u8,
    pub _pad: u8,
}

impl SpriteDesc {
    pub const SIZE: usize = 28;
    /// The combiner reads the primitive colour (I and IA formats).
    pub const TINTED: u16 = 1 << 0;
    /// No fighter owns this sprite.
    pub const ROLE_NONE: u8 = 0;
    /// `FTSprites.emblem`.
    pub const ROLE_EMBLEM: u8 = 1;
    /// `FTSprites.stock_sprite` through `stock_luts[costume]`.
    pub const ROLE_STOCK: u8 = 2;
    /// A sprite decoded through a swapped TLUT, `costume` naming which:
    /// the VS gate card through `sprite::GATE_LUTS[costume]` (RE-411), the
    /// Training one through `sprite::TRAINING_GATE_LUTS[costume]`.
    pub const ROLE_LUT: u8 = 3;
    /// A VS stage's `MPGroundData.wallpaper`, `costume` naming its
    /// `GRKind` (RE-419).
    pub const ROLE_WALLPAPER: u8 = 4;
}

/// A per-costume mesh substitution for one node (RE-098).
///
/// A fighter's alternate costumes share one baked `ObjectDesc`/`NodeDesc`
/// run; most nodes draw identically at every costume (RE-098 measured this
/// archive-wide: a third to two-thirds of a fighter's nodes actually differ,
/// never all of them), so only the (node, costume) pairs that genuinely need
/// a different baked colour or palette get an entry here, keyed by the
/// node's *global* index (`ObjectDesc::first_node + local`) rather than by
/// object, so a lookup needs no object context — just the node already being
/// drawn and the costume the caller wants.
///
/// Sorted by `(node, costume)` at build time so [`Pack::costume_mesh`] can
/// binary-search instead of scanning; costume 0 is never stored here, since
/// it is exactly the node's own baked `NodeDesc::mesh`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CostumeOverride {
    pub node: u32,
    pub costume: u32,
    pub mesh: u32,
}

impl CostumeOverride {
    pub const SIZE: usize = 12;
}

/// A [`CostumeOverride`] whose `costume` is `SKELETON_COSTUME_BASE + id` is
/// the node's mesh in electric-damage skeleton set `id` (1 or 2,
/// `FTAttributes::skeleton`, RE-414). A node with no such entry draws
/// nothing while that skeleton shows.
pub const SKELETON_COSTUME_BASE: u32 = 0x100;

/// A [`CostumeOverride`] whose `costume` is [`modelpart_costume`]`(part,
/// costume)` is the node's mesh while `ftParamSetModelPartID` gives it model
/// part `part` in that costume (Kirby's copy hats, RE-417; every fighter's
/// motion-script parts, RE-425). A part's mesh is stored only where it
/// differs from what the lookup would otherwise fall back to: the part's
/// costume 0 when that is stored, else the node's own mesh in the costume.
pub const MODELPART_COSTUME_BASE: u32 = 0x1000;

/// A [`CostumeOverride`] whose `costume` is [`accessory_costume`]`(costume)`
/// is the headgear accessory (`FTAttributes::accesspart`: Pikachu's hat,
/// Jigglypuff's bow) its joint's node draws besides its own mesh in that
/// costume (RE-425). Costume 0 has none.
pub const ACCESSORY_COSTUME_BASE: u32 = 0x2000;

/// The [`CostumeOverride`] key of the accessory in `costume`.
pub const fn accessory_costume(costume: u32) -> u32 {
    ACCESSORY_COSTUME_BASE + costume
}

/// A [`CostumeOverride`] whose `costume` is [`modelpart_flags_key`]`(part)`
/// holds, in its `mesh` field, the node's `FTModelPart::flags` while it
/// shows model part `part` (`parts->flags`, `ftParamSetModelPartID`), stored
/// only where a bit above the list kind (`& 0xF`) is set. Both detail
/// levels' graphs carry their own level's flags.
pub const MODELPART_FLAGS_BASE: u32 = 0x3000;

/// `FTPARTS_FLAG_NOFOG` (`ftdef.h`): `ftDisplayMainDecideFogDraw` draws the
/// part under `G_RM_PASS`, without the fighter's fog.
pub const PART_FLAG_NOFOG: u8 = 0x40;

/// The [`CostumeOverride`] key of model part `part`'s flags.
pub const fn modelpart_flags_key(part: u32) -> u32 {
    MODELPART_FLAGS_BASE + part
}

/// Costumes per model part in [`modelpart_costume`]'s keys.
pub const MODELPART_COSTUMES: u32 = 0x10;

/// The [`CostumeOverride`] key of model part `part` in `costume`.
pub const fn modelpart_costume(part: u32, costume: u32) -> u32 {
    MODELPART_COSTUME_BASE + part * MODELPART_COSTUMES + costume
}

/// One original LBParticle bank. Script and texture IDs are bank-local.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParticleBankDesc {
    pub first_script: u32,
    pub script_count: u32,
    pub first_texture: u32,
    pub texture_count: u32,
}

impl ParticleBankDesc {
    pub const SIZE: usize = 16;
}

/// Fixed LBScript state plus bytecode copied into pack blob.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ParticleScriptDesc {
    pub kind: u16,
    pub texture_id: u16,
    pub generator_lifetime: u16,
    pub particle_lifetime: u16,
    pub flags: u32,
    pub gravity: f32,
    pub friction: f32,
    pub velocity: [f32; 3],
    pub unknown_20: f32,
    pub unknown_24: f32,
    pub update_rate: f32,
    pub size: f32,
    pub bytecode_offset: u32,
    pub bytecode_len: u32,
}

impl ParticleScriptDesc {
    pub const SIZE: usize = 56;
}

/// One LBTexture series. Frames are consecutive global TextureDesc entries.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ParticleTextureDesc {
    pub first_frame: u32,
    pub frame_count: u32,
    pub width: u16,
    pub height: u16,
    pub flags: u32,
}

impl ParticleTextureDesc {
    pub const SIZE: usize = 16;
    pub const NO_FRAME: u32 = u32::MAX;
}

/// A rectangular extent in game units, as `MPGroundData` stores it.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Extent {
    pub top: i16,
    pub bottom: i16,
    pub right: i16,
    pub left: i16,
}

impl Extent {
    pub const SIZE: usize = 8;
}

/// A stage: its render layers, its collision, and the extents a match needs.
///
/// Everything here comes from one `MPGroundData` (RE-028) and the
/// `MPGeometryData` it points at (RE-029). The four `layers` are indices into
/// the object table — resolved at build time from the layer's `DObjDesc`
/// address, so the runtime never searches for them.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StageDesc {
    /// First entry in the line table, and how many follow.
    pub first_line: u32,
    pub line_count: u32,
    /// First entry in the map-point table (spawns, item drops).
    pub first_point: u32,
    pub point_count: u32,
    /// Object index per render-layer slot, or [`StageDesc::NO_LAYER`].
    pub layers: [u32; 4],
    /// How far the camera may travel.
    pub camera: Extent,
    /// The blast zone: outside it a fighter is KO'd.
    pub bounds: Extent,
    pub bgm_id: u32,
    /// Archive file holding the `MPGroundData`, for debugging.
    pub source_file: u32,
    pub source_offset: u32,
    /// `MPGroundData.light_angle.x/.y`, in degrees.  The original converts
    /// these with `ftDisplayLightsDrawReflect` into the directional vector it
    /// loads immediately before drawing a fighter.  Keep the source units:
    /// conversion is runtime state, not a property of archived geometry.
    pub light_angle_xy: [f32; 2],
    /// `MPGroundData.light_angle.z`, already in radians (RE-131, measured
    /// archive-wide — the ROM stores this one component pre-converted,
    /// unlike `.x`/`.y`). The real camera's own eye-direction nudge
    /// (`gm/gmcamera.c`'s `gmCameraGetAdjustAtAngle`), not a lighting value
    /// despite sharing a field with one. Was `_pad` (always `0`) before
    /// `VERSION` 17.
    pub camera_light_angle_z: f32,
    /// The seven words at `GR*Map` + [`crate::stage::HAZARD_DESC`] for the
    /// four hazard stages (`GRAttackColl` or `FTThrowHitDesc`), zero
    /// elsewhere. Which struct they are depends on the stage kind (RE-356).
    pub hazard: [i32; 7],
    /// Planet Zebes: node 1's translation Y in `llGRZebesMapAcidDObjDesc`,
    /// the acid surface above its root. Zero elsewhere.
    pub hazard_surface_y: f32,
    /// `MPGroundData.emblem_colors` and the CPU's grey after it
    /// (`VERSION` 62, RE-393).
    pub emblem_colors: [[u8; 3]; 5],
    /// `MPGroundData.fog_color` (`VERSION` 65, RE-412).
    pub fog_color: [u8; 3],
    /// `MPGroundData.item_weights`, `None` where the pointer is NULL
    /// (`VERSION` 84, RE-433).
    pub item_weights: Option<[u8; crate::stage::ITEM_WEIGHT_COUNT]>,
    /// `MPGroundData.camera_bound_team_*`: the camera's bounds around a 1P
    /// Game enemy (`VERSION` 94, RE-450).
    pub team_camera: Extent,
    /// `MPGroundData.map_bound_team_*`: a 1P Game enemy's blast zone.
    pub team_bounds: Extent,
    /// `MPGroundData.zoom_start` and `zoom_end`, for bonus pause map zoom.
    pub zoom_start: [i16; 3],
    pub zoom_end: [i16; 3],
}

impl StageDesc {
    /// The prior 164-byte stage entry followed by two three-component
    /// `i16` bonus-map zoom points.
    pub const SIZE: usize = 176;
    pub const NO_LAYER: u32 = u32::MAX;
}

/// Which side of a surface a collision line acts on, matching `MPLineKind`.
pub mod line_kind {
    pub const FLOOR: u16 = 0;
    pub const CEILING: u16 = 1;
    pub const RIGHT_WALL: u16 = 2;
    pub const LEFT_WALL: u16 = 3;
}

/// One collision polyline: a run of [`CollisionVertex`] joined end to end.
///
/// Not a single segment — `MPVertexLinks::vertex2` is a point *count*, so a
/// line is `vertex_count - 1` segments (RE-029).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LineDesc {
    /// First entry in the collision-vertex table.
    pub first_vertex: u32,
    pub vertex_count: u16,
    /// One of [`line_kind`].
    pub kind: u16,
    /// The movable group that owns this line. Group 0 never moves, so its
    /// points are already in world space; the rest are in the group's space.
    pub yakumono: u16,
    /// The line's id in the original flat array, which is what the game's
    /// `stand_line_id` refers to.
    pub id: u16,
}

impl LineDesc {
    pub const SIZE: usize = 12;
}

/// A point on a collision polyline.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CollisionVertex {
    pub x: i16,
    pub y: i16,
    /// Upper byte surface flags (drop-through, cliff), lower byte the material
    /// that sets friction.
    pub flags: u16,
    /// Original vertex-data index, shared by connected polyline endpoints.
    /// Occupies the former padding field; vertex stride remains eight bytes.
    pub vertex_id: u16,
}

impl CollisionVertex {
    /// 8, not 6: the N64 struct is 6 bytes, but a power of two turns indexing
    /// into a shift and keeps every entry within one cache line.
    pub const SIZE: usize = 8;
}

/// A point of interest on a stage: `MPMapObjKind` 0..=3 are the four players'
/// start positions, 4 is where items drop.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MapPoint {
    pub kind: u16,
    pub x: i16,
    pub y: i16,
    pub _pad: u16,
}

impl MapPoint {
    pub const SIZE: usize = 8;
}

/// One character's constants, extracted from its `FTAttributes`.
///
/// The full struct (`ssb_rom::fighter::FighterAttributes`) is carried across
/// verbatim rather than pared down to the fields physics reads today: the
/// camera, shadow and shield numbers are already correct in the ROM, and
/// storing them now costs 5 KB for the whole roster and saves a format bump
/// when those subsystems land.
///
/// 192 bytes exactly — 48 words, so the table stays 16-byte aligned and a
/// fighter's constants land in a whole number of cache lines.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FighterDesc {
    /// `FTKind` ordinal. The table is dense and in this order, so it can be
    /// indexed directly, but the field is stored so a reader can assert it.
    pub kind: u32,
    /// Archive file the attributes came from, and where in it. Kept for the
    /// same reason meshes keep theirs: so a wrong number can be traced back to
    /// the bytes it was read from.
    pub source_file: u32,
    pub source_offset: u32,
    pub jumps_max: i32,
    pub is_metallic: u32,
    pub size: f32,
    pub walkslow_anim_length: f32,
    pub walkmiddle_anim_length: f32,
    pub walkfast_anim_length: f32,
    pub throw_walkslow_anim_length: f32,
    pub throw_walkmiddle_anim_length: f32,
    pub throw_walkfast_anim_length: f32,
    pub rebound_anim_length: f32,
    pub walk_speed_mul: f32,
    pub traction: f32,
    pub dash_speed: f32,
    pub dash_decel: f32,
    pub run_speed: f32,
    pub kneebend_anim_length: f32,
    pub jump_vel_x: f32,
    pub jump_height_mul: f32,
    pub jump_height_base: f32,
    pub jumpaerial_vel_x: f32,
    pub jumpaerial_height: f32,
    pub air_accel: f32,
    pub air_speed_max_x: f32,
    pub air_friction: f32,
    pub gravity: f32,
    pub tvel_base: f32,
    pub tvel_fast: f32,
    pub weight: f32,
    pub attack1_followup_frames: f32,
    pub dash_to_run: f32,
    pub shield_size: f32,
    pub shield_break_vel_y: f32,
    pub shadow_size: f32,
    pub jostle_width: f32,
    pub jostle_x: f32,
    pub cam_offset_y: f32,
    pub closeup_camera_zoom: f32,
    pub camera_zoom: f32,
    pub camera_zoom_base: f32,
    /// The collision diamond: `(0, top)`, `(±width, center)`, `(0, bottom)`.
    pub coll_top: f32,
    pub coll_center: f32,
    pub coll_bottom: f32,
    pub coll_width: f32,
    pub cliffcatch_width: f32,
    pub cliffcatch_height: f32,
    /// How long the statuses that end when their animation runs out last, in
    /// frames at playback speed 1.0. Unlike everything above these do not come
    /// from `FTAttributes` at all — they are the lengths of the figatree
    /// scripts themselves, read by [`crate::anim`].
    pub dash_anim_length: f32,
    pub turn_anim_length: f32,
    pub runbrake_anim_length: f32,
    pub squat_anim_length: f32,
    pub squatrv_anim_length: f32,
    pub landing_anim_length: f32,
    pub pass_anim_length: f32,
    /// Bit per cliff recovery kind (Climb/Attack/Escape, Quick then Slow).
    pub cliff_air_mask: u32,
}

/// `FTAttributes::shade_color[3]` then `fog_color`, RGBA, words 56-59 of a
/// [`FighterDesc`] record. The fog colour of `shade` n is `shade_color`
/// entry n - 1 (`ftDisplayMainDecideFogColor`); `fog_color`'s red scales a
/// colour animation's fog alpha (`ftDisplayMainCalcFogColor`).
pub type FighterShade = [[u8; 4]; 4];

/// Float fields carried per fighter: 43 from `FTAttributes` plus the seven
/// figatree animation lengths.
const SCALARS: usize = 50;

impl FighterDesc {
    /// 60 words: 5 integers, then the 50 floats [`fighter_scalars`] lists,
    /// then the cliff kinetics mask in the former padding word, then the
    /// [`FighterShade`] colours as RGBA bytes; stride stays 16-byte aligned.
    /// The colours stay out of the struct: [`Pack::fighter_shade`] reads
    /// them alone, so a fighter draw does not hold the whole record.
    ///
    /// The floats are the 43 scalars of the original `FTAttributes` head
    /// (`jumps_max` and `is_metallic` moved up into the integer group so no
    /// consumer has to bit-cast) followed by the seven figatree lengths.
    pub const SIZE: usize = 240;
}

/// The float fields of a [`FighterDesc`], in the order they are stored.
///
/// Writer and reader both go through this, so a field added in one place
/// cannot silently disagree with the other.
fn fighter_scalars(d: &FighterDesc) -> [f32; SCALARS] {
    [
        d.size,
        d.walkslow_anim_length,
        d.walkmiddle_anim_length,
        d.walkfast_anim_length,
        d.throw_walkslow_anim_length,
        d.throw_walkmiddle_anim_length,
        d.throw_walkfast_anim_length,
        d.rebound_anim_length,
        d.walk_speed_mul,
        d.traction,
        d.dash_speed,
        d.dash_decel,
        d.run_speed,
        d.kneebend_anim_length,
        d.jump_vel_x,
        d.jump_height_mul,
        d.jump_height_base,
        d.jumpaerial_vel_x,
        d.jumpaerial_height,
        d.air_accel,
        d.air_speed_max_x,
        d.air_friction,
        d.gravity,
        d.tvel_base,
        d.tvel_fast,
        d.weight,
        d.attack1_followup_frames,
        d.dash_to_run,
        d.shield_size,
        d.shield_break_vel_y,
        d.shadow_size,
        d.jostle_width,
        d.jostle_x,
        d.cam_offset_y,
        d.closeup_camera_zoom,
        d.camera_zoom,
        d.camera_zoom_base,
        d.coll_top,
        d.coll_center,
        d.coll_bottom,
        d.coll_width,
        d.cliffcatch_width,
        d.cliffcatch_height,
        d.dash_anim_length,
        d.turn_anim_length,
        d.runbrake_anim_length,
        d.squat_anim_length,
        d.squatrv_anim_length,
        d.landing_anim_length,
        d.pass_anim_length,
    ]
}

/// Rebuilds a [`FighterDesc`] from the integer head and [`fighter_scalars`].
fn fighter_from_parts(
    kind: u32,
    source_file: u32,
    source_offset: u32,
    jumps_max: i32,
    is_metallic: u32,
    cliff_air_mask: u32,
    s: [f32; SCALARS],
) -> FighterDesc {
    FighterDesc {
        kind,
        source_file,
        source_offset,
        jumps_max,
        is_metallic,
        cliff_air_mask,
        size: s[0],
        walkslow_anim_length: s[1],
        walkmiddle_anim_length: s[2],
        walkfast_anim_length: s[3],
        throw_walkslow_anim_length: s[4],
        throw_walkmiddle_anim_length: s[5],
        throw_walkfast_anim_length: s[6],
        rebound_anim_length: s[7],
        walk_speed_mul: s[8],
        traction: s[9],
        dash_speed: s[10],
        dash_decel: s[11],
        run_speed: s[12],
        kneebend_anim_length: s[13],
        jump_vel_x: s[14],
        jump_height_mul: s[15],
        jump_height_base: s[16],
        jumpaerial_vel_x: s[17],
        jumpaerial_height: s[18],
        air_accel: s[19],
        air_speed_max_x: s[20],
        air_friction: s[21],
        gravity: s[22],
        tvel_base: s[23],
        tvel_fast: s[24],
        weight: s[25],
        attack1_followup_frames: s[26],
        dash_to_run: s[27],
        shield_size: s[28],
        shield_break_vel_y: s[29],
        shadow_size: s[30],
        jostle_width: s[31],
        jostle_x: s[32],
        cam_offset_y: s[33],
        closeup_camera_zoom: s[34],
        camera_zoom: s[35],
        camera_zoom_base: s[36],
        coll_top: s[37],
        coll_center: s[38],
        coll_bottom: s[39],
        coll_width: s[40],
        cliffcatch_width: s[41],
        cliffcatch_height: s[42],
        dash_anim_length: s[43],
        turn_anim_length: s[44],
        runbrake_anim_length: s[45],
        squat_anim_length: s[46],
        squatrv_anim_length: s[47],
        landing_anim_length: s[48],
        pass_anim_length: s[49],
    }
}

/// Divisor the GE applies to `GU_VERTEX_16BIT` positions.
///
/// Vertex positions arrive as `i16` and the hardware normalises them by 32768
/// (RE-020). A node's translation is in raw N64 world units — up to 23364 —
/// so it has to be divided by the same factor or the hierarchy would be
/// assembled 32768x too large relative to the geometry inside it.
pub const MODEL_SCALE: f32 = 32768.0;

/// Direction the baked key light comes from, normalised.
///
/// This project bakes shading into vertex colour at pack time rather than
/// lighting at draw time on the PSP, so it cannot vary the light per stage
/// the way `ftDisplayLightsDrawReflect`
/// (`refs/ssb-decomp-re/src/ft/ftdisplaylights.c`) does on real hardware.
/// RE-164 now preserves the stage angles and normals needed to replace this
/// fallback at runtime; it remains active only until the lit/literal primitive
/// split is source-verified. What this constant can do meanwhile is be the
/// right single direction rather than an arbitrary one: RE-065 read every
/// stage's real `MPGroundData.light_angle`
/// (`crates/ssb-rom/src/stage.rs`) and found **33 of 41 stages (80%) use
/// exactly `(20.0, 45.0)` degrees** — the game's actual default key light,
/// not a guess. This is that angle's direction, replacing an arbitrary
/// `(2, 4, 3)` placeholder that happened to measure only 9.9 degrees away
/// from it. The remaining 8 stages (Brinstar, Sector Z, Hyrule, Final
/// Destination, Metal Mario's stage, and others) use their own angle, up to
/// 111 degrees away from this one — a measured temporary deviation while
/// runtime lighting is completed (RE-065/RE-164).
// The y component is sin(45 deg), which coincides with 1/sqrt(2) -- that is
// the actual measured direction, not a stand-in for the named constant.
#[allow(clippy::approx_constant)]
const LIGHT_DIR: [f32; 3] = [0.2419, 0.7071, 0.6645]; // (20, 45) degrees, RE-065

/// Floor brightness, so surfaces facing away are shaded rather than black.
const AMBIENT: f32 = 0.35;

/// Converts an N64 lit vertex's packed normal into a shaded colour.
///
/// When `G_LIGHTING` is set, the four bytes the RDP would read as colour are
/// actually `signed char n[3]` plus an unsigned alpha (`Vtx_tn` in `gbi.h`).
/// Drawing them as a colour directly is what produced the saturated red/blue
/// noise in the first on-device render.
///
/// The dot product needs no square root: N64 normals are already unit length
/// scaled to `i8`, and the light direction is normalised above.
fn shade_normal(raw: [u8; 4]) -> [u8; 4] {
    let n = [
        raw[0] as i8 as f32 / 127.0,
        raw[1] as i8 as f32 / 127.0,
        raw[2] as i8 as f32 / 127.0,
    ];
    let ndotl = n[0] * LIGHT_DIR[0] + n[1] * LIGHT_DIR[1] + n[2] * LIGHT_DIR[2];
    let diffuse = if ndotl > 0.0 { ndotl } else { 0.0 };
    let i = AMBIENT + (1.0 - AMBIENT) * diffuse;
    let v = (i * 255.0) as u8;
    [v, v, v, raw[3]]
}

/// Whether a vertex's colour field actually holds a unit normal.
///
/// N64 normals are `i8` components of a unit vector, so `x² + y² + z²` lands
/// near `127² = 16129`. Arbitrary colours have no reason to.
///
/// A census predicate only. RE-021 used it to decide lighting where the
/// stream never stated `G_LIGHTING`; RE-424 replaced that with the scene's
/// state (`mesh::InitialMaterial::SCENE`), measured on N64 RDRAM traces, so
/// no packed vertex is lit or unlit because of its bytes' shape.
pub fn looks_like_unit_normal(c: [u8; 4]) -> bool {
    let x = c[0] as i8 as i32;
    let y = c[1] as i8 as i32;
    let z = c[2] as i8 as i32;
    let m = x * x + y * y + z * z;
    // Generous band around 127²: N64 normals are quantised and not exactly unit.
    (11_000..=21_000).contains(&m)
}

/// Rounds `v` up to the next multiple of [`ALIGN`].
pub fn align_up(v: usize) -> usize {
    v.div_ceil(ALIGN) * ALIGN
}

// ---------------------------------------------------------------------------
// Writer
// ---------------------------------------------------------------------------

/// One archive file's bytes in the blob (RE-475): the descriptors whose
/// `source_file` is `file` read only `blob_start..blob_start + len`, and
/// loading it loads `deps` too (`lbRelocLoadFilesExtern`). Sorted by
/// `file`; the ranges ascend in the same order, after the shared region.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FileDesc {
    pub file: u32,
    pub blob_start: u32,
    pub len: u32,
    /// First entry in the dependency list, and how many follow.
    pub first_dep: u32,
    pub dep_count: u32,
}

impl FileDesc {
    pub const SIZE: usize = 20;
}

/// The blob regrouped by archive file (`PackWriter::relayout`): where each
/// chunk goes, not its bytes; `finish_to` streams them in this order.
struct Layout {
    /// `(chunk index, new blob offset)`, in ascending new offset.
    placed: Vec<(u32, u32)>,
    blob_len: usize,
    shared_len: u32,
    files: Vec<FileDesc>,
    deps: Vec<u16>,
}

/// Where [`PackWriter::finish_to`] writes the pack: append-only, in order.
pub trait PackSink {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError>;
}

/// A [`PackSink`] that failed (a file sink's I/O error).
pub type SinkError = alloc::boxed::Box<dyn core::error::Error + Send + Sync>;

impl PackSink for Vec<u8> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

/// A [`PackSink`] over any `std::io::Write` (a `BufWriter<File>`).
#[cfg(feature = "std")]
pub struct IoSink<W: std::io::Write>(pub W);

#[cfg(feature = "std")]
impl<W: std::io::Write> PackSink for IoSink<W> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        Ok(self.0.write_all(bytes)?)
    }
}

/// A [`PackSink`] and how many bytes went into it.
struct Out<'a> {
    sink: &'a mut dyn PackSink,
    pos: usize,
}

impl Out<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        self.pos += bytes.len();
        self.sink.write(bytes)
    }

    /// Zeros up to `at`.
    fn pad_to(&mut self, at: usize) -> Result<(), SinkError> {
        const ZEROS: [u8; 4096] = [0; 4096];
        assert!(at >= self.pos, "pack write at {} is past {at}", self.pos);
        while self.pos < at {
            let n = (at - self.pos).min(ZEROS.len());
            self.write(&ZEROS[..n])?;
        }
        Ok(())
    }
}

impl PackSink for Out<'_> {
    fn write(&mut self, bytes: &[u8]) -> Result<(), SinkError> {
        Out::write(self, bytes)
    }
}

/// The header and tables' small writes, buffered onto an [`Out`]: the
/// tables are never whole in memory.
struct TableOut<'o, 's> {
    out: &'o mut Out<'s>,
    buf: Vec<u8>,
    err: Option<SinkError>,
}

impl<'o, 's> TableOut<'o, 's> {
    const FLUSH: usize = 64 * 1024;

    fn new(out: &'o mut Out<'s>) -> Self {
        Self {
            out,
            buf: Vec::with_capacity(Self::FLUSH + 256),
            err: None,
        }
    }

    fn flush(&mut self) {
        if self.err.is_none() {
            if let Err(e) = self.out.write(&self.buf) {
                self.err = Some(e);
            }
        }
        self.buf.clear();
    }

    fn extend_from_slice(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
        if self.buf.len() >= Self::FLUSH {
            self.flush();
        }
    }

    fn push(&mut self, byte: u8) {
        self.extend_from_slice(&[byte]);
    }

    /// Zeros up to absolute pack offset `at` (never shrinks).
    fn resize(&mut self, at: usize, zero: u8) {
        self.flush();
        if self.err.is_none() {
            if let Err(e) = self.out.pad_to(at) {
                self.err = Some(e);
            }
        }
        debug_assert_eq!(zero, 0);
    }

    fn finish(mut self) -> Result<(), SinkError> {
        self.flush();
        self.err.map_or(Ok(()), Err)
    }
}

/// Builds a pack file.
#[derive(Default)]
pub struct PackWriter {
    meshes: Vec<MeshDesc>,
    prims: Vec<PrimDesc>,
    textures: Vec<TextureDesc>,
    objects: Vec<ObjectDesc>,
    nodes: Vec<NodeDesc>,
    anims: Vec<AnimDesc>,
    anim_joints: Vec<AnimJoint>,
    /// Animation files already in the blob, by archive file id. Kirby and
    /// Jigglypuff share three of theirs outright, and every polygon variant
    /// shares all seven with the character it copies. One file can hold
    /// several distinct blobs: a weapon packs only its script window of a
    /// file a manager effect packs whole (RE-543), so a blob is shared only
    /// when its bytes are identical.
    anim_files: alloc::collections::BTreeMap<u32, Vec<(u32, u32)>>,
    stages: Vec<StageDesc>,
    lines: Vec<LineDesc>,
    coll_vertices: Vec<CollisionVertex>,
    points: Vec<MapPoint>,
    fighters: Vec<FighterDesc>,
    /// Each of [`Self::fighters`]' colours, written after its record.
    fighter_shades: Vec<FighterShade>,
    mat_anims: Vec<MatAnimDesc>,
    mat_anim_palettes: Vec<MatAnimPalette>,
    /// Each [`MatAnimDesc`]'s script as an offset in its source file, until
    /// [`Self::place_mat_anim_file`] moves `script` into the window.
    mat_anim_sources: Vec<u32>,
    /// Per source file, the scripts its window must hold and its restart
    /// rows ([`MatAnimWindow`]).
    mat_anim_windows: alloc::collections::BTreeMap<u32, MatAnimWindow>,
    costume_overrides: Vec<CostumeOverride>,
    particle_banks: Vec<ParticleBankDesc>,
    particle_scripts: Vec<ParticleScriptDesc>,
    particle_textures: Vec<ParticleTextureDesc>,
    lod_blends: Vec<LodBlendDesc>,
    sprites: Vec<SpriteDesc>,
    texture_parts: Vec<TexturePartDesc>,
    fighter_models: Vec<FighterModelDesc>,
    /// Compressed in RAM (RE-588): the on-device build cannot hold it raw.
    blob: crate::blob_store::BlobStore,
    /// Every [`Self::push_blob`] range, in push order, with whose bytes
    /// they are (RE-475): `finish` groups the blob by archive file.
    chunks: Vec<Chunk>,
    /// Each archive file's extern file IDs (`lbRelocGetExternBytesNum`'s
    /// list), for the runtime's dependency closure (RE-475).
    file_deps: alloc::collections::BTreeMap<u32, Vec<u16>>,
    /// Synthetic `source_file` keys and the archive file whose bytes they
    /// join (`set_owner`).
    owner_alias: alloc::collections::BTreeMap<u32, u32>,
    /// The audio section ([`crate::audio::build_section`]), written after
    /// the blob.
    audio: Vec<u8>,
    /// The `TABLES` section (`ssb_tablegen::tables_section`), written after
    /// the audio section; borrowed when the build installed it (RE-588:
    /// one copy).
    tables: alloc::borrow::Cow<'static, [u8]>,
    /// [`Self::set_audio_later`]'s length.
    late_audio: Option<usize>,
}

/// One source file's material-animation window while the pack is built:
/// every script a joint can start on, and the `mobj_script` rows.
#[derive(Debug, Default)]
struct MatAnimWindow {
    roots: alloc::collections::BTreeSet<u32>,
    /// `(table, subs, node, sub)` to the script, as [`MatAnimRestart`].
    restarts: alloc::collections::BTreeMap<(u32, u32, u32, u32), u32>,
    /// Whether [`PackWriter::place_mat_anim_file`] has packed it.
    placed: bool,
}

/// Whose bytes a blob range holds (RE-475).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChunkOwner {
    /// The archive file's own data: a mesh, a figatree or material file.
    File(u32),
    /// A texture's texels or CLUT: the file of whatever references it,
    /// settled in `finish`.
    Texture(u32),
    /// Resident in every scene (the particle banks).
    Shared,
}

#[derive(Debug, Clone, Copy)]
struct Chunk {
    offset: u32,
    len: u32,
    owner: ChunkOwner,
}

impl PackWriter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the audio section `finish` appends after the blob (D-049).
    pub fn set_audio(&mut self, section: Vec<u8>) {
        self.audio = section;
        self.late_audio = None;
    }

    /// Declares an audio section of `len` bytes that `finish_to`'s
    /// `make_audio` writes after the blob (RE-588: the section is streamed,
    /// never in memory with the blob).
    pub fn set_audio_later(&mut self, len: usize) {
        self.audio = Vec::new();
        self.late_audio = Some(len);
    }

    /// Sets the `TABLES` section `finish` appends after the audio section
    /// (D-048, `ssb-tables`).
    pub fn set_tables(&mut self, section: impl Into<alloc::borrow::Cow<'static, [u8]>>) {
        self.tables = section.into();
    }

    /// Spills the blob's full pages to `spill` (the on-device build,
    /// RE-588): set before anything is added.
    pub fn set_blob_spill(&mut self, spill: alloc::boxed::Box<dyn crate::blob_store::BlobSpill>) {
        assert!(self.chunks.is_empty(), "blob spill set after a push");
        self.blob = crate::blob_store::BlobStore::with_spill(spill);
    }

    /// The blob spill's traffic so far.
    pub fn spill_stats(&self) -> crate::blob_store::SpillStats {
        self.blob.spill_stats()
    }

    /// Appends bytes to the blob, aligned, returning their offset.
    fn push_blob(&mut self, bytes: &[u8], owner: ChunkOwner) -> u32 {
        let at = self.blob.push(bytes);
        self.chunks.push(Chunk {
            offset: at,
            len: bytes.len() as u32,
            owner,
        });
        at
    }

    /// Records archive file `file`'s extern file IDs (RE-475): loading it
    /// loads them, as `lbRelocLoadFilesExtern` does.
    pub fn set_file_deps(&mut self, file: u32, deps: &[u16]) {
        if !deps.is_empty() {
            self.file_deps.insert(file, deps.to_vec());
        }
    }

    /// Adds a texture, returning its index. `clamp_s`/`clamp_t` are
    /// `mesh::TextureRef::clamp_s`/`clamp_t` (RE-102): whether the device
    /// must sample this axis with `Clamp` rather than the default `Repeat`.
    pub fn add_texture(
        &mut self,
        tex: &crate::psp_texture::PspTexture,
        clamp_s: bool,
        clamp_t: bool,
    ) -> u32 {
        let palettized = crate::psp_texture::palettize_lossless(tex);
        let tex = palettized.as_ref().unwrap_or(tex);
        let owner = ChunkOwner::Texture(self.textures.len() as u32);
        let data_offset = self.push_blob(&tex.data, owner);
        let palette_bytes: Vec<u8> = tex.palette.iter().flat_map(|c| c.to_le_bytes()).collect();
        let palette_offset = if palette_bytes.is_empty() {
            0
        } else {
            self.push_blob(&palette_bytes, owner)
        };
        let wrap = (clamp_s as u8 * TextureDesc::CLAMP_S) | (clamp_t as u8 * TextureDesc::CLAMP_T);

        self.textures.push(TextureDesc {
            width: tex.width as u16,
            height: tex.height as u16,
            stride: tex.stride as u16,
            psm: tex.format as u8,
            swizzled: tex.swizzled as u8,
            data_offset,
            data_len: tex.data.len() as u32,
            palette_offset,
            palette_len: tex.palette.len() as u32,
            levels: tex.levels.max(1),
            mat_anim: TextureDesc::NO_ANIM,
            role: TextureDesc::ROLE_NORMAL,
            wrap,
            tile: 0,
            tile_mirror: 0,
            tile_period: [0; 2],
            tile_source_width: 0,
            texels: palettized.is_some() as u8 * TextureDesc::TEXELS_PALETTIZED,
            source_digest: 0,
        });
        (self.textures.len() - 1) as u32
    }

    /// Records the render tile texture `i` was converted through (RE-327).
    pub fn set_texture_tile(&mut self, i: u32, t: &crate::mesh::TextureRef) {
        let d = &mut self.textures[i as usize];
        d.tile = TextureDesc::TILE_KNOWN | (t.format as u8) << 2 | t.size as u8;
        d.tile_mirror = (t.mirror_s as u8 * TextureDesc::TILE_MIRROR_S)
            | (t.mirror_t as u8 * TextureDesc::TILE_MIRROR_T);
        d.tile_period = [t.width, t.height];
        d.tile_source_width = t.source_width;
    }

    /// Records the source tile bytes texture `i` was converted from and
    /// whether its level 0 is their filter compensation (RE-336).
    pub fn set_texture_source(&mut self, i: u32, source: &[u8], compensated: bool) {
        let d = &mut self.textures[i as usize];
        d.source_digest = source_digest(source);
        d.texels = (d.texels & !TextureDesc::TEXELS_COMPENSATED)
            | (compensated as u8 * TextureDesc::TEXELS_COMPENSATED);
    }

    /// Adds the source fighter-shadow texture with a stable semantic role.
    pub fn add_fighter_shadow_texture(&mut self, tex: &crate::psp_texture::PspTexture) -> u32 {
        let index = self.add_texture(tex, false, false);
        self.textures[index as usize].role = TextureDesc::ROLE_FIGHTER_SHADOW;
        index
    }

    /// Adds a "framebuffer capture" texture entry: no baked bytes at all,
    /// the transition photo the PSP device fills from the screen when a
    /// wipe starts (RE-099, RE-464, `mobj::LB_TRANSITION_SEGMENT`):
    /// `mobj::LB_TRANSITION_PHOTO`'s 300 x 220 in RGB565.
    pub fn add_framebuffer_texture(&mut self, width: u16, height: u16) -> u32 {
        self.textures.push(TextureDesc {
            width,
            height,
            // Matches every other `TextureDesc`'s convention: `stride` is
            // `sceGuTexImage`'s `bufferwidth`; `width` gives the declared
            // size.
            stride: width.next_power_of_two(),
            psm: crate::psp_texture::Psm::Psm5650 as u8,
            swizzled: 0,
            data_offset: 0,
            data_len: 0,
            palette_offset: 0,
            palette_len: 0,
            levels: 1,
            mat_anim: TextureDesc::NO_ANIM,
            role: TextureDesc::ROLE_FRAMEBUFFER,
            // The vertices address the whole photo (RE-464); the device
            // clamps it (`meshdraw::bind_texture`).
            wrap: TextureDesc::CLAMP_S | TextureDesc::CLAMP_T,
            tile: 0,
            tile_mirror: 0,
            tile_period: [0; 2],
            tile_source_width: 0,
            texels: 0,
            source_digest: 0,
        });
        (self.textures.len() - 1) as u32
    }

    /// Adds one decoded LBParticle bank and its already-converted frame textures.
    pub fn add_particle_bank(
        &mut self,
        scripts: &[crate::particle::Script<'_>],
        textures: &[crate::particle::Texture<'_>],
        frames: &[Vec<crate::psp_texture::PspTexture>],
    ) -> u32 {
        assert_eq!(textures.len(), frames.len());
        let first_script = self.particle_scripts.len() as u32;
        let first_texture = self.particle_textures.len() as u32;

        for script in scripts {
            let bytecode_offset = self.push_blob(script.bytecode, ChunkOwner::Shared);
            self.particle_scripts.push(ParticleScriptDesc {
                kind: script.kind,
                texture_id: script.texture_id,
                generator_lifetime: script.generator_lifetime,
                particle_lifetime: script.particle_lifetime,
                flags: script.flags,
                gravity: script.gravity,
                friction: script.friction,
                velocity: script.velocity,
                unknown_20: script.unknown_20,
                unknown_24: script.unknown_24,
                update_rate: script.update_rate,
                size: script.size,
                bytecode_offset,
                bytecode_len: script.bytecode.len() as u32,
            });
        }
        for (texture, texture_frames) in textures.iter().zip(frames) {
            assert_eq!(texture.images.len(), texture_frames.len());
            let first_frame = if texture_frames.is_empty() {
                ParticleTextureDesc::NO_FRAME
            } else {
                self.textures.len() as u32
            };
            for frame in texture_frames {
                self.add_texture(frame, false, false);
            }
            self.particle_textures.push(ParticleTextureDesc {
                first_frame,
                frame_count: texture_frames.len() as u32,
                width: texture.width as u16,
                height: texture.height as u16,
                flags: texture.flags,
            });
        }

        self.particle_banks.push(ParticleBankDesc {
            first_script,
            script_count: scripts.len() as u32,
            first_texture,
            texture_count: textures.len() as u32,
        });
        (self.particle_banks.len() - 1) as u32
    }

    /// Adds one animated palette table: the driving script plus every
    /// palette variant it can cycle to (RE-089/RE-090). Returns the index a
    /// [`PackWriter::set_texture_mat_anim`] call should give the texture
    /// this animates.
    ///
    /// `script` is an offset in archive file `source_file`. The desc names
    /// no bytes until [`Self::place_mat_anim_file`] packs that file's
    /// script window and rebases `script` into it (`VERSION` 149).
    // This mirrors the serialized material-animation record. Grouping the
    // fields just to satisfy a lint would make the pack writer's callers less
    // explicit without changing the on-disk representation.
    #[allow(clippy::too_many_arguments)]
    pub fn add_mat_anim(
        &mut self,
        source_file: u32,
        script: u32,
        source_offset: u32,
        palettes: &[Vec<u32>],
        textures: &[u32],
        base_tracks: [u32; 10],
        uv_mode: u8,
        uv_tile_params: [u16; 3],
    ) -> u32 {
        self.add_mat_anim_root(source_file, script);
        self.mat_anim_sources.push(script);
        let (file_offset, file_len) = (0, 0);
        let first_palette = self.mat_anim_palettes.len() as u32;
        for p in palettes {
            let bytes: Vec<u8> = p.iter().flat_map(|c| c.to_le_bytes()).collect();
            let palette_offset = self.push_blob(&bytes, ChunkOwner::File(source_file));
            self.mat_anim_palettes.push(MatAnimPalette {
                palette_offset,
                palette_len: p.len() as u32,
            });
        }
        // `MAX_TEXTURES` is the measured maximum across every manager-effect
        // material stream this format has actually been built against
        // (RE-175). Truncating a script that reaches further would silently
        // ship a cycle missing frames rather than failing loudly, the same
        // "decline rather than guess" standard the ROM-side decoder already
        // holds itself to (`matanim::MatAnimError`) -- so a caller that ever
        // exceeds it must be fixed (grow `MAX_TEXTURES`), not swallowed
        // here.
        assert!(
            textures.len() <= MatAnimDesc::MAX_TEXTURES,
            "material animation (file {source_file}, script 0x{script:X}) reaches {} texture ids, more than the packed format's {} slots",
            textures.len(),
            MatAnimDesc::MAX_TEXTURES
        );
        let mut packed_textures = [TextureDesc::NO_ANIM; MatAnimDesc::MAX_TEXTURES];
        let texture_count = textures.len();
        packed_textures[..texture_count].copy_from_slice(textures);
        self.mat_anims.push(MatAnimDesc {
            file_offset,
            file_len,
            script,
            first_palette,
            palette_count: palettes.len() as u32,
            source_file,
            source_offset,
            texture_count: texture_count as u32,
            textures: packed_textures,
            base_tracks,
            uv_mode: u32::from(uv_mode),
            uv_tile_params: uv_tile_params.map(u32::from),
            uv_half: [0; 3],
        });
        (self.mat_anims.len() - 1) as u32
    }

    /// Adds a script of `source_file` that a run-time restart can start a
    /// joint on (`EffectMaterialAnimator::restart`): its window keeps it
    /// and [`Pack::mat_anim_script`] translates it.
    pub fn add_mat_anim_root(&mut self, source_file: u32, script: u32) {
        let w = self.mat_anim_windows.entry(source_file).or_default();
        assert!(
            !w.placed,
            "material-animation file {source_file} gains script 0x{script:X} after its window was packed"
        );
        w.roots.insert(script);
    }

    /// Records one `mobj_script(file, table, subs, node, sub)` result of
    /// `source_file` ([`MatAnimRestart`]) and keeps its script in the
    /// window.
    pub fn add_mat_anim_restart(&mut self, source_file: u32, restart: MatAnimRestart) {
        self.add_mat_anim_root(source_file, restart.script);
        let w = self.mat_anim_windows.entry(source_file).or_default();
        let key = (restart.table, restart.subs, restart.node, restart.sub);
        let old = w.restarts.insert(key, restart.script);
        assert!(
            old.is_none_or(|o| o == restart.script),
            "material-animation file {source_file}: restart {key:X?} resolves two ways"
        );
    }

    /// The run time's restart queries for `object`'s animated `MObj`s
    /// (`lbCommonAddTreeDObjsAnimAll` on a ground or boss effect): per node
    /// `n` and per primitive with a [`MatAnimDesc`], `(desc's source file,
    /// n, desc's source_offset)`, which [`Pack::mat_anim_restart`] looks up
    /// as `(table, subs, n, sub)`. The caller resolves each with
    /// `mobj_script` and adds it with [`Self::add_mat_anim_restart`].
    pub fn object_mat_anim_subs(&self, object: &ObjectDesc) -> Vec<(u32, u32, u32)> {
        let mut out = Vec::new();
        for n in 0..object.node_count {
            let Some(mesh) = self
                .nodes
                .get((object.first_node + n) as usize)
                .and_then(|node| self.meshes.get(node.mesh as usize))
            else {
                continue;
            };
            for j in 0..mesh.prim_count {
                if let Some(desc) = self
                    .prims
                    .get((mesh.first_prim + j) as usize)
                    .and_then(|prim| self.mat_anims.get(prim.mat_anim as usize))
                {
                    out.push((desc.source_file, n, desc.source_offset));
                }
            }
        }
        out
    }

    /// Source files with material-animation scripts whose window
    /// [`Self::place_mat_anim_file`] has not packed yet, ascending.
    pub fn unplaced_mat_anim_files(&self) -> Vec<u32> {
        self.mat_anim_windows
            .iter()
            .filter(|(_, w)| !w.placed)
            .map(|(&f, _)| f)
            .collect()
    }

    /// Packs `source_file`'s script window (`bytes` is the whole archive
    /// file): the [`MatAnimWindowHeader`] tables, then every word its
    /// scripts reach ([`crate::matanim::script_window`]), and points each
    /// of its descs at it.
    pub fn place_mat_anim_file(
        &mut self,
        source_file: u32,
        bytes: &[u8],
    ) -> Result<(), crate::matanim::WindowError> {
        let w = self
            .mat_anim_windows
            .get_mut(&source_file)
            .expect("a file with material-animation scripts");
        assert!(
            !w.placed,
            "material-animation file {source_file} packed twice"
        );
        let base = (MatAnimWindowHeader::SIZE
            + w.roots.len() * MatAnimWindowHeader::ROOT_SIZE
            + w.restarts.len() * MatAnimRestart::SIZE) as u32;
        let window = crate::matanim::script_window(bytes, w.roots.iter().copied(), base)?;
        let mut out = Vec::with_capacity(base as usize + window.bytes.len());
        out.extend_from_slice(&(w.roots.len() as u32).to_le_bytes());
        out.extend_from_slice(&(w.restarts.len() as u32).to_le_bytes());
        for &root in &w.roots {
            let packed = window.translate(root).expect("a root is reached");
            out.extend_from_slice(&root.to_le_bytes());
            out.extend_from_slice(&packed.to_le_bytes());
        }
        for (&(table, subs, node, sub), &script) in &w.restarts {
            for v in [table, subs, node, sub, script] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&window.bytes);
        w.placed = true;
        let file_offset = self.push_blob(&out, ChunkOwner::File(source_file));
        for (a, &script) in self.mat_anims.iter_mut().zip(&self.mat_anim_sources) {
            if a.source_file == source_file {
                a.file_offset = file_offset;
                a.file_len = out.len() as u32;
                a.script = window.translate(script).expect("a root is reached");
            }
        }
        Ok(())
    }

    /// Sets [`MatAnimDesc::uv_half`] on an entry added via
    /// [`PackWriter::add_mat_anim`].
    pub fn set_mat_anim_uv_half(&mut self, mat_anim: u32, uv_half: [u32; 3]) {
        self.mat_anims[mat_anim as usize].uv_half = uv_half;
    }

    /// Points an already-added texture at an animated palette table added
    /// via [`PackWriter::add_mat_anim`].
    pub fn set_texture_mat_anim(&mut self, texture: u32, mat_anim: u32) {
        if let Some(t) = self.textures.get_mut(texture as usize) {
            t.mat_anim = mat_anim;
        }
    }

    /// Adds a converted mesh. `texture_for` maps a primitive index to a texture
    /// index already added via [`PackWriter::add_texture`]. `mat_anim_for`
    /// does the same for a primitive's own material animation (untextured
    /// effect colour/UV scripts, added via [`PackWriter::add_mat_anim`]) --
    /// independent of `texture_for` since a primitive can animate without a
    /// texture at all.
    pub fn add_mesh(
        &mut self,
        mesh: &crate::mesh::Mesh,
        source_file: u32,
        source_offset: u32,
        texture_for: impl Fn(usize) -> Option<u32>,
        mat_anim_for: impl Fn(usize) -> Option<u32>,
    ) -> u32 {
        // Which vertices are shaded from a normal rather than drawn as a
        // literal colour. The IR keeps the raw bytes (it is deliberately
        // lossless); interpreting them is this lowering step's job.
        //
        // Decided per-vertex (RE-103), from each vertex's own `lit` (RE-241):
        // a fighter's mixed material -- decal highlights drawn as literal
        // colour alongside a lit body sharing the same vertex buffer --
        // routinely lands at a 20-80% split within one primitive, nowhere
        // near unanimous, so a primitive-level flag was always the wrong
        // grain. `MeshVertex::lit` is ground truth captured at `G_VTX` load
        // time, not `p.material.lit`'s triangle-time snapshot -- trusting the
        // primitive here would reintroduce exactly the timing bug RE-241
        // fixed in `push_vertex`, just one layer later (a display list that
        // toggles `G_LIGHTING` between loading a slot and drawing a triangle
        // that reuses it). A list that never mentions `G_LIGHTING` runs
        // under its object's seed, the scene state the N64 traces show
        // (RE-424); nothing is guessed from the bytes' shape.
        let lit: alloc::vec::Vec<bool> = mesh.vertices.iter().map(|v| v.lit).collect();

        // RE-106/RE-240: `MeshMaterial::prim_color` is not a literal colour
        // despite the name -- `material_now()` (mesh.rs) overwrites it with
        // `combiner_shade_scale`'s result whenever the combiner reads
        // `PRIMITIVE`/`ENVIRONMENT` in a `SHADE * constant` shape (RE-043).
        // For an *unlit* vertex `push_vertex` (mesh.rs) already folds this
        // scale into the vertex bytes directly (RE-240 gated that on
        // `!material.lit`, so this map only ever needs to cover the lit
        // case below); folding it in again here would multiply it in twice.
        // For a *lit* vertex the raw bytes are a normal, so this project has
        // no shade to scale until `shade_normal` computes one below -- the
        // device has no fixed-function stage to scale a colour by a
        // constant either, so, matching `flat_override`/`blend_override`
        // just below, folding it in here right after shading is the only
        // place left to do it. First primitive to touch a vertex wins,
        // mirroring `lit` just above -- a vertex shared across primitives
        // with different scales is already the rare case `merge_by_material`
        // keeps as separate primitives to begin with.
        let mut prim_scale: alloc::vec::Vec<Option<[u8; 4]>> =
            alloc::vec![None; mesh.vertices.len()];
        // RE-240: `texture_blend`/`flat_color` (RE-073/RE-079) read no shade
        // at all, so a lit vertex carrying one of these needs its resolved
        // colour substituted outright rather than scaled -- `push_vertex`
        // does exactly that for the unlit case, but is gated off `lit` for
        // the same reason `prim_scale` above is, so lit primitives need the
        // same substitution done here instead, after shading rather than in
        // place of the (still-needed-intact) normal.
        let mut flat_override: alloc::vec::Vec<Option<[u8; 4]>> =
            alloc::vec![None; mesh.vertices.len()];
        let mut blend_override: alloc::vec::Vec<Option<[u8; 4]>> =
            alloc::vec![None; mesh.vertices.len()];
        // RE-322: `AlphaBlend::Prim`'s vertex alpha is the primitive alpha
        // (`push_vertex`), which the colour substitutions below would reset.
        let mut prim_alpha: alloc::vec::Vec<Option<u8>> = alloc::vec![None; mesh.vertices.len()];
        for p in &mesh.primitives {
            if let Some(crate::mesh::AlphaBlend::Prim(alpha)) = p.material.alpha_blend {
                for &i in &p.indices {
                    if let Some(slot @ None) = prim_alpha.get_mut(i as usize) {
                        *slot = Some(alpha);
                    }
                }
            }
            if let Some(s) = p.material.prim_color {
                for &i in &p.indices {
                    if let Some(slot @ None) = prim_scale.get_mut(i as usize) {
                        *slot = Some(s);
                    }
                }
            }
            if let Some((base, _target)) = p.material.texture_blend {
                for &i in &p.indices {
                    if let Some(slot @ None) = blend_override.get_mut(i as usize) {
                        *slot = Some(base);
                    }
                }
            }
            if let Some(c) = p.material.flat_color {
                for &i in &p.indices {
                    if let Some(slot @ None) = flat_override.get_mut(i as usize) {
                        *slot = Some(c);
                    }
                }
            }
        }

        // Vertices, converted to the GE layout.
        let mut verts = Vec::with_capacity(mesh.vertices.len() * VERTEX_SIZE);
        for (i, v) in mesh.vertices.iter().enumerate() {
            // Unlit vertices arrive already fully resolved from
            // `push_vertex`; none of the three lit-only maps above are ever
            // populated from an unlit primitive, so applying them
            // unconditionally here would either be a no-op or, for
            // `prim_scale`, a second multiply on top of `push_vertex`'s own
            // (RE-240) -- gate all three on `lit[i]` explicitly rather than
            // relying on the maps happening to stay empty.
            let mut rgba = if lit[i] {
                let shaded = shade_normal(v.rgba);
                // Same priority order as `push_vertex`'s mutually exclusive
                // if/else-if chain: at most one of these is ever set for a
                // single primitive, so only cross-primitive vertex sharing
                // (already an accepted approximation, RE-103) can make more
                // than one candidate here non-`None` at once.
                if let Some(c) = flat_override[i] {
                    c
                } else if let Some(c) = blend_override[i] {
                    c
                } else if let Some(s) = prim_scale[i] {
                    [
                        ((shaded[0] as u32 * s[0] as u32) / 255) as u8,
                        ((shaded[1] as u32 * s[1] as u32) / 255) as u8,
                        ((shaded[2] as u32 * s[2] as u32) / 255) as u8,
                        shaded[3],
                    ]
                } else {
                    shaded
                }
            } else {
                v.rgba
            };
            if let (true, Some(alpha)) = (lit[i], prim_alpha[i]) {
                rgba[3] = alpha;
            }
            let packed = PackedVertex {
                u: v.uv[0],
                v: v.uv[1],
                color: crate::psp_texture::pack_abgr(rgba),
                nx: v.rgba[0] as i8,
                ny: v.rgba[1] as i8,
                nz: v.rgba[2] as i8,
                _normal_pad: 0,
                x: v.pos[0],
                y: v.pos[1],
                z: v.pos[2],
            };
            verts.extend_from_slice(&packed.u.to_le_bytes());
            verts.extend_from_slice(&packed.v.to_le_bytes());
            verts.extend_from_slice(&packed.color.to_le_bytes());
            verts.push(packed.nx as u8);
            verts.push(packed.ny as u8);
            verts.push(packed.nz as u8);
            verts.push(packed._normal_pad);
            verts.extend_from_slice(&packed.x.to_le_bytes());
            verts.extend_from_slice(&packed.y.to_le_bytes());
            verts.extend_from_slice(&packed.z.to_le_bytes());
            // Tail padding, so the stride matches `size_of::<PackedVertex>()`
            // and the GE's stride requirement.
            verts.extend_from_slice(&[0u8; 2]);
        }
        let vertex_offset = self.push_blob(&verts, ChunkOwner::File(source_file));
        let binding_offset = if mesh.vertices.iter().any(|v| v.binding.is_some()) {
            let mut bindings = Vec::with_capacity(mesh.vertices.len() * 8);
            for v in &mesh.vertices {
                let (node, pos) = v.binding.unwrap_or((u16::MAX, v.pos));
                bindings.extend_from_slice(&node.to_le_bytes());
                for c in pos {
                    bindings.extend_from_slice(&c.to_le_bytes());
                }
            }
            self.push_blob(&bindings, ChunkOwner::File(source_file))
        } else {
            u32::MAX
        };

        let first_prim = self.prims.len() as u32;
        for (i, p) in mesh.primitives.iter().enumerate() {
            let indices: Vec<u8> = p.indices.iter().flat_map(|i| i.to_le_bytes()).collect();
            let index_offset = self.push_blob(&indices, ChunkOwner::File(source_file));

            let m = &p.material;
            let mut f = 0u32;
            if m.cull_back {
                f |= flags::CULL_BACK;
            }
            if m.cull_front {
                f |= flags::CULL_FRONT;
            }
            if m.lit {
                f |= flags::LIT;
            }
            if m.smooth {
                f |= flags::SMOOTH;
            }
            match m.texture_gen {
                crate::mesh::TextureGen::None => {}
                crate::mesh::TextureGen::Regular => f |= flags::TEXTURE_GEN,
                crate::mesh::TextureGen::Linear => {
                    f |= flags::TEXTURE_GEN | flags::TEXTURE_GEN_LINEAR;
                }
            }
            if m.z_buffer {
                f |= flags::Z_BUFFER;
            }
            if m.depth_test {
                f |= flags::DEPTH_TEST;
            }
            if m.depth_write {
                f |= flags::DEPTH_WRITE;
            }
            match m.depth_mode {
                crate::mesh::ZMode::Opaque => {}
                crate::mesh::ZMode::Interpenetrating => f |= flags::DEPTH_MODE_BIT0,
                crate::mesh::ZMode::Translucent => f |= flags::DEPTH_MODE_BIT1,
                crate::mesh::ZMode::Decal => {
                    f |= flags::DEPTH_MODE_BIT0 | flags::DEPTH_MODE_BIT1;
                }
            }
            if m.alpha_test {
                f |= flags::ALPHA_TEST;
            }
            if m.translucent {
                f |= flags::TRANSLUCENT;
            }
            // RE-129/RE-130: only set alongside `TRANSLUCENT`, and only
            // when the alpha formula was actually classified -- see
            // `flags::ALPHA_BLEND`'s own doc comment.
            if m.translucent && m.alpha_blend.is_some() {
                f |= flags::ALPHA_BLEND;
            }
            if matches!(
                m.alpha_blend,
                Some(crate::mesh::AlphaBlend::TexelOnly | crate::mesh::AlphaBlend::Shade)
            ) {
                f |= flags::ALPHA_NO_PRIM;
            }
            if m.texture_blend.is_some() {
                f |= flags::TEXTURE_BLEND;
            }
            if m.flat_color.is_some() {
                f |= flags::FLAT_COLOR;
            }
            if m.env_lerp {
                f |= flags::ENV_LERP;
            }
            if m.shade_minus_env {
                f |= flags::SHADE_MINUS_ENV;
            }
            if m.head1 {
                f |= flags::HEAD1;
            }
            if m.light1_color.is_some() {
                f |= flags::LIGHT1_COLOR;
            }
            if m.light2_color.is_some() {
                f |= flags::LIGHT2_COLOR;
            }
            // RE-322: only meaningful with a packed script to read the track
            // from; `material_now` already clears them without a `mat_anim`.
            if mat_anim_for(i).is_some() {
                if m.anim_colors.prim {
                    f |= flags::PRIM_ANIM;
                }
                if m.lit && m.anim_colors.light1 {
                    f |= flags::LIGHT1_ANIM;
                }
                if m.lit && m.anim_colors.light2 {
                    f |= flags::LIGHT2_ANIM;
                }
                let t = m.anim_texture;
                for (owned, bit) in [
                    (t.image, flags::IMAGE_ANIM),
                    (t.palette, flags::PALETTE_ANIM),
                    (t.tile0, flags::TILE0_ANIM),
                    (t.scale, flags::SCALE_ANIM),
                ] {
                    if owned {
                        f |= bit;
                    }
                }
            }
            // The GE decodes GU_TEXTURE_16BIT as unsigned (`u16 / 32768`),
            // whereas the N64 vertex format is signed S10.5. Reinterpreting a
            // negative coordinate is harmless on a repeat axis because the
            // added 2048 texels preserve every power-of-two mask phase, but a
            // clamped axis jumps to the opposite edge (Fox/Link lose one eye).
            // Texgen ignores authored UVs, so only ordinary mapping is marked.
            if m.texture_gen == crate::mesh::TextureGen::None {
                if let Some(t) = m.texture.or(m.texture_shape) {
                    let needs_float_uv = p.indices.iter().any(|&index| {
                        mesh.vertices.get(index as usize).is_some_and(|v| {
                            (t.clamp_s && v.uv[0] < 0) || (t.clamp_t && v.uv[1] < 0)
                        })
                    });
                    if needs_float_uv {
                        f |= flags::SIGNED_CLAMP_UV;
                    }
                }
            }
            // The PSP's cutout approximation is `alpha > 0`. Therefore an
            // alpha threshold at any nonzero reference already satisfies both
            // gates; at zero, the draw path keeps `Greater` so alpha zero is
            // still rejected. Preserve the threshold state even on overlap.
            let alpha_compare_ref = if m.alpha_compare_threshold {
                m.blend_color.map(crate::psp_texture::pack_abgr)
            } else {
                None
            };
            if alpha_compare_ref.is_some() {
                f |= flags::ALPHA_COMPARE_THRESHOLD;
            }
            let texgen_origin = m
                .texgen_scale
                .and(m.texture.as_ref())
                .filter(|t| t.origin_s != 0 || t.origin_t != 0);
            let (blend_base, blend_target) = m.texture_blend.map_or((0, 0), |(base, target)| {
                (
                    crate::psp_texture::pack_abgr(base),
                    crate::psp_texture::pack_abgr(target),
                )
            });

            self.prims.push(PrimDesc {
                texture: texture_for(i).unwrap_or(PrimDesc::NO_TEXTURE),
                flags: f,
                prim_color: m.prim_color.map_or(0, crate::psp_texture::pack_abgr),
                env_color: m.env_color.map_or(0, crate::psp_texture::pack_abgr),
                index_offset,
                index_count: p.indices.len() as u32,
                texture_blend_base: blend_base,
                texture_blend_target: blend_target,
                flat_color: m.flat_color.map_or(0, crate::psp_texture::pack_abgr),
                light1_color: m.light1_color.map_or(0, crate::psp_texture::pack_abgr),
                light2_color: m.light2_color.map_or(0, crate::psp_texture::pack_abgr),
                alpha_compare_ref: alpha_compare_ref.unwrap_or(0),
                mat_anim: mat_anim_for(i).unwrap_or(TextureDesc::NO_ANIM),
                // Only meaningful alongside `flags::TEXTURE_GEN`; zero
                // otherwise, which no reader consults.
                texgen_scale_s: m.texgen_scale.map_or(0, |(s, _)| s),
                texgen_scale_t: m.texgen_scale.map_or(0, |(_, t)| t),
                // Same gate: the tile origin is already folded into authored
                // UVs by `push_vertex`, so it is only carried here for the
                // generated coordinates that path never sees. Each axis keeps
                // that function's own clamp rule, applied at draw time.
                texgen_origin_s: texgen_origin.map_or(0, |t| t.origin_s),
                texgen_origin_t: texgen_origin.map_or(0, |t| t.origin_t),
                phase_s_q5: 0,
                phase_t_q5: 0,
            });
        }

        self.meshes.push(MeshDesc {
            vertex_offset,
            vertex_count: mesh.vertices.len() as u32,
            first_prim,
            prim_count: mesh.primitives.len() as u32,
            source_file,
            source_offset,
            binding_offset,
        });
        (self.meshes.len() - 1) as u32
    }

    /// Sets one mesh primitive's measured sampling phase after mesh packing.
    /// The phase is render state, so shared vertices and texture data stay
    /// byte-for-byte identical for other primitives using them.
    pub fn set_mesh_prim_phase(&mut self, mesh: u32, prim: usize, phase: [i16; 2]) {
        let m = self.meshes[mesh as usize];
        assert!(prim < m.prim_count as usize);
        let p = &mut self.prims[m.first_prim as usize + prim];
        p.phase_s_q5 = phase[0];
        p.phase_t_q5 = phase[1];
    }

    /// Records a two-tile fractional blend for `mat_anim`, once (RE-321).
    /// Returns `false` when a different record already claims `mat_anim`:
    /// one script cannot drive two tile-1 shapes through one key.
    /// Adds a converted sprite. `texture` must come from
    /// [`Self::add_texture`].
    pub fn add_sprite(&mut self, desc: SpriteDesc) {
        self.sprites.push(desc);
    }

    /// Whether a sprite with this key is already added (RE-475: the menu
    /// scenes' sprites join the pack once).
    pub fn has_sprite(&self, file: u32, offset: u32, role: u8, costume: u8) -> bool {
        self.sprites.iter().any(|s| {
            s.source_file == file
                && s.source_offset == offset
                && s.role == role
                && s.costume == costume
        })
    }

    /// Whether an animation row `(fighter, slot)` is already added.
    pub fn has_anim(&self, fighter: u32, slot: u32) -> bool {
        self.anims
            .iter()
            .any(|a| a.fighter == fighter && a.slot == slot)
    }

    /// Makes `key`'s bytes (an animation's `source_file` that names no
    /// archive file: a baked camera or title play) archive file `file`'s, so
    /// they load with it (RE-475).
    pub fn set_owner(&mut self, key: u32, file: u32) {
        self.owner_alias.insert(key, file);
    }

    /// Records that primitive `prim` of mesh `mesh` samples texture part
    /// `part`'s sprite, with its textures by `texture_id` (RE-426).
    pub fn add_texture_part(
        &mut self,
        mesh: u32,
        prim: u32,
        part: u32,
        textures: [u32; TexturePartDesc::MAX_IDS],
    ) {
        self.texture_parts.push(TexturePartDesc {
            mesh,
            prim,
            part,
            textures,
        });
    }

    pub fn texture_part_count(&self) -> usize {
        self.texture_parts.len()
    }

    /// Names fighter `kind`'s high- and low-detail objects (RE-426).
    pub fn add_fighter_model(&mut self, kind: u32, high: u32, low: u32) {
        self.fighter_models
            .push(FighterModelDesc { kind, high, low });
    }

    pub fn add_lod_blend(&mut self, desc: LodBlendDesc) -> bool {
        match self.lod_blends.iter().find(|d| d.mat_anim == desc.mat_anim) {
            Some(existing) => *existing == desc,
            None => {
                assert!(desc.next_count as usize <= MatAnimDesc::MAX_TEXTURES);
                self.lod_blends.push(desc);
                true
            }
        }
    }

    /// Marks one primitive for the two-tile blend's second pass (RE-321).
    /// The caller must have added the [`LodBlendDesc`] its `mat_anim` names.
    pub fn set_mesh_prim_lod_blend(&mut self, mesh: u32, prim: usize) {
        let m = self.meshes[mesh as usize];
        assert!(prim < m.prim_count as usize);
        let p = &mut self.prims[m.first_prim as usize + prim];
        assert!(
            self.lod_blends.iter().any(|d| d.mat_anim == p.mat_anim),
            "LOD_BLEND primitive without a LodBlendDesc"
        );
        p.flags |= flags::LOD_BLEND;
    }

    /// Adds a scene graph, returning the object's index.
    ///
    /// `mesh_for` maps a node's index within `graph` to a mesh index already
    /// added via [`PackWriter::add_mesh`]; nodes whose display list did not
    /// convert (or which have none) become pure transforms.
    ///
    /// `extra` carries geometry a node cannot hold, since a node has room for
    /// exactly one mesh: `(space, mesh)`, where `space` is the node index whose
    /// world matrix the mesh draws under, or `None` for the object root. Each
    /// becomes an extra leaf node sharing that matrix.
    ///
    /// Across the archive these are 20 lists, all of them second and later
    /// entries of a `DObjDLLink` array — the same joint drawn again into a
    /// different task display-list head, which is how the game splits a joint
    /// across render layers. The `space` indirection exists for the other
    /// source, a `Gfx *dls[2]` pair's first list, which runs *before* the
    /// node's matrix is pushed and so belongs to the parent; no shipped pre
    /// list turns out to carry triangles, but the geometry is placed correctly
    /// if one ever does.
    pub fn add_object(
        &mut self,
        graph: &crate::scene::SceneGraph,
        source_file: u32,
        mesh_for: impl Fn(usize) -> Option<u32>,
        extra: &[(Option<usize>, u32)],
    ) -> u32 {
        let first_node = self.nodes.len() as u32;
        // `world_transforms` is O(n) over the whole graph, so it is computed
        // once here rather than per node.
        let worlds = graph.world_transforms();
        let normalised = |m: &crate::scene::Mat4| {
            let mut world = m.0;
            // Bring the translation into the same normalised space as the
            // `i16` vertex positions; see `MODEL_SCALE`.
            world[12] /= MODEL_SCALE;
            world[13] /= MODEL_SCALE;
            world[14] /= MODEL_SCALE;
            world
        };

        for (i, node) in graph.nodes.iter().enumerate() {
            self.nodes.push(NodeDesc {
                mesh: mesh_for(i).unwrap_or(NodeDesc::NO_MESH),
                parent: match node.parent {
                    Some(p) => first_node + p as u32,
                    None => NodeDesc::NO_PARENT,
                },
                world: normalised(&worlds[i]),
                rest_translate: node.desc.translate,
                rest_rotate: node.desc.rotate,
                rest_scale: node.desc.scale,
                // gcSetupCommonDObjs emits only kinds 44/46/48/50 from
                // ROM descriptors. Case 46 reads rotate.z; 44/48/50 never
                // read rotation. Case 45's rotate.x path is runtime-only.
                flags: match node.desc.transform_kind() {
                    crate::scene::TransformKind::Kind48 => {
                        NodeDesc::FLAG_BILLBOARD | NodeDesc::FLAG_BILLBOARD_PITCH_LOCKED
                    }
                    crate::scene::TransformKind::Kind46 => {
                        NodeDesc::FLAG_BILLBOARD | NodeDesc::FLAG_BILLBOARD_SPIN_Z
                    }
                    crate::scene::TransformKind::Kind50
                    | crate::scene::TransformKind::RecalcRotRpyRSca => NodeDesc::FLAG_BILLBOARD,
                    _ => 0,
                },
            });
            debug_assert_eq!(self.nodes.len() - 1, first_node as usize + i);
        }

        // An extra leaf carries a mesh that could not sit on the node whose
        // space it runs in, so it *is* that space: identity of its own.
        for &(space, mesh) in extra {
            self.nodes.push(NodeDesc {
                mesh,
                parent: match space {
                    Some(p) => first_node + p as u32,
                    None => NodeDesc::NO_PARENT,
                },
                world: match space {
                    Some(p) => normalised(&worlds[p]),
                    None => normalised(&crate::scene::Mat4::IDENTITY),
                },
                rest_translate: [0.0; 3],
                rest_rotate: [0.0; 3],
                rest_scale: [1.0; 3],
                flags: 0,
            });
        }

        self.objects.push(ObjectDesc {
            first_node,
            node_count: (graph.nodes.len() + extra.len()) as u32,
            source_file,
            source_offset: graph.offset,
        });
        (self.objects.len() - 1) as u32
    }

    /// Adds one fighter's animation for one movement status.
    ///
    /// `joints` gives, per animation joint in table order, the byte offset of
    /// its script within `script` (or `None`) and the node it drives (or
    /// `None`). Working out that pairing is the build-time job described in
    /// RE-036; by the time it reaches here it is a list.
    ///
    /// The script bytes are deduplicated by `source_file` and content, so a
    /// shared animation is stored once however many fighters point at it,
    /// and a script window of a file packed whole keeps its own bytes.
    pub fn add_anim(
        &mut self,
        fighter: u32,
        slot: u32,
        source_file: u32,
        frames: u32,
        script: &[u8],
        joints: &[(Option<u32>, Option<u32>)],
    ) -> u32 {
        let mut stored = Vec::new();
        let shared = self.anim_files.get(&source_file).and_then(|blobs| {
            blobs.iter().copied().find(|&(at, len)| {
                len as usize == script.len() && {
                    // Each entry is one whole chunk (`push_blob` below).
                    let i = self.chunks.partition_point(|c| c.offset < at);
                    let i = (i..self.chunks.len())
                        .take_while(|&i| self.chunks[i].offset == at)
                        .find(|&i| self.chunks[i].len == len)
                        .expect("anim blob is a chunk");
                    self.blob.read_chunk(i, &mut stored);
                    stored == script
                }
            })
        });
        let (script_offset, script_len) = match shared {
            Some(at) => at,
            None => {
                let at = (
                    self.push_blob(script, ChunkOwner::File(source_file)),
                    script.len() as u32,
                );
                self.anim_files.entry(source_file).or_default().push(at);
                at
            }
        };
        let first_joint = self.anim_joints.len() as u32;
        for &(script_at, node) in joints {
            self.anim_joints.push(AnimJoint {
                script: script_at.unwrap_or(AnimJoint::NO_SCRIPT),
                node: node.unwrap_or(AnimJoint::NO_NODE),
            });
        }
        self.anims.push(AnimDesc {
            fighter,
            slot,
            source_file,
            frames,
            first_joint,
            joint_count: joints.len() as u32,
            script_offset,
            script_len,
        });
        (self.anims.len() - 1) as u32
    }

    /// The blob length an earlier [`Self::add_anim`] stored for
    /// `source_file`, or `None` when no animation names it yet.
    pub fn anim_file_len(&self, source_file: u32) -> Option<u32> {
        self.anim_files
            .get(&source_file)
            .and_then(|blobs| blobs.first())
            .map(|&(_, len)| len)
    }

    /// Adds a stage: its four render layers, its collision lines and its map
    /// points, returning its index.
    ///
    /// `object_for(file, offset)` maps a layer's `DObjDesc` address to the
    /// object index [`Self::add_object`] gave it. That is an exact lookup, not
    /// a search — `ObjectDesc` records the very address `MPGroundDesc` names —
    /// so a layer either resolves or is honestly reported as absent.
    ///
    /// `map` is optional because the header and the collision come from
    /// different structs in different files; a stage with unreadable geometry
    /// still contributes its bounds and its layers.
    /// Where an object's nodes begin in the node table, for a caller that has
    /// only the object index. Stage animation needs it to turn a graph-local
    /// node number into the absolute one a joint entry stores.
    pub fn object_first_node(&self, object: u32) -> Option<u32> {
        self.objects.get(object as usize).map(|o| o.first_node)
    }

    pub fn object_node_count(&self, object: u32) -> Option<u32> {
        self.objects.get(object as usize).map(|o| o.node_count)
    }

    pub fn add_stage(
        &mut self,
        ground: &crate::stage::GroundData,
        map: Option<&crate::collision::CollisionMap>,
        object_for: impl Fn(u32, u32) -> Option<u32>,
    ) -> u32 {
        let first_line = self.lines.len() as u32;
        let first_point = self.points.len() as u32;

        if let Some(map) = map {
            for line in &map.lines {
                let first_vertex = self.coll_vertices.len() as u32;
                self.coll_vertices
                    .extend(line.points.iter().map(|p| CollisionVertex {
                        x: p.pos[0],
                        y: p.pos[1],
                        flags: p.flags,
                        vertex_id: p.vertex_id,
                    }));
                self.lines.push(LineDesc {
                    first_vertex,
                    vertex_count: line.points.len() as u16,
                    kind: match line.kind {
                        crate::collision::LineKind::Floor => line_kind::FLOOR,
                        crate::collision::LineKind::Ceiling => line_kind::CEILING,
                        crate::collision::LineKind::RightWall => line_kind::RIGHT_WALL,
                        crate::collision::LineKind::LeftWall => line_kind::LEFT_WALL,
                    },
                    yakumono: line.yakumono,
                    id: line.id,
                });
            }
            self.points.extend(map.map_objects.iter().map(|o| MapPoint {
                kind: o.kind,
                x: o.pos[0],
                y: o.pos[1],
                _pad: 0,
            }));
        }

        let mut layers = [StageDesc::NO_LAYER; 4];
        for layer in &ground.layers {
            let Some(slot) = layers.get_mut(layer.index as usize) else {
                continue;
            };
            if let Some(object) = object_for(layer.graph.0, layer.graph.1) {
                *slot = object;
            }
        }

        let extent = |b: crate::stage::Bounds| Extent {
            top: b.top,
            bottom: b.bottom,
            right: b.right,
            left: b.left,
        };
        self.stages.push(StageDesc {
            first_line,
            line_count: self.lines.len() as u32 - first_line,
            first_point,
            point_count: self.points.len() as u32 - first_point,
            layers,
            camera: extent(ground.camera_bounds),
            bounds: extent(ground.map_bounds),
            bgm_id: ground.bgm_id,
            source_file: ground.file,
            source_offset: ground.offset,
            light_angle_xy: [ground.light_angle[0], ground.light_angle[1]],
            camera_light_angle_z: ground.light_angle[2],
            hazard: [0; 7],
            hazard_surface_y: 0.0,
            emblem_colors: ground.emblem_colors,
            fog_color: ground.fog_color,
            item_weights: ground.item_weights,
            team_camera: extent(ground.camera_team_bounds),
            team_bounds: extent(ground.map_team_bounds),
            zoom_start: ground.zoom_start,
            zoom_end: ground.zoom_end,
        });
        (self.stages.len() - 1) as u32
    }

    /// Records a stage's hazard controller data ([`StageDesc::hazard`],
    /// [`StageDesc::hazard_surface_y`]).
    pub fn set_stage_hazard(&mut self, stage: u32, words: [i32; 7], surface_y: f32) {
        if let Some(s) = self.stages.get_mut(stage as usize) {
            s.hazard = words;
            s.hazard_surface_y = surface_y;
        }
    }

    /// Serialises the pack.
    /// Adds one character's constants. Call in `FTKind` order.
    ///
    /// `anims` comes from a different place than `f` — the figatree files
    /// rather than `FTAttributes` — so it is passed separately rather than
    /// folded into the fighter, which knows nothing about animation.
    pub fn add_fighter(
        &mut self,
        f: &crate::fighter::Fighter,
        anims: &crate::anim::FighterLengths,
    ) {
        use crate::anim;
        let a = &f.attributes;
        let frames = |slot: usize| anims.frames[slot] as f32;
        let [s0, s1, s2] = a.shade_color;
        self.fighter_shades.push([s0, s1, s2, a.fog_color]);
        self.fighters.push(FighterDesc {
            kind: f.file.kind as u32,
            source_file: f.file.file,
            source_offset: f.file.offset,
            jumps_max: a.jumps_max,
            is_metallic: a.is_metallic as u32,
            cliff_air_mask: a.cliff_air_mask,
            size: a.size,
            walkslow_anim_length: a.walkslow_anim_length,
            walkmiddle_anim_length: a.walkmiddle_anim_length,
            walkfast_anim_length: a.walkfast_anim_length,
            throw_walkslow_anim_length: a.throw_walkslow_anim_length,
            throw_walkmiddle_anim_length: a.throw_walkmiddle_anim_length,
            throw_walkfast_anim_length: a.throw_walkfast_anim_length,
            rebound_anim_length: a.rebound_anim_length,
            walk_speed_mul: a.walk_speed_mul,
            traction: a.traction,
            dash_speed: a.dash_speed,
            dash_decel: a.dash_decel,
            run_speed: a.run_speed,
            kneebend_anim_length: a.kneebend_anim_length,
            jump_vel_x: a.jump_vel_x,
            jump_height_mul: a.jump_height_mul,
            jump_height_base: a.jump_height_base,
            jumpaerial_vel_x: a.jumpaerial_vel_x,
            jumpaerial_height: a.jumpaerial_height,
            air_accel: a.air_accel,
            air_speed_max_x: a.air_speed_max_x,
            air_friction: a.air_friction,
            gravity: a.gravity,
            tvel_base: a.tvel_base,
            tvel_fast: a.tvel_fast,
            weight: a.weight,
            attack1_followup_frames: a.attack1_followup_frames,
            dash_to_run: a.dash_to_run,
            shield_size: a.shield_size,
            shield_break_vel_y: a.shield_break_vel_y,
            shadow_size: a.shadow_size,
            jostle_width: a.jostle_width,
            jostle_x: a.jostle_x,
            cam_offset_y: a.cam_offset_y,
            closeup_camera_zoom: a.closeup_camera_zoom,
            camera_zoom: a.camera_zoom,
            camera_zoom_base: a.camera_zoom_base,
            coll_top: a.map_coll.top,
            coll_center: a.map_coll.center,
            coll_bottom: a.map_coll.bottom,
            coll_width: a.map_coll.width,
            cliffcatch_width: a.cliffcatch_coll.0,
            cliffcatch_height: a.cliffcatch_coll.1,
            dash_anim_length: frames(anim::SLOT_DASH),
            turn_anim_length: frames(anim::SLOT_TURN),
            runbrake_anim_length: frames(anim::SLOT_RUN_BRAKE),
            squat_anim_length: frames(anim::SLOT_SQUAT),
            squatrv_anim_length: frames(anim::SLOT_SQUAT_RV),
            landing_anim_length: frames(anim::SLOT_LANDING),
            pass_anim_length: frames(anim::SLOT_PASS),
        });
    }

    pub fn fighter_count(&self) -> usize {
        self.fighters.len()
    }

    /// An object already added, so a later step can name its nodes.
    pub fn object(&self, i: u32) -> Option<ObjectDesc> {
        self.objects.get(i as usize).copied()
    }

    /// Registers a per-costume mesh substitution (RE-098). `node` is a
    /// *global* node index — `object(o).first_node + local` for whichever
    /// local node within object `o` the substitution belongs to — and `mesh`
    /// an already-added mesh index carrying that costume's own baked colour
    /// or palette. Never call this for costume 0: it is the node's own
    /// `NodeDesc::mesh`, already the fallback [`Pack::costume_mesh`] leaves
    /// callers to use when no override exists.
    /// ORs `flags` into an added node's [`NodeDesc::flags`]: a runtime
    /// transform a maker adds that the descriptor does not carry (the entry
    /// car's `gcAddXObjForDObjFixed(node, 0x2C)` billboards, RE-425).
    pub fn add_node_flags(&mut self, node: u32, flags: u32) {
        if let Some(n) = self.nodes.get_mut(node as usize) {
            n.flags |= flags;
        }
    }

    pub fn add_costume_override(&mut self, node: u32, costume: u32, mesh: u32) {
        debug_assert_ne!(costume, 0, "costume 0 is the node's own baked mesh");
        self.costume_overrides.push(CostumeOverride {
            node,
            costume,
            mesh,
        });
    }

    /// Each texture's owning archive file: the one file whose meshes,
    /// sprites or material scripts use it, else `None` (shared).
    fn texture_owners(&self) -> Vec<Option<u32>> {
        // `u32::MAX - 1`: no owner seen yet; `u32::MAX`: shared.
        const NONE: u32 = u32::MAX - 1;
        const SHARED: u32 = u32::MAX;
        let mut owner = alloc::vec![NONE; self.textures.len()];
        let mut add = |t: u32, file: u32| {
            if let Some(o) = owner.get_mut(t as usize) {
                *o = match *o {
                    NONE => file,
                    x if x == file => x,
                    _ => SHARED,
                };
            }
        };
        for m in &self.meshes {
            for p in self
                .prims
                .iter()
                .skip(m.first_prim as usize)
                .take(m.prim_count as usize)
            {
                if p.texture != u32::MAX {
                    add(p.texture, m.source_file);
                }
            }
        }
        for part in &self.texture_parts {
            if let Some(m) = self.meshes.get(part.mesh as usize) {
                for &t in part.textures.iter().filter(|&&t| t != u32::MAX) {
                    add(t, m.source_file);
                }
            }
        }
        for sp in &self.sprites {
            add(sp.texture, sp.source_file);
        }
        for a in &self.mat_anims {
            for &t in a.textures.iter().take(a.texture_count as usize) {
                add(t, a.source_file);
            }
        }
        for lb in &self.lod_blends {
            if let Some(a) = self.mat_anims.get(lb.mat_anim as usize) {
                for &t in lb.next_textures.iter().take(lb.next_count as usize) {
                    add(t, a.source_file);
                }
            }
        }
        for pt in &self.particle_textures {
            if pt.first_frame != ParticleTextureDesc::NO_FRAME {
                for t in pt.first_frame..pt.first_frame + pt.frame_count {
                    add(t, SHARED);
                }
            }
        }
        for (i, t) in self.textures.iter().enumerate() {
            if t.role != TextureDesc::ROLE_NORMAL {
                add(i as u32, SHARED);
            }
        }
        owner
            .into_iter()
            .map(|o| (o != NONE && o != SHARED).then_some(o))
            .collect()
    }

    /// Regroups the blob (RE-475): the shared chunks first, then each
    /// archive file's chunks together in file order, and rewrites every
    /// descriptor offset into it. Only the chunks' places are computed:
    /// `finish_to` streams their bytes, asserting each lands at its place.
    fn relayout(&mut self) -> Layout {
        let tex_owner = self.texture_owners();
        // Material-animation files and palettes stay resident: the stage
        // material clocks tick every script every frame for the process's
        // life (`skeleton::MaterialAnimator::tick`).
        let mat_chunks: alloc::collections::BTreeSet<u32> = self
            .mat_anims
            .iter()
            .filter(|a| a.file_len > 0)
            .map(|a| a.file_offset)
            .chain(
                self.mat_anim_palettes
                    .iter()
                    .filter(|p| p.palette_len > 0)
                    .map(|p| p.palette_offset),
            )
            .collect();
        let owner_of = |c: &Chunk| match c.owner {
            ChunkOwner::File(_) if mat_chunks.contains(&c.offset) => None,
            ChunkOwner::File(f) => Some(self.owner_alias.get(&f).copied().unwrap_or(f)),
            ChunkOwner::Texture(t) => tex_owner.get(t as usize).copied().flatten(),
            ChunkOwner::Shared => None,
        };
        // The new blob's length so far.
        let mut blob_len = 0usize;
        let mut placed: Vec<(u32, u32)> = Vec::with_capacity(self.chunks.len());
        // (old offset, len, new offset), in push (old offset) order.
        let mut moved: Vec<(u32, u32, u32)> = alloc::vec![(0, 0, 0); self.chunks.len()];
        let mut place = |blob_len: &mut usize, i: usize, c: &Chunk| {
            let at = align_up(*blob_len);
            *blob_len = at + c.len as usize;
            placed.push((i as u32, at as u32));
            moved[i] = (c.offset, c.len, at as u32);
        };
        let mut by_file: alloc::collections::BTreeMap<u32, Vec<usize>> = Default::default();
        for (i, c) in self.chunks.iter().enumerate() {
            match owner_of(c) {
                None => place(&mut blob_len, i, c),
                Some(f) => by_file.entry(f).or_default().push(i),
            }
        }
        blob_len = align_up(blob_len);
        let shared_len = blob_len as u32;
        let mut files = Vec::new();
        let mut deps = Vec::new();
        let mut ids: alloc::collections::BTreeSet<u32> = by_file.keys().copied().collect();
        ids.extend(self.file_deps.keys().copied());
        for file in ids {
            let start = align_up(blob_len) as u32;
            for &i in by_file.get(&file).map_or(&[][..], |v| &v[..]) {
                place(&mut blob_len, i, &self.chunks[i]);
            }
            let len = if by_file.contains_key(&file) {
                blob_len as u32 - start
            } else {
                0
            };
            let own_deps = self.file_deps.get(&file).map_or(&[][..], |v| &v[..]);
            files.push(FileDesc {
                file,
                blob_start: if len == 0 { blob_len as u32 } else { start },
                len,
                first_dep: deps.len() as u32,
                dep_count: own_deps.len() as u32,
            });
            deps.extend_from_slice(own_deps);
        }
        blob_len = align_up(blob_len);

        // The chunk holding `old` (the last one starting at or before it:
        // an empty chunk shares its offset with the next).
        // The range check stands in for a byte compare of the two blobs
        // (never both resident): a range inside one chunk moves with it.
        let remap = |old: u32, len: u32| -> u32 {
            let i = moved.partition_point(|&(o, _, _)| o <= old);
            assert!(i > 0, "blob offset {old} precedes every chunk");
            let (o, l, n) = moved[i - 1];
            assert!(
                len == 0 || old + len <= o + l,
                "blob range {old}+{len} crosses chunk {o}+{l}"
            );
            n + (old - o)
        };
        for m in &mut self.meshes {
            m.vertex_offset = remap(m.vertex_offset, m.vertex_count * VERTEX_SIZE as u32);
            if m.binding_offset != u32::MAX {
                m.binding_offset = remap(m.binding_offset, m.vertex_count * 8);
            }
        }
        for p in &mut self.prims {
            p.index_offset = remap(p.index_offset, p.index_count * 2);
        }
        for t in &mut self.textures {
            if t.data_len > 0 {
                t.data_offset = remap(t.data_offset, t.data_len);
            }
            if t.palette_len > 0 {
                t.palette_offset = remap(t.palette_offset, t.palette_len * 4);
            }
        }
        for a in &mut self.anims {
            if a.script_len > 0 {
                a.script_offset = remap(a.script_offset, a.script_len);
            }
        }
        for a in &mut self.mat_anims {
            if a.file_len > 0 {
                a.file_offset = remap(a.file_offset, a.file_len);
            }
        }
        for p in &mut self.mat_anim_palettes {
            if p.palette_len > 0 {
                p.palette_offset = remap(p.palette_offset, p.palette_len * 4);
            }
        }
        for s in &mut self.particle_scripts {
            if s.bytecode_len > 0 {
                s.bytecode_offset = remap(s.bytecode_offset, s.bytecode_len);
            }
        }
        Layout {
            placed,
            blob_len,
            shared_len,
            files,
            deps,
        }
    }

    /// The pack's bytes, in a `Vec` (tests and small packs).
    pub fn finish(self) -> Vec<u8> {
        let mut out = Vec::new();
        self.finish_to(&mut out, &mut |_| unreachable!("no late audio"))
            .expect("a Vec sink cannot fail");
        out
    }

    /// Writes the pack to `sink` in order, returning its length: the header
    /// and tables, then the blob chunk by chunk in the relaid order, then
    /// the audio and `TABLES` sections. Never holds a second blob or the
    /// whole output.
    ///
    /// After [`Self::set_audio_later`], `make_audio` writes the audio
    /// section to its sink once the blob is written and dropped, and
    /// returns its length.
    pub fn finish_to(
        mut self,
        sink: &mut dyn PackSink,
        make_audio: &mut dyn FnMut(&mut dyn PackSink) -> Result<usize, SinkError>,
    ) -> Result<usize, SinkError> {
        if let Some(e) = self.blob.take_error() {
            return Err(e);
        }
        let unplaced = self.unplaced_mat_anim_files();
        assert!(
            unplaced.is_empty(),
            "material-animation files {unplaced:?} have no packed script window"
        );
        let layout = self.relayout();
        let table_bytes = self.meshes.len() * MeshDesc::SIZE
            + self.prims.len() * PrimDesc::SIZE
            + self.textures.len() * TextureDesc::SIZE
            + self.objects.len() * ObjectDesc::SIZE
            + self.nodes.len() * NodeDesc::SIZE
            + self.stages.len() * StageDesc::SIZE
            + self.lines.len() * LineDesc::SIZE
            + self.coll_vertices.len() * CollisionVertex::SIZE
            + self.points.len() * MapPoint::SIZE
            + self.fighters.len() * FighterDesc::SIZE
            + self.anims.len() * AnimDesc::SIZE
            + self.anim_joints.len() * AnimJoint::SIZE
            + self.mat_anims.len() * MatAnimDesc::SIZE
            + self.mat_anim_palettes.len() * MatAnimPalette::SIZE
            + self.costume_overrides.len() * CostumeOverride::SIZE
            + self.particle_banks.len() * ParticleBankDesc::SIZE
            + self.particle_scripts.len() * ParticleScriptDesc::SIZE
            + self.particle_textures.len() * ParticleTextureDesc::SIZE
            + self.lod_blends.len() * LodBlendDesc::SIZE
            + self.sprites.len() * SpriteDesc::SIZE
            + self.texture_parts.len() * TexturePartDesc::SIZE
            + self.fighter_models.len() * FighterModelDesc::SIZE
            + layout.files.len() * FileDesc::SIZE
            + layout.deps.len() * 2;
        let blob_offset = align_up(Header::SIZE + table_bytes);

        // Sorted by (node, costume) so the reader can binary-search rather
        // than scan; `finish` takes `self` by value, so this is the one
        // place that can still mutate the list before it is written.
        let mut costume_overrides = core::mem::take(&mut self.costume_overrides);
        costume_overrides.sort_unstable_by_key(|o| (o.node, o.costume));
        let mut texture_parts = core::mem::take(&mut self.texture_parts);
        texture_parts.sort_unstable_by_key(|t| (t.mesh, t.prim));

        let mut sink = Out { sink, pos: 0 };
        let mut out = TableOut::new(&mut sink);

        // Header.
        out.extend_from_slice(&MAGIC.to_le_bytes());
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&(self.meshes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.prims.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.textures.len() as u32).to_le_bytes());
        out.extend_from_slice(&(blob_offset as u32).to_le_bytes());
        out.extend_from_slice(&(layout.blob_len as u32).to_le_bytes());
        out.extend_from_slice(&(self.objects.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.nodes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.stages.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.lines.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.coll_vertices.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.points.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.fighters.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.anims.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.anim_joints.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.mat_anims.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.mat_anim_palettes.len() as u32).to_le_bytes());
        out.extend_from_slice(&(costume_overrides.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.particle_banks.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.particle_scripts.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.particle_textures.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.lod_blends.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.sprites.len() as u32).to_le_bytes());
        out.extend_from_slice(&(texture_parts.len() as u32).to_le_bytes());
        out.extend_from_slice(&(self.fighter_models.len() as u32).to_le_bytes());
        out.extend_from_slice(&layout.shared_len.to_le_bytes());
        out.extend_from_slice(&(layout.files.len() as u32).to_le_bytes());
        out.extend_from_slice(&(layout.deps.len() as u32).to_le_bytes());
        let audio_len = self.late_audio.unwrap_or(self.audio.len());
        let audio_offset = if audio_len == 0 {
            0
        } else {
            (blob_offset + layout.blob_len).next_multiple_of(AUDIO_ALIGN)
        };
        out.extend_from_slice(&(audio_offset as u32).to_le_bytes());
        out.extend_from_slice(&(audio_len as u32).to_le_bytes());
        let tables_offset = if self.tables.is_empty() {
            0
        } else {
            let end = if audio_len == 0 {
                blob_offset + layout.blob_len
            } else {
                audio_offset + audio_len
            };
            end.next_multiple_of(TABLES_ALIGN)
        };
        out.extend_from_slice(&(tables_offset as u32).to_le_bytes());
        out.extend_from_slice(&(self.tables.len() as u32).to_le_bytes());
        out.resize(Header::SIZE, 0);

        for m in &self.meshes {
            for v in [
                m.vertex_offset,
                m.vertex_count,
                m.first_prim,
                m.prim_count,
                m.source_file,
                m.source_offset,
                m.binding_offset,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for p in &self.prims {
            for v in [
                p.texture,
                p.flags,
                p.prim_color,
                p.env_color,
                p.index_offset,
                p.index_count,
                p.texture_blend_base,
                p.texture_blend_target,
                p.flat_color,
                p.light1_color,
                p.light2_color,
                p.alpha_compare_ref,
                p.mat_anim,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&p.texgen_scale_s.to_le_bytes());
            out.extend_from_slice(&p.texgen_scale_t.to_le_bytes());
            out.extend_from_slice(&p.texgen_origin_s.to_le_bytes());
            out.extend_from_slice(&p.texgen_origin_t.to_le_bytes());
            out.extend_from_slice(&p.phase_s_q5.to_le_bytes());
            out.extend_from_slice(&p.phase_t_q5.to_le_bytes());
        }
        for t in &self.textures {
            out.extend_from_slice(&t.width.to_le_bytes());
            out.extend_from_slice(&t.height.to_le_bytes());
            out.extend_from_slice(&t.stride.to_le_bytes());
            out.push(t.psm);
            out.push(t.swizzled);
            out.extend_from_slice(&t.data_offset.to_le_bytes());
            out.extend_from_slice(&t.data_len.to_le_bytes());
            out.extend_from_slice(&t.palette_offset.to_le_bytes());
            out.extend_from_slice(&t.palette_len.to_le_bytes());
            out.extend_from_slice(&t.levels.to_le_bytes());
            out.extend_from_slice(&t.mat_anim.to_le_bytes());
            out.extend_from_slice(&t.role.to_le_bytes());
            out.push(t.wrap);
            out.push(t.tile);
            out.push(t.tile_mirror);
            out.push(t.texels);
            out.extend_from_slice(&t.tile_period[0].to_le_bytes());
            out.extend_from_slice(&t.tile_period[1].to_le_bytes());
            out.extend_from_slice(&t.tile_source_width.to_le_bytes());
            out.extend_from_slice(&[0u8; 2]);
            out.extend_from_slice(&t.source_digest.to_le_bytes());
        }
        for o in &self.objects {
            for v in [o.first_node, o.node_count, o.source_file, o.source_offset] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for n in &self.nodes {
            out.extend_from_slice(&n.mesh.to_le_bytes());
            out.extend_from_slice(&n.parent.to_le_bytes());
            for f in n.world {
                out.extend_from_slice(&f.to_le_bytes());
            }
            for f in n
                .rest_translate
                .iter()
                .chain(&n.rest_rotate)
                .chain(&n.rest_scale)
            {
                out.extend_from_slice(&f.to_le_bytes());
            }
            out.extend_from_slice(&n.flags.to_le_bytes());
            // Pad to NodeDesc::SIZE so the stride stays 16-byte aligned.
            out.extend_from_slice(&[0u8; NodeDesc::SIZE - 112]);
        }
        for s in &self.stages {
            for v in [s.first_line, s.line_count, s.first_point, s.point_count] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for v in s.layers {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for e in [s.camera, s.bounds] {
                for v in [e.top, e.bottom, e.right, e.left] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            for v in [s.bgm_id, s.source_file, s.source_offset] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for v in s.light_angle_xy {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&s.camera_light_angle_z.to_le_bytes());
            for v in s.hazard {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&s.hazard_surface_y.to_le_bytes());
            for c in s.emblem_colors {
                out.extend_from_slice(&c);
            }
            out.push(0);
            out.extend_from_slice(&s.fog_color);
            out.push(0);
            out.extend_from_slice(&s.item_weights.unwrap_or_default());
            out.extend_from_slice(&[u8::from(s.item_weights.is_some()), 0, 0, 0]);
            for e in [s.team_camera, s.team_bounds] {
                for v in [e.top, e.bottom, e.right, e.left] {
                    out.extend_from_slice(&v.to_le_bytes());
                }
            }
            for v in s.zoom_start.into_iter().chain(s.zoom_end) {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for l in &self.lines {
            out.extend_from_slice(&l.first_vertex.to_le_bytes());
            for v in [l.vertex_count, l.kind, l.yakumono, l.id] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for v in &self.coll_vertices {
            out.extend_from_slice(&v.x.to_le_bytes());
            out.extend_from_slice(&v.y.to_le_bytes());
            out.extend_from_slice(&v.flags.to_le_bytes());
            out.extend_from_slice(&v.vertex_id.to_le_bytes());
        }
        for p in &self.points {
            out.extend_from_slice(&p.kind.to_le_bytes());
            out.extend_from_slice(&p.x.to_le_bytes());
            out.extend_from_slice(&p.y.to_le_bytes());
            out.extend_from_slice(&p._pad.to_le_bytes());
        }
        for (d, shade) in self.fighters.iter().zip(&self.fighter_shades) {
            for v in [d.kind, d.source_file, d.source_offset] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&d.jumps_max.to_le_bytes());
            out.extend_from_slice(&d.is_metallic.to_le_bytes());
            for v in fighter_scalars(d) {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&d.cliff_air_mask.to_le_bytes());
            for c in shade {
                out.extend_from_slice(c);
            }
        }

        for a in &self.anims {
            for v in [
                a.fighter,
                a.slot,
                a.source_file,
                a.frames,
                a.first_joint,
                a.joint_count,
                a.script_offset,
                a.script_len,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for j in &self.anim_joints {
            out.extend_from_slice(&j.script.to_le_bytes());
            out.extend_from_slice(&j.node.to_le_bytes());
        }
        for a in &self.mat_anims {
            for v in [
                a.file_offset,
                a.file_len,
                a.script,
                a.first_palette,
                a.palette_count,
                a.source_file,
                a.source_offset,
                a.texture_count,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            for texture in a.textures {
                out.extend_from_slice(&texture.to_le_bytes());
            }
            for track in a.base_tracks {
                out.extend_from_slice(&track.to_le_bytes());
            }
            out.extend_from_slice(&a.uv_mode.to_le_bytes());
            for param in a.uv_tile_params.into_iter().chain(a.uv_half) {
                out.extend_from_slice(&param.to_le_bytes());
            }
        }
        for p in &self.mat_anim_palettes {
            out.extend_from_slice(&p.palette_offset.to_le_bytes());
            out.extend_from_slice(&p.palette_len.to_le_bytes());
        }
        for o in &costume_overrides {
            for v in [o.node, o.costume, o.mesh] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for bank in &self.particle_banks {
            for v in [
                bank.first_script,
                bank.script_count,
                bank.first_texture,
                bank.texture_count,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for script in &self.particle_scripts {
            for v in [
                script.kind,
                script.texture_id,
                script.generator_lifetime,
                script.particle_lifetime,
            ] {
                out.extend_from_slice(&v.to_le_bytes());
            }
            out.extend_from_slice(&script.flags.to_le_bytes());
            for value in [script.gravity, script.friction]
                .into_iter()
                .chain(script.velocity)
                .chain([
                    script.unknown_20,
                    script.unknown_24,
                    script.update_rate,
                    script.size,
                ])
            {
                out.extend_from_slice(&value.to_le_bytes());
            }
            out.extend_from_slice(&script.bytecode_offset.to_le_bytes());
            out.extend_from_slice(&script.bytecode_len.to_le_bytes());
        }
        for texture in &self.particle_textures {
            out.extend_from_slice(&texture.first_frame.to_le_bytes());
            out.extend_from_slice(&texture.frame_count.to_le_bytes());
            out.extend_from_slice(&texture.width.to_le_bytes());
            out.extend_from_slice(&texture.height.to_le_bytes());
            out.extend_from_slice(&texture.flags.to_le_bytes());
        }
        for lod in &self.lod_blends {
            for v in [lod.mat_anim, lod.next_count]
                .into_iter()
                .chain(lod.next_textures)
                .chain(lod.tile1_params)
                .chain([
                    u32::from(lod.origin_delta[0] as u16)
                        | u32::from(lod.origin_delta[1] as u16) << 16,
                    lod.texel_alpha_word(),
                ])
            {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for sp in &self.sprites {
            out.extend_from_slice(&sp.source_file.to_le_bytes());
            out.extend_from_slice(&sp.source_offset.to_le_bytes());
            out.extend_from_slice(&sp.texture.to_le_bytes());
            out.extend_from_slice(&sp.width.to_le_bytes());
            out.extend_from_slice(&sp.height.to_le_bytes());
            out.extend_from_slice(&sp.color);
            out.extend_from_slice(&sp.attr.to_le_bytes());
            out.extend_from_slice(&sp.flags.to_le_bytes());
            out.extend_from_slice(&[sp.fighter, sp.role, sp.costume, 0]);
        }
        for t in &texture_parts {
            for v in [t.mesh, t.prim, t.part].into_iter().chain(t.textures) {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for m in &self.fighter_models {
            for v in [m.kind, m.high, m.low] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for f in &layout.files {
            for v in [f.file, f.blob_start, f.len, f.first_dep, f.dep_count] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        for d in &layout.deps {
            out.extend_from_slice(&d.to_le_bytes());
        }

        out.resize(blob_offset, 0);
        out.finish()?;
        // Only the blob and the sections are left to write (RE-588).
        let mut blob = core::mem::take(&mut self.blob);
        let audio = core::mem::take(&mut self.audio);
        let tables = core::mem::take(&mut self.tables);
        let late_audio = self.late_audio;
        drop((self, costume_overrides, texture_parts));
        let Layout {
            placed, blob_len, ..
        } = layout;
        // The blob, each chunk where `relayout` placed it.
        let mut chunk = Vec::new();
        for &(i, new) in &placed {
            let at = blob_offset + new as usize;
            assert_eq!(
                blob_offset + align_up(sink.pos - blob_offset),
                at,
                "chunk {i} is not where the relayout placed it"
            );
            sink.pad_to(at)?;
            blob.read_chunk(i as usize, &mut chunk);
            sink.write(&chunk)?;
        }
        if let Some(e) = blob.take_error() {
            return Err(e);
        }
        sink.pad_to(blob_offset + blob_len)?;
        drop((blob, chunk, placed));
        if audio_len != 0 {
            sink.pad_to(audio_offset)?;
            match late_audio {
                Some(len) => {
                    let start = sink.pos;
                    let written = make_audio(&mut sink)?;
                    assert_eq!(written, len, "late audio section length");
                    assert_eq!(sink.pos - start, len, "late audio bytes written");
                }
                None => sink.write(&audio)?,
            }
        }
        if !tables.is_empty() {
            sink.pad_to(tables_offset)?;
            sink.write(&tables)?;
        }
        Ok(sink.pos)
    }

    pub fn mesh_count(&self) -> usize {
        self.meshes.len()
    }
    pub fn texture_count(&self) -> usize {
        self.textures.len()
    }
    pub fn stage_count(&self) -> usize {
        self.stages.len()
    }
    pub fn mat_anim_count(&self) -> usize {
        self.mat_anims.len()
    }
    pub fn blob_len(&self) -> usize {
        self.blob.len()
    }

    /// How many [`Self::push_blob`] chunks the blob holds.
    pub fn chunk_count(&self) -> usize {
        self.chunks.len()
    }

    /// The blob store's bytes held, and the chunks' raw bytes (RE-588).
    pub fn blob_held(&self) -> (usize, usize) {
        (self.blob.held(), self.blob.raw_bytes())
    }

    /// Gives back the descriptor tables' growth slack (up to half of each,
    /// from capacity doubling), keeping 1/32 headroom for later additions
    /// (RE-588: the on-device build's peak). Changes no output.
    pub fn trim_descriptors(&mut self) {
        fn trim<T>(v: &mut Vec<T>) {
            v.shrink_to(v.len() + v.len() / 32);
        }
        trim(&mut self.meshes);
        trim(&mut self.prims);
        trim(&mut self.textures);
        trim(&mut self.objects);
        trim(&mut self.nodes);
        trim(&mut self.anims);
        trim(&mut self.anim_joints);
        trim(&mut self.stages);
        trim(&mut self.lines);
        trim(&mut self.coll_vertices);
        trim(&mut self.points);
        trim(&mut self.fighters);
        trim(&mut self.fighter_shades);
        trim(&mut self.mat_anims);
        trim(&mut self.mat_anim_palettes);
        trim(&mut self.costume_overrides);
        trim(&mut self.particle_banks);
        trim(&mut self.particle_scripts);
        trim(&mut self.particle_textures);
        trim(&mut self.lod_blends);
        trim(&mut self.sprites);
        trim(&mut self.texture_parts);
        trim(&mut self.fighter_models);
        trim(&mut self.chunks);
    }
}

// ---------------------------------------------------------------------------
// Reader (no_std, zero-copy)
// ---------------------------------------------------------------------------

/// Why a pack could not be read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackError {
    TooSmall,
    BadMagic(u32),
    BadVersion(u32),
    /// A descriptor pointed outside the blob region.
    OutOfBounds,
}

/// Byte offsets of the pack's tables (`Pack::open`).
#[derive(Debug, Clone, Copy, Default)]
struct TableOffsets {
    mesh_table: usize,
    prim_table: usize,
    texture_table: usize,
    object_table: usize,
    node_table: usize,
    stage_table: usize,
    anim_table: usize,
    anim_joint_table: usize,
    mat_anim_table: usize,
    mat_anim_palette_table: usize,
    costume_override_table: usize,
    particle_bank_table: usize,
    particle_script_table: usize,
    particle_texture_table: usize,
    lod_blend_table: usize,
    sprite_table: usize,
    texture_part_table: usize,
    fighter_model_table: usize,
    file_table: usize,
    line_table: usize,
    coll_vertex_table: usize,
    point_table: usize,
    fighter_table: usize,
}

/// The bytes a runtime must hold for every scene (header, tables and
/// shared blob region; RE-475), from a pack file's first
/// [`Header::SIZE`] bytes; `None` for another version's header.
pub fn resident_len(head: &[u8]) -> Option<usize> {
    if head.len() < Header::SIZE || u32_at(head, 0) != MAGIC || u32_at(head, 4) != VERSION {
        return None;
    }
    Some(u32_at(head, 20) as usize + u32_at(head, 104) as usize)
}

/// What a file at a pack search path holds, from its first
/// [`Header::SIZE`] bytes and its length: the boot's gate in front of the
/// first-launch installer (RE-588), read without allocating.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PackState {
    /// This build's version, every section inside the file.
    Ok,
    /// No pack magic.
    NotAPack,
    /// Another build's pack.
    Stale { version: u32 },
    /// Shorter than its header says: a copy cut short.
    Truncated { len: u64, expected: u64 },
}

/// The file length a pack's header implies: the end of its last section
/// (blob, audio, `TABLES`). `None` for another version's header.
pub fn pack_len(head: &[u8]) -> Option<u64> {
    if head.len() < Header::SIZE || u32_at(head, 0) != MAGIC || u32_at(head, 4) != VERSION {
        return None;
    }
    let end = |at: usize| u64::from(u32_at(head, at)) + u64::from(u32_at(head, at + 4));
    Some(end(20).max(end(116)).max(end(124)))
}

/// [`PackState`] of a file of `file_len` bytes starting with `head` (up
/// to [`Header::SIZE`] bytes).
pub fn pack_state(head: &[u8], file_len: u64) -> PackState {
    let short = PackState::Truncated {
        len: file_len,
        expected: Header::SIZE as u64,
    };
    if head.len() < 8 {
        return if head.len() >= 4 && u32_at(head, 0) != MAGIC {
            PackState::NotAPack
        } else {
            short
        };
    }
    if u32_at(head, 0) != MAGIC {
        return PackState::NotAPack;
    }
    let version = u32_at(head, 4);
    if version != VERSION {
        return PackState::Stale { version };
    }
    match pack_len(head) {
        None => short,
        Some(expected) if file_len < expected => PackState::Truncated {
            len: file_len,
            expected,
        },
        Some(_) => PackState::Ok,
    }
}

/// Where the pack's audio section lies in the file: `(offset, len)`, read
/// from a header buffer like [`resident_len`]. The section is loaded once at
/// boot and stays resident (D-049). `None` for another version's header or
/// a pack built without audio.
pub fn audio_range(head: &[u8]) -> Option<(usize, usize)> {
    if head.len() < Header::SIZE || u32_at(head, 0) != MAGIC || u32_at(head, 4) != VERSION {
        return None;
    }
    let len = u32_at(head, 120) as usize;
    (len != 0).then(|| (u32_at(head, 116) as usize, len))
}

/// Where the pack's `TABLES` section lies in the file: `(offset, len)`, read
/// from a header buffer like [`audio_range`]. The section is loaded once at
/// boot and stays resident (`ssb_tables::install`). `None` for another
/// version's header or a pack built without it.
pub fn tables_range(head: &[u8]) -> Option<(usize, usize)> {
    if head.len() < Header::SIZE || u32_at(head, 0) != MAGIC || u32_at(head, 4) != VERSION {
        return None;
    }
    let len = u32_at(head, 128) as usize;
    (len != 0).then(|| (u32_at(head, 124) as usize, len))
}

/// The `TABLES` section's file alignment: a cache line, so the boot read
/// lands in an aligned buffer and 4-byte tables are read in place.
pub const TABLES_ALIGN: usize = 64;

/// The audio section's file alignment: a streamed page
/// (`ssb_engine::audio::stream::PAGE`), so every page read starts on a
/// sector and stays in one 32 KiB cluster (RE-573); also a cache line, so
/// the boot read lands in an aligned buffer without a copy.
pub const AUDIO_ALIGN: usize = ssb_engine::audio::stream::PAGE;

/// Zero-copy view over a loaded pack.
///
/// Borrows the buffer; every accessor returns slices into it, so the renderer
/// can hand pointers straight to the GE.
pub struct Pack<'a> {
    data: &'a [u8],
    mesh_count: u32,
    prim_count: u32,
    texture_count: u32,
    object_count: u32,
    node_count: u32,
    stage_count: u32,
    line_count: u32,
    coll_vertex_count: u32,
    point_count: u32,
    fighter_count: u32,
    anim_count: u32,
    anim_joint_count: u32,
    mat_anim_count: u32,
    mat_anim_palette_count: u32,
    costume_override_count: u32,
    particle_bank_count: u32,
    particle_script_count: u32,
    particle_texture_count: u32,
    lod_blend_count: u32,
    sprite_count: u32,
    texture_part_count: u32,
    fighter_model_count: u32,
    shared_len: u32,
    file_count: u32,
    file_dep_count: u32,
    blob_offset: usize,
    blob_len: usize,
    /// How many leading animation rows are in `(fighter, slot)` order, so
    /// [`Pack::fighter_anim`] can binary-search them (RE-469).
    anim_sorted: u32,
    tables: TableOffsets,
    /// The unsorted animation rows after `anim_sorted`, by `(fighter, slot,
    /// row)`: built on the first special-row lookup (RE-470).
    anim_tail: core::cell::OnceCell<alloc::vec::Vec<u32>>,
    /// The sprite table's lookup index, built on the first lookup of a pack
    /// with [`SPRITE_INDEX_MIN`] sprites or more (RE-470).
    sprite_index: core::cell::OnceCell<SpriteIndex>,
}

/// Unsorted animation tails at least this long are indexed (`anim_tail`).
const ANIM_TAIL_INDEX_MIN: u32 = 64;

/// Sprite tables at least this long get a [`SpriteIndex`]; shorter ones (the
/// per-scene menu packs, opened every frame) are scanned.
const SPRITE_INDEX_MIN: u32 = 64;

/// Row numbers of a pack's sprite table, for lookups that agree with a scan
/// in table order. The battle HUD looks up a dozen sprites a frame, and a
/// scan of the main pack's 903 rows cost a PSP about 0.2 ms a lookup.
struct SpriteIndex {
    /// Every row, by `(source_file, source_offset, row)`.
    by_source: alloc::vec::Vec<u16>,
    /// The rows with a role ([`SpriteDesc::ROLE_NONE`] excluded), in table
    /// order.
    roles: alloc::vec::Vec<u16>,
    /// Recent answers of [`Pack::sprite`] and [`Pack::fighter_sprite`]:
    /// the battle HUD asks the same two dozen every frame, and each search
    /// cost a PSP about 4.5 us (RE-585 item 52).
    /// Each slot `[key0, key1, row]` ([`sprite_memo`]).
    /// Boxed: [`Pack`] stays the same size.
    memo: alloc::boxed::Box<[core::cell::Cell<[u32; 3]>]>,
}

/// Slots in [`SpriteIndex`]'s memo; a power of two.
const SPRITE_MEMO_SLOTS: usize = 128;
/// A memo key's first word for [`Pack::fighter_sprite`]; a [`Pack::sprite`]
/// key's is its file, below this.
const SPRITE_MEMO_FIGHTER: u32 = 0x8000_0000;
/// A memo slot's row when the lookup found none.
const SPRITE_MEMO_NONE: u32 = u32::MAX;
/// An empty memo slot: a key no lookup makes ([`Pack::fighter_sprite`] keys
/// have a second word of 0).
const SPRITE_MEMO_EMPTY: [u32; 3] = [SPRITE_MEMO_FIGHTER, u32::MAX, SPRITE_MEMO_NONE];

/// The row `find` gives for `key`, remembered in `index`: the same answer,
/// found once while the slot keeps it. Plain arrays and a free function:
/// a new `impl` block (a derive too) renumbers the symbols of every later
/// one, and the link pins go by symbol (RE-585 item 48).
fn sprite_memo(
    index: &SpriteIndex,
    key: [u32; 2],
    find: impl FnOnce() -> Option<u32>,
) -> Option<u32> {
    let hash = key[0].wrapping_mul(0x9E37_79B9) ^ key[1].wrapping_mul(0x85EB_CA6B);
    let slot = &index.memo[(hash >> 16) as usize & (SPRITE_MEMO_SLOTS - 1)];
    let [k0, k1, m] = slot.get();
    if [k0, k1] == key {
        return (m != SPRITE_MEMO_NONE).then_some(m);
    }
    let row = find();
    slot.set([key[0], key[1], row.unwrap_or(SPRITE_MEMO_NONE)]);
    row
}

/// Sorts `rows` by `key`, a total order. A shell sort rather than
/// `sort_unstable_by_key`, whose two instantiations here added 35 KB of code
/// for indexes built once (RE-470).
fn shell_sort_by_key<T: Copy, K: Ord>(rows: &mut [T], key: impl Fn(T) -> K) {
    const GAPS: [usize; 8] = [701, 301, 132, 57, 23, 10, 4, 1];
    for gap in GAPS {
        for i in gap..rows.len() {
            let row = rows[i];
            let k = key(row);
            let mut j = i;
            while j >= gap && key(rows[j - gap]) > k {
                rows[j] = rows[j - gap];
                j -= gap;
            }
            rows[j] = row;
        }
    }
}

/// A little-endian word, `None` past the end.
fn le32(d: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(at..at + 4)?.try_into().ok()?))
}

/// Restart row `k` of a [`MatAnimWindowHeader`] window.
fn mat_anim_restart_row(
    window: &[u8],
    h: &MatAnimWindowHeader,
    k: usize,
) -> Option<MatAnimRestart> {
    let at = h.restarts_at() + k * MatAnimRestart::SIZE;
    Some(MatAnimRestart {
        table: le32(window, at)?,
        subs: le32(window, at + 4)?,
        node: le32(window, at + 8)?,
        sub: le32(window, at + 12)?,
        script: le32(window, at + 16)?,
    })
}

// One bounds check per word rather than one per byte: these reads are in
// every per-frame table lookup (RE-470).
fn u32_at(d: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(d[at..at + 4].try_into().unwrap())
}
fn u16_at(d: &[u8], at: usize) -> u16 {
    u16::from_le_bytes(d[at..at + 2].try_into().unwrap())
}
fn i16_at(d: &[u8], at: usize) -> i16 {
    u16_at(d, at) as i16
}
fn extent_at(d: &[u8], at: usize) -> Extent {
    Extent {
        top: i16_at(d, at),
        bottom: i16_at(d, at + 2),
        right: i16_at(d, at + 4),
        left: i16_at(d, at + 6),
    }
}
fn f32_at(d: &[u8], at: usize) -> f32 {
    f32::from_bits(u32_at(d, at))
}

impl<'a> Pack<'a> {
    /// Validates the header and table bounds. Cheap: no per-asset work.
    pub fn open(data: &'a [u8]) -> Result<Pack<'a>, PackError> {
        if data.len() < Header::SIZE {
            return Err(PackError::TooSmall);
        }
        let magic = u32_at(data, 0);
        if magic != MAGIC {
            return Err(PackError::BadMagic(magic));
        }
        let version = u32_at(data, 4);
        if version != VERSION {
            return Err(PackError::BadVersion(version));
        }

        let mesh_count = u32_at(data, 8);
        let prim_count = u32_at(data, 12);
        let texture_count = u32_at(data, 16);
        let blob_offset = u32_at(data, 20) as usize;
        let blob_len = u32_at(data, 24) as usize;
        let object_count = u32_at(data, 28);
        let node_count = u32_at(data, 32);
        let stage_count = u32_at(data, 36);
        let line_count = u32_at(data, 40);
        let coll_vertex_count = u32_at(data, 44);
        let point_count = u32_at(data, 48);
        let fighter_count = u32_at(data, 52);
        let anim_count = u32_at(data, 56);
        let anim_joint_count = u32_at(data, 60);
        let mat_anim_count = u32_at(data, 64);
        let mat_anim_palette_count = u32_at(data, 68);
        let costume_override_count = u32_at(data, 72);
        let particle_bank_count = u32_at(data, 76);
        let particle_script_count = u32_at(data, 80);
        let particle_texture_count = u32_at(data, 84);
        let lod_blend_count = u32_at(data, 88);
        let sprite_count = u32_at(data, 92);
        let texture_part_count = u32_at(data, 96);
        let fighter_model_count = u32_at(data, 100);
        let shared_len = u32_at(data, 104);
        let file_count = u32_at(data, 108);
        let file_dep_count = u32_at(data, 112);

        let tables_end = Header::SIZE
            + mesh_count as usize * MeshDesc::SIZE
            + prim_count as usize * PrimDesc::SIZE
            + texture_count as usize * TextureDesc::SIZE
            + object_count as usize * ObjectDesc::SIZE
            + node_count as usize * NodeDesc::SIZE
            + stage_count as usize * StageDesc::SIZE
            + line_count as usize * LineDesc::SIZE
            + coll_vertex_count as usize * CollisionVertex::SIZE
            + point_count as usize * MapPoint::SIZE
            + fighter_count as usize * FighterDesc::SIZE
            + anim_count as usize * AnimDesc::SIZE
            + anim_joint_count as usize * AnimJoint::SIZE
            + mat_anim_count as usize * MatAnimDesc::SIZE
            + mat_anim_palette_count as usize * MatAnimPalette::SIZE
            + costume_override_count as usize * CostumeOverride::SIZE
            + particle_bank_count as usize * ParticleBankDesc::SIZE
            + particle_script_count as usize * ParticleScriptDesc::SIZE
            + particle_texture_count as usize * ParticleTextureDesc::SIZE
            + lod_blend_count as usize * LodBlendDesc::SIZE
            + sprite_count as usize * SpriteDesc::SIZE
            + texture_part_count as usize * TexturePartDesc::SIZE
            + fighter_model_count as usize * FighterModelDesc::SIZE
            + file_count as usize * FileDesc::SIZE
            + file_dep_count as usize * 2;

        // The runtime holds only the tables and the shared bytes; the
        // archive files' bytes are read per scene (RE-475, `residency`).
        if blob_offset < tables_end
            || shared_len as usize > blob_len
            || blob_offset.saturating_add(shared_len as usize) > data.len()
        {
            return Err(PackError::OutOfBounds);
        }

        let mut pack = Pack {
            data,
            mesh_count,
            prim_count,
            texture_count,
            object_count,
            node_count,
            stage_count,
            line_count,
            coll_vertex_count,
            point_count,
            fighter_count,
            anim_count,
            anim_joint_count,
            mat_anim_count,
            mat_anim_palette_count,
            costume_override_count,
            particle_bank_count,
            particle_script_count,
            particle_texture_count,
            lod_blend_count,
            sprite_count,
            texture_part_count,
            fighter_model_count,
            shared_len,
            file_count,
            file_dep_count,
            blob_offset,
            blob_len,
            anim_sorted: 0,
            tables: TableOffsets::default(),
            anim_tail: core::cell::OnceCell::new(),
            sprite_index: core::cell::OnceCell::new(),
        };
        pack.tables = TableOffsets {
            mesh_table: pack.compute_mesh_table(),
            prim_table: pack.compute_prim_table(),
            texture_table: pack.compute_texture_table(),
            object_table: pack.compute_object_table(),
            node_table: pack.compute_node_table(),
            stage_table: pack.compute_stage_table(),
            anim_table: pack.compute_anim_table(),
            anim_joint_table: pack.compute_anim_joint_table(),
            mat_anim_table: pack.compute_mat_anim_table(),
            mat_anim_palette_table: pack.compute_mat_anim_palette_table(),
            costume_override_table: pack.compute_costume_override_table(),
            particle_bank_table: pack.compute_particle_bank_table(),
            particle_script_table: pack.compute_particle_script_table(),
            particle_texture_table: pack.compute_particle_texture_table(),
            lod_blend_table: pack.compute_lod_blend_table(),
            sprite_table: pack.compute_sprite_table(),
            texture_part_table: pack.compute_texture_part_table(),
            fighter_model_table: pack.compute_fighter_model_table(),
            file_table: pack.compute_file_table(),
            line_table: pack.compute_line_table(),
            coll_vertex_table: pack.compute_coll_vertex_table(),
            point_table: pack.compute_point_table(),
            fighter_table: pack.compute_fighter_table(),
        };
        pack.anim_sorted = pack.anim_sorted_prefix();
        Ok(pack)
    }

    /// An animation row's `(fighter, slot)`.
    fn anim_key(&self, i: u32) -> (u32, u32) {
        let at = self.anim_table() + i as usize * AnimDesc::SIZE;
        (u32_at(self.data, at), u32_at(self.data, at + 4))
    }

    /// The length of the animation table's prefix in non-decreasing
    /// `(fighter, slot)` order. `romtool` writes the fighters' rows in that
    /// order and the special rows (`AnimDesc::GROUND` and the rest) after
    /// them.
    fn anim_sorted_prefix(&self) -> u32 {
        let mut i = 1;
        while i < self.anim_count && self.anim_key(i - 1) <= self.anim_key(i) {
            i += 1;
        }
        i.min(self.anim_count)
    }

    pub fn mesh_count(&self) -> u32 {
        self.mesh_count
    }
    pub fn texture_count(&self) -> u32 {
        self.texture_count
    }
    pub fn object_count(&self) -> u32 {
        self.object_count
    }
    pub fn node_count(&self) -> u32 {
        self.node_count
    }
    pub fn stage_count(&self) -> u32 {
        self.stage_count
    }
    /// Collision polylines across every stage.
    pub fn line_count(&self) -> u32 {
        self.line_count
    }
    pub fn coll_vertex_count(&self) -> u32 {
        self.coll_vertex_count
    }
    pub fn point_count(&self) -> u32 {
        self.point_count
    }
    /// Characters whose constants are in the pack.
    pub fn fighter_count(&self) -> u32 {
        self.fighter_count
    }
    /// Animations in the pack: 189 from a full ROM, seven per fighter.
    pub fn anim_count(&self) -> u32 {
        self.anim_count
    }
    pub fn anim_joint_count(&self) -> u32 {
        self.anim_joint_count
    }
    /// Animated palette tables: one per `PaletteID`-cycling material
    /// animation script found (RE-089/RE-090/RE-091).
    pub fn mat_anim_count(&self) -> u32 {
        self.mat_anim_count
    }
    pub fn mat_anim_palette_count(&self) -> u32 {
        self.mat_anim_palette_count
    }
    /// Per-(node, costume) mesh substitutions (RE-098).
    pub fn costume_override_count(&self) -> u32 {
        self.costume_override_count
    }
    pub fn particle_bank_count(&self) -> u32 {
        self.particle_bank_count
    }
    pub fn particle_script_count(&self) -> u32 {
        self.particle_script_count
    }
    pub fn particle_texture_count(&self) -> u32 {
        self.particle_texture_count
    }
    /// Total primitives: one GE draw call each, so this is the pack's draw-call
    /// budget if every mesh were on screen at once.
    pub fn prim_count(&self) -> u32 {
        self.prim_count
    }

    // Table offsets, computed once in `open` (RE-470): each is the sum of
    // every earlier table's size, and the accessors read one every call.
    fn mesh_table(&self) -> usize {
        self.tables.mesh_table
    }
    fn prim_table(&self) -> usize {
        self.tables.prim_table
    }
    fn texture_table(&self) -> usize {
        self.tables.texture_table
    }
    fn object_table(&self) -> usize {
        self.tables.object_table
    }
    fn node_table(&self) -> usize {
        self.tables.node_table
    }
    fn stage_table(&self) -> usize {
        self.tables.stage_table
    }
    fn anim_table(&self) -> usize {
        self.tables.anim_table
    }
    fn anim_joint_table(&self) -> usize {
        self.tables.anim_joint_table
    }
    fn mat_anim_table(&self) -> usize {
        self.tables.mat_anim_table
    }
    fn mat_anim_palette_table(&self) -> usize {
        self.tables.mat_anim_palette_table
    }
    fn costume_override_table(&self) -> usize {
        self.tables.costume_override_table
    }
    fn particle_bank_table(&self) -> usize {
        self.tables.particle_bank_table
    }
    fn particle_script_table(&self) -> usize {
        self.tables.particle_script_table
    }
    fn particle_texture_table(&self) -> usize {
        self.tables.particle_texture_table
    }
    fn lod_blend_table(&self) -> usize {
        self.tables.lod_blend_table
    }
    fn sprite_table(&self) -> usize {
        self.tables.sprite_table
    }
    fn texture_part_table(&self) -> usize {
        self.tables.texture_part_table
    }
    fn fighter_model_table(&self) -> usize {
        self.tables.fighter_model_table
    }
    fn line_table(&self) -> usize {
        self.tables.line_table
    }
    fn coll_vertex_table(&self) -> usize {
        self.tables.coll_vertex_table
    }
    fn point_table(&self) -> usize {
        self.tables.point_table
    }
    fn fighter_table(&self) -> usize {
        self.tables.fighter_table
    }

    fn compute_mesh_table(&self) -> usize {
        Header::SIZE
    }
    fn compute_prim_table(&self) -> usize {
        self.compute_mesh_table() + self.mesh_count as usize * MeshDesc::SIZE
    }
    fn compute_texture_table(&self) -> usize {
        self.compute_prim_table() + self.prim_count as usize * PrimDesc::SIZE
    }
    fn compute_object_table(&self) -> usize {
        self.compute_texture_table() + self.texture_count as usize * TextureDesc::SIZE
    }
    fn compute_node_table(&self) -> usize {
        self.compute_object_table() + self.object_count as usize * ObjectDesc::SIZE
    }
    fn compute_stage_table(&self) -> usize {
        self.compute_node_table() + self.node_count as usize * NodeDesc::SIZE
    }
    fn compute_anim_table(&self) -> usize {
        self.compute_fighter_table() + self.fighter_count as usize * FighterDesc::SIZE
    }
    fn compute_anim_joint_table(&self) -> usize {
        self.compute_anim_table() + self.anim_count as usize * AnimDesc::SIZE
    }
    fn compute_mat_anim_table(&self) -> usize {
        self.compute_anim_joint_table() + self.anim_joint_count as usize * AnimJoint::SIZE
    }
    fn compute_mat_anim_palette_table(&self) -> usize {
        self.compute_mat_anim_table() + self.mat_anim_count as usize * MatAnimDesc::SIZE
    }
    fn compute_costume_override_table(&self) -> usize {
        self.compute_mat_anim_palette_table()
            + self.mat_anim_palette_count as usize * MatAnimPalette::SIZE
    }
    fn compute_particle_bank_table(&self) -> usize {
        self.compute_costume_override_table()
            + self.costume_override_count as usize * CostumeOverride::SIZE
    }
    fn compute_particle_script_table(&self) -> usize {
        self.compute_particle_bank_table()
            + self.particle_bank_count as usize * ParticleBankDesc::SIZE
    }
    fn compute_particle_texture_table(&self) -> usize {
        self.compute_particle_script_table()
            + self.particle_script_count as usize * ParticleScriptDesc::SIZE
    }
    fn compute_lod_blend_table(&self) -> usize {
        self.compute_particle_texture_table()
            + self.particle_texture_count as usize * ParticleTextureDesc::SIZE
    }
    fn compute_sprite_table(&self) -> usize {
        self.compute_lod_blend_table() + self.lod_blend_count as usize * LodBlendDesc::SIZE
    }
    fn compute_texture_part_table(&self) -> usize {
        self.compute_sprite_table() + self.sprite_count as usize * SpriteDesc::SIZE
    }
    fn compute_fighter_model_table(&self) -> usize {
        self.compute_texture_part_table() + self.texture_part_count as usize * TexturePartDesc::SIZE
    }
    fn compute_file_table(&self) -> usize {
        self.compute_fighter_model_table()
            + self.fighter_model_count as usize * FighterModelDesc::SIZE
    }

    /// The bytes a runtime must hold for every scene: the header, the
    /// tables and the shared blob region (RE-475). The archive files'
    /// bytes after them are read per scene.
    pub fn resident_len(&self) -> usize {
        self.blob_offset + self.shared_len as usize
    }

    /// Where the blob region starts in the file.
    pub fn blob_start(&self) -> usize {
        self.blob_offset
    }

    /// The `TABLES` section ([`tables_range`]) when the buffer holds it (a
    /// whole pack, on the host); `None` otherwise.
    pub fn tables(&self) -> Option<&'a [u8]> {
        let (at, len) = tables_range(self.data)?;
        self.data.get(at..at.checked_add(len)?)
    }

    /// The shared blob region's length (RE-475).
    pub fn shared_len(&self) -> u32 {
        self.shared_len
    }

    /// The first byte of the buffer the pack was opened on: which pack this
    /// is, for a cache of what its lookups found.
    pub fn base(&self) -> *const u8 {
        self.data.as_ptr()
    }

    /// Archive files with bytes or dependencies (RE-475).
    pub fn file_count(&self) -> u32 {
        self.file_count
    }

    /// The `i`th archive file, in file-ID order.
    pub fn file_at(&self, i: u32) -> Option<FileDesc> {
        if i >= self.file_count {
            return None;
        }
        let at = self.tables.file_table + i as usize * FileDesc::SIZE;
        let word = |k: usize| u32_at(self.data, at + 4 * k);
        Some(FileDesc {
            file: word(0),
            blob_start: word(1),
            len: word(2),
            first_dep: word(3),
            dep_count: word(4),
        })
    }

    /// Archive file `file`'s index in the file table.
    pub fn file_index(&self, file: u32) -> Option<u32> {
        let (mut lo, mut hi) = (0, self.file_count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let f = u32_at(
                self.data,
                self.tables.file_table + mid as usize * FileDesc::SIZE,
            );
            match f.cmp(&file) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// The file-table index of the archive file whose bytes hold blob
    /// offset `offset`, if any does.
    pub fn file_at_offset(&self, offset: u32) -> Option<u32> {
        // Starts ascend with the index; take the last start at or before it.
        let (mut lo, mut hi) = (0, self.file_count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let start = u32_at(
                self.data,
                self.tables.file_table + mid as usize * FileDesc::SIZE + 4,
            );
            if start <= offset {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut i = lo.checked_sub(1)?;
        // Empty files share their start with the next one.
        loop {
            let f = self.file_at(i)?;
            if f.len > 0 {
                return (offset < f.blob_start + f.len).then_some(i);
            }
            i = i.checked_sub(1)?;
        }
    }

    /// Dependency `k` of the file table's entry `f`.
    pub fn file_dep(&self, f: &FileDesc, k: u32) -> Option<u32> {
        if k >= f.dep_count || f.first_dep + k >= self.file_dep_count {
            return None;
        }
        let at = self.tables.file_table
            + self.file_count as usize * FileDesc::SIZE
            + (f.first_dep + k) as usize * 2;
        Some(u32::from(u16::from_le_bytes([
            self.data[at],
            self.data[at + 1],
        ])))
    }

    /// Fighter `kind`'s high- and low-detail objects (RE-426).
    pub fn fighter_model(&self, kind: u32) -> Option<FighterModelDesc> {
        (0..self.fighter_model_count).find_map(|i| {
            let at = self.fighter_model_table() + i as usize * FighterModelDesc::SIZE;
            (u32_at(self.data, at) == kind).then(|| FighterModelDesc {
                kind,
                high: u32_at(self.data, at + 4),
                low: u32_at(self.data, at + 8),
            })
        })
    }
    fn compute_line_table(&self) -> usize {
        self.compute_stage_table() + self.stage_count as usize * StageDesc::SIZE
    }
    fn compute_coll_vertex_table(&self) -> usize {
        self.compute_line_table() + self.line_count as usize * LineDesc::SIZE
    }
    fn compute_point_table(&self) -> usize {
        self.compute_coll_vertex_table() + self.coll_vertex_count as usize * CollisionVertex::SIZE
    }
    fn compute_fighter_table(&self) -> usize {
        self.compute_point_table() + self.point_count as usize * MapPoint::SIZE
    }

    /// One character's constants, by `FTKind` ordinal.
    pub fn fighter(&self, i: u32) -> Option<FighterDesc> {
        if i >= self.fighter_count {
            return None;
        }
        let at = self.fighter_table() + i as usize * FighterDesc::SIZE;
        let mut s = [0.0f32; SCALARS];
        for (k, v) in s.iter_mut().enumerate() {
            *v = f32_at(self.data, at + 20 + k * 4);
        }
        Some(fighter_from_parts(
            u32_at(self.data, at),
            u32_at(self.data, at + 4),
            u32_at(self.data, at + 8),
            u32_at(self.data, at + 12) as i32,
            u32_at(self.data, at + 16),
            u32_at(self.data, at + 220),
            s,
        ))
    }

    /// Fighter `i`'s colours, read alone: a draw needs 16 bytes, not the
    /// whole [`FighterDesc`] on its stack.
    pub fn fighter_shade(&self, i: u32) -> Option<FighterShade> {
        if i >= self.fighter_count {
            return None;
        }
        let at = self.fighter_table() + i as usize * FighterDesc::SIZE + 224;
        Some(core::array::from_fn(|c| {
            let o = at + c * 4;
            [
                self.data[o],
                self.data[o + 1],
                self.data[o + 2],
                self.data[o + 3],
            ]
        }))
    }

    /// [`Pack::anim`]`(i)`'s `fighter` alone: a scan of the whole table
    /// for a few keys decodes only the rows it keeps (RE-476).
    pub fn anim_fighter(&self, i: u32) -> Option<u32> {
        if i >= self.anim_count {
            return None;
        }
        Some(u32_at(
            self.data,
            self.anim_table() + i as usize * AnimDesc::SIZE,
        ))
    }

    /// One animation, by index into the animation table.
    pub fn anim(&self, i: u32) -> Option<AnimDesc> {
        if i >= self.anim_count {
            return None;
        }
        let at = self.anim_table() + i as usize * AnimDesc::SIZE;
        Some(AnimDesc {
            fighter: u32_at(self.data, at),
            slot: u32_at(self.data, at + 4),
            source_file: u32_at(self.data, at + 8),
            frames: u32_at(self.data, at + 12),
            first_joint: u32_at(self.data, at + 16),
            joint_count: u32_at(self.data, at + 20),
            script_offset: u32_at(self.data, at + 24),
            script_len: u32_at(self.data, at + 28),
        })
    }

    /// The animation a fighter plays for a movement status, if the pack has it.
    ///
    /// This table is ordered but sparse: the original motion tables contain
    /// null placeholders where a character lacks a move (for example Kirby's
    /// aerial jump), and the pack does not emit rows for those placeholders.
    /// Scan for the exact pair instead of treating `fighter * slots + slot` as
    /// an index (RE-171).
    pub fn fighter_anim(&self, fighter: u32, slot: u32) -> Option<AnimDesc> {
        if slot >= crate::anim::SLOT_COUNT as u32 {
            return None;
        }
        self.anim_row(fighter, slot, false)
    }

    /// The first (`last == false`) or last row keyed `(fighter, slot)`, as a
    /// scan of the whole table in order finds it: a binary search of the
    /// sorted prefix and a scan of the unsorted rows after it. The special
    /// rows ([`AnimDesc::STAGE`] and the rest) are looked up every frame, and
    /// a scan of all 6,311 rows cost a PSP about 4 ms a call (RE-470).
    /// The unsorted rows after the sorted prefix, by key then table order.
    fn anim_tail(&self) -> &alloc::vec::Vec<u32> {
        self.anim_tail.get_or_init(|| {
            let mut rows: alloc::vec::Vec<u32> = (self.anim_sorted..self.anim_count).collect();
            shell_sort_by_key(&mut rows, |i| (self.anim_key(i), i));
            rows
        })
    }

    /// Builds the lookup indexes the first sprite or special-animation
    /// lookup would otherwise build, so a game can pay for them while it
    /// loads rather than in the frame that first needs them: 2 ms of a
    /// battle's first frame under PPSSPP (RE-471). Lookups return the same
    /// either way.
    pub fn build_indexes(&self) {
        let _ = self.sprite_index();
        if self.anim_count - self.anim_sorted >= ANIM_TAIL_INDEX_MIN {
            let _ = self.anim_tail();
        }
    }

    fn anim_row(&self, fighter: u32, slot: u32, last: bool) -> Option<AnimDesc> {
        let key = (fighter, slot);
        // Lower bound, or upper bound for the last row.
        let (mut lo, mut hi) = (0, self.anim_sorted);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let k = self.anim_key(mid);
            if k < key || (last && k == key) {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let sorted = if last {
            lo.checked_sub(1).filter(|&i| self.anim_key(i) == key)
        } else {
            (lo < self.anim_sorted && self.anim_key(lo) == key).then_some(lo)
        };
        // A short tail (a per-scene pack's, opened every frame) is scanned
        // rather than indexed, so no frame allocates.
        if self.anim_count - self.anim_sorted < ANIM_TAIL_INDEX_MIN {
            let mut tail = self.anim_sorted..self.anim_count;
            let row = if last {
                tail.rev().find(|&i| self.anim_key(i) == key).or(sorted)
            } else {
                sorted.or_else(|| tail.find(|&i| self.anim_key(i) == key))
            };
            return row.and_then(|i| self.anim(i));
        }
        let tail = || {
            let rows = self.anim_tail();
            // The rows keyed `key`, in table order.
            let start = rows.partition_point(|&i| self.anim_key(i) < key);
            let end = start + rows[start..].partition_point(|&i| self.anim_key(i) == key);
            &rows[start..end]
        };
        let row = if last {
            tail().last().copied().or(sorted)
        } else {
            sorted.or_else(|| tail().first().copied())
        };
        row.and_then(|i| self.anim(i))
    }

    /// A fighter's shield pose for stick sector `sector` (RE-367).
    pub fn shield_pose(&self, fighter: u32, sector: u32) -> Option<AnimDesc> {
        if sector >= AnimDesc::SHIELD_SECTORS {
            return None;
        }
        let slot = fighter * AnimDesc::SHIELD_SECTORS + sector;
        self.anim_row(AnimDesc::SHIELD_POSE, slot, true)
    }

    /// The original fighter's `FTAttributes.translate_scales` vectors.
    pub fn fighter_translate_scales(&self, fighter: u32) -> Option<&'a [u8]> {
        let anim = self.anim_row(AnimDesc::TRANSLATE_SCALES, fighter, true)?;
        self.anim_script(&anim)
    }

    pub fn training_layout(&self) -> Option<&'a [u8]> {
        let a = self.anim_row(AnimDesc::TRAINING_LAYOUT, 0, true)?;
        self.anim_script(&a)
    }

    /// A stage's joint animation, if it has one.
    ///
    /// Scanned rather than indexed: fighter animations occupy a dense block
    /// keyed by `fighter * SLOT_COUNT + slot`, and stage entries are appended
    /// after it, so there is no arithmetic that finds them.
    pub fn stage_anim(&self, stage: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::STAGE, stage, false)
    }

    /// A stage controller object's animation, by `ground_obj::ANIMS` index.
    pub fn ground_anim(&self, anim: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::GROUND, anim, false)
    }

    /// A results-screen wipe animation in original descriptor-table order.
    pub fn transition_anim(&self, transition: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::TRANSITION, transition, false)
    }

    /// A weapon's DObj transform animation, by `AnimDesc::WEAPON_ANIM_*` key.
    pub fn weapon_anim(&self, slot: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::WEAPON, slot, false)
    }

    /// An item's DObj transform animation, by `AnimDesc::ITEM_ANIM_*` key.
    pub fn item_anim(&self, slot: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::ITEM, slot, false)
    }

    /// A Sector Z Arwing script, by slot.
    pub fn sector_anim(&self, slot: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::SECTOR, slot, false)
    }

    /// A manager effect's DObj transform animation in source inventory order.
    pub fn effect_anim(&self, effect: u32) -> Option<AnimDesc> {
        self.anim_row(AnimDesc::EFFECT, effect, false)
    }

    /// The object containing an absolute node index.
    ///
    /// Animation joints store absolute nodes, so generic object animations
    /// can recover the object they drive without adding another pack table.
    pub fn object_containing_node(&self, node: u32) -> Option<ObjectDesc> {
        (0..self.object_count)
            .filter_map(|i| self.object(i))
            .find(|object| {
                node >= object.first_node && node < object.first_node + object.node_count
            })
    }

    /// The object driven by a transition animation.
    pub fn transition_object(&self, anim: &AnimDesc) -> Option<ObjectDesc> {
        if anim.fighter != AnimDesc::TRANSITION {
            return None;
        }
        (0..anim.joint_count)
            .filter_map(|i| self.anim_joint(anim.first_joint + i))
            .find_map(|joint| {
                (joint.node != AnimJoint::NO_NODE)
                    .then(|| self.object_containing_node(joint.node))
                    .flatten()
            })
    }

    /// One joint entry, by absolute index.
    pub fn anim_joint(&self, i: u32) -> Option<AnimJoint> {
        if i >= self.anim_joint_count {
            return None;
        }
        let at = self.anim_joint_table() + i as usize * AnimJoint::SIZE;
        Some(AnimJoint {
            script: u32_at(self.data, at),
            node: u32_at(self.data, at + 4),
        })
    }

    /// The bytes of an animation's scripts, as `figatree` wants them.
    ///
    /// [`AnimJoint::script`] offsets index into this slice, so the caller can
    /// hand the two straight to [`crate::figatree::JointAnim::start`].
    pub fn anim_script(&self, a: &AnimDesc) -> Option<&'a [u8]> {
        self.blob(a.script_offset, a.script_len as usize)
    }

    /// One animated palette table, by index into [`Pack::mat_anim_count`].
    pub fn mat_anim(&self, i: u32) -> Option<MatAnimDesc> {
        if i >= self.mat_anim_count {
            return None;
        }
        let at = self.mat_anim_table() + i as usize * MatAnimDesc::SIZE;
        let mut textures = [TextureDesc::NO_ANIM; MatAnimDesc::MAX_TEXTURES];
        for (j, texture) in textures.iter_mut().enumerate() {
            *texture = u32_at(self.data, at + 32 + j * 4);
        }
        let mut base_tracks = [0; 10];
        for (j, track) in base_tracks.iter_mut().enumerate() {
            *track = u32_at(self.data, at + 64 + j * 4);
        }
        Some(MatAnimDesc {
            file_offset: u32_at(self.data, at),
            file_len: u32_at(self.data, at + 4),
            script: u32_at(self.data, at + 8),
            first_palette: u32_at(self.data, at + 12),
            palette_count: u32_at(self.data, at + 16),
            source_file: u32_at(self.data, at + 20),
            source_offset: u32_at(self.data, at + 24),
            texture_count: u32_at(self.data, at + 28),
            textures,
            base_tracks,
            uv_mode: u32_at(self.data, at + 104),
            uv_tile_params: [
                u32_at(self.data, at + 108),
                u32_at(self.data, at + 112),
                u32_at(self.data, at + 116),
            ],
            uv_half: [
                u32_at(self.data, at + 120),
                u32_at(self.data, at + 124),
                u32_at(self.data, at + 128),
            ],
        })
    }

    /// [`Pack::mat_anim`]`(i)`'s `script` alone, read from the entry's
    /// third word (RE-476).
    pub fn mat_anim_script_offset(&self, i: u32) -> Option<u32> {
        if i >= self.mat_anim_count {
            return None;
        }
        Some(u32_at(
            self.data,
            self.mat_anim_table() + i as usize * MatAnimDesc::SIZE + 8,
        ))
    }

    /// The bytes of a `MatAnimDesc`'s *whole source file* — [`MatAnimDesc::
    /// script`] is a byte offset into this slice, matching how
    /// [`crate::matanim::MaterialJoint::tick`] wants to be called.
    pub fn mat_anim_file(&self, a: &MatAnimDesc) -> Option<&'a [u8]> {
        self.blob(a.file_offset, a.file_len as usize)
    }

    /// [`Pack::mat_anim_file`] of [`Pack::mat_anim`]`(i)`, reading only the
    /// entry's first two words: the per-tick lookup of every animator,
    /// which needs no other field.
    pub fn mat_anim_file_at(&self, i: u32) -> Option<&'a [u8]> {
        if i >= self.mat_anim_count {
            return None;
        }
        let at = self.mat_anim_table() + i as usize * MatAnimDesc::SIZE;
        self.blob(u32_at(self.data, at), u32_at(self.data, at + 4) as usize)
    }

    /// The window offset of the script at source-file offset `source` of
    /// mat anim `i`'s file: every script a joint can start on is a root of
    /// its window ([`MatAnimWindowHeader`]); `None` for any other offset.
    pub fn mat_anim_script(&self, i: u32, source: u32) -> Option<u32> {
        let window = self.mat_anim_file_at(i)?;
        let h = MatAnimWindowHeader::read(window)?;
        let root = |k: usize| le32(window, MatAnimWindowHeader::SIZE + k * 8);
        let (mut lo, mut hi) = (0, h.root_count as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match root(mid)?.cmp(&source) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => {
                    return le32(window, MatAnimWindowHeader::SIZE + mid * 8 + 4);
                }
            }
        }
        None
    }

    /// `mobj_script(file, table, subs, node, sub)` of mat anim `i`'s file,
    /// resolved at pack time ([`MatAnimRestart`]), with `sub` its desc's
    /// `source_offset`: the source-file offset of the script node `node`'s
    /// `MObj` restarts on, or `None` where `mobj_script` gives `None`.
    pub fn mat_anim_restart(&self, i: u32, table: u32, subs: u32, node: usize) -> Option<u32> {
        let sub = self.mat_anim(i)?.source_offset;
        let window = self.mat_anim_file_at(i)?;
        let h = MatAnimWindowHeader::read(window)?;
        let key = (table, subs, u32::try_from(node).ok()?, sub);
        let row = |k: usize| mat_anim_restart_row(window, &h, k);
        let (mut lo, mut hi) = (0, h.restart_count as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let r = row(mid)?;
            match (r.table, r.subs, r.node, r.sub).cmp(&key) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Some(r.script),
            }
        }
        None
    }

    /// Mat anim `i`'s window roots, `(source offset, window offset)`.
    pub fn mat_anim_roots(&self, i: u32) -> impl Iterator<Item = (u32, u32)> + 'a {
        let window = self.mat_anim_file_at(i).unwrap_or(&[]);
        let n = MatAnimWindowHeader::read(window).map_or(0, |h| h.root_count as usize);
        (0..n).filter_map(move |k| {
            let at = MatAnimWindowHeader::SIZE + k * 8;
            Some((le32(window, at)?, le32(window, at + 4)?))
        })
    }

    /// The source-file offset of mat anim `i`'s own script
    /// ([`MatAnimDesc::script`] is its window offset).
    pub fn mat_anim_source_script(&self, i: u32) -> Option<u32> {
        let script = self.mat_anim(i)?.script;
        self.mat_anim_roots(i)
            .find(|&(_, packed)| packed == script)
            .map(|(source, _)| source)
    }

    /// Mat anim `i`'s window's restart rows.
    pub fn mat_anim_restarts(&self, i: u32) -> impl Iterator<Item = MatAnimRestart> + 'a {
        let window = self.mat_anim_file_at(i).unwrap_or(&[]);
        let h = MatAnimWindowHeader::read(window);
        let n = h.map_or(0, |h| h.restart_count as usize);
        (0..n).filter_map(move |k| mat_anim_restart_row(window, h.as_ref()?, k))
    }

    /// One resolved palette variant, by absolute index (see
    /// [`MatAnimDesc::first_palette`]/[`MatAnimDesc::palette_count`]).
    pub fn mat_anim_palette(&self, i: u32) -> Option<MatAnimPalette> {
        if i >= self.mat_anim_palette_count {
            return None;
        }
        let at = self.mat_anim_palette_table() + i as usize * MatAnimPalette::SIZE;
        Some(MatAnimPalette {
            palette_offset: u32_at(self.data, at),
            palette_len: u32_at(self.data, at + 4),
        })
    }

    /// A resolved palette variant's own CLUT bytes, ready for
    /// `sceGuClutLoad`.
    pub fn mat_anim_palette_data(&self, p: &MatAnimPalette) -> Option<&'a [u8]> {
        self.blob(p.palette_offset, p.palette_len as usize * 4)
    }

    /// [`MODELPART_FLAGS_BASE`]: global node `node`'s flags while it shows
    /// model part `part`, 0 where none were stored. `rows` is the node's
    /// [`Pack::costume_rows`].
    pub fn modelpart_flags_in(&self, rows: core::ops::Range<u32>, node: u32, part: u32) -> u8 {
        self.costume_mesh_in(rows, node, modelpart_flags_key(part))
            .map_or(0, |f| f as u8)
    }

    /// One costume-override entry, by index (RE-098).
    pub fn costume_override(&self, i: u32) -> Option<CostumeOverride> {
        if i >= self.costume_override_count {
            return None;
        }
        let at = self.costume_override_table() + i as usize * CostumeOverride::SIZE;
        Some(CostumeOverride {
            node: u32_at(self.data, at),
            costume: u32_at(self.data, at + 4),
            mesh: u32_at(self.data, at + 8),
        })
    }

    /// The mesh a *global* node index should draw at a given costume
    /// (RE-098): the node's own substitute mesh if one was baked for that
    /// costume, or `None` when the node draws identically at every costume
    /// (the common case) or `costume` is 0 (never stored — see
    /// [`PackWriter::add_costume_override`]).
    ///
    /// Binary search: [`PackWriter::finish`] sorts the table by
    /// `(node, costume)` before writing it, so this needs no linear scan even
    /// though the table itself is unindexed by object.
    pub fn costume_mesh(&self, node: u32, costume: u32) -> Option<u32> {
        self.costume_mesh_in(0..self.costume_override_count, node, costume)
    }

    /// The rows of the costume-override table that belong to `node`: the
    /// range [`Pack::costume_mesh_in`] needs search no further than. A
    /// drawn fighter node asks for up to four costumes (RE-470).
    // Kept out of line: psp-game's link order places it (RE-500).
    #[inline(never)]
    pub fn costume_rows(&self, node: u32) -> core::ops::Range<u32> {
        let table = self.costume_override_table();
        let node_at = |i: u32| u32_at(self.data, table + i as usize * CostumeOverride::SIZE);
        let (mut lo, mut hi) = (0u32, self.costume_override_count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if node_at(mid) < node {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let start = lo;
        hi = self.costume_override_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if node_at(mid) <= node {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        start..lo
    }

    /// [`Pack::costume_mesh`] searching only `rows`, which must hold every
    /// row of `node` ([`Pack::costume_rows`]).
    pub fn costume_mesh_in(
        &self,
        rows: core::ops::Range<u32>,
        node: u32,
        costume: u32,
    ) -> Option<u32> {
        if costume == 0 || rows.is_empty() {
            return None;
        }
        // Keys read in place: this runs for every fighter node drawn.
        let table = self.costume_override_table();
        let at = |i: u32| table + i as usize * CostumeOverride::SIZE;
        let mut lo = rows.start;
        let mut hi = rows.end.min(self.costume_override_count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let key = (u32_at(self.data, at(mid)), u32_at(self.data, at(mid) + 4));
            match key.cmp(&(node, costume)) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Some(u32_at(self.data, at(mid) + 8)),
            }
        }
        None
    }

    /// How many distinct costumes `object` has (RE-098): one plus the
    /// largest `costume` any [`CostumeOverride`] names for one of its nodes,
    /// or `1` (costume 0 only, the ordinary case) if it has none. Meant for
    /// a debug viewer to know how far a costume-cycle control should wrap,
    /// not a per-frame hot path — it walks the (small) run of overrides that
    /// fall within this object's own node range, found by binary-searching
    /// the table's sorted-by-node ordering for its start.
    pub fn object_costume_count(&self, object: &ObjectDesc) -> u32 {
        if self.costume_override_count == 0 {
            return 1;
        }
        let node_end = object.first_node + object.node_count;
        // First index whose node is >= first_node: the table is sorted by
        // (node, costume), so this is the run's own start.
        let mut lo = 0u32;
        let mut hi = self.costume_override_count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let Some(o) = self.costume_override(mid) else {
                return 1;
            };
            if o.node < object.first_node {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let mut max_costume = 0u32;
        let mut i = lo;
        while i < self.costume_override_count {
            let Some(o) = self.costume_override(i) else {
                break;
            };
            if o.node >= node_end {
                break;
            }
            // The skeleton sets are not costumes.
            if o.costume < SKELETON_COSTUME_BASE {
                max_costume = max_costume.max(o.costume);
            }
            i += 1;
        }
        max_costume + 1
    }

    pub fn object(&self, i: u32) -> Option<ObjectDesc> {
        if i >= self.object_count {
            return None;
        }
        let at = self.object_table() + i as usize * ObjectDesc::SIZE;
        Some(ObjectDesc {
            first_node: u32_at(self.data, at),
            node_count: u32_at(self.data, at + 4),
            source_file: u32_at(self.data, at + 8),
            source_offset: u32_at(self.data, at + 12),
        })
    }

    /// [`NodeDesc::parent`] alone, without decoding the rest of the row.
    pub fn node_parent(&self, i: u32) -> Option<u32> {
        (i < self.node_count).then(|| {
            u32_at(
                self.data,
                self.node_table() + i as usize * NodeDesc::SIZE + 4,
            )
        })
    }

    /// A node's rest pose (`rest_rotate`, `rest_translate`, `rest_scale`)
    /// alone: what [`crate::skeleton::Skeleton::compose`] reads of a node no
    /// joint drives (RE-470).
    pub fn node_rest(&self, i: u32) -> Option<crate::figatree::JointPose> {
        if i >= self.node_count {
            return None;
        }
        let at = self.node_table() + i as usize * NodeDesc::SIZE;
        let vec3 = |base: usize| {
            [
                f32_at(self.data, base),
                f32_at(self.data, base + 4),
                f32_at(self.data, base + 8),
            ]
        };
        Some(crate::figatree::JointPose {
            translate: vec3(at + 72),
            rotate: vec3(at + 84),
            scale: vec3(at + 96),
        })
    }

    /// `object`'s nodes, object-relative, in the order the original draws
    /// them ([`dobj_draw_order`]).
    pub fn object_draw_order(&self, object: &ObjectDesc) -> Vec<u32> {
        let parents: Vec<Option<usize>> = (0..object.node_count)
            .map(|i| {
                let parent = self.node(object.first_node + i)?.parent;
                parent
                    .checked_sub(object.first_node)
                    .filter(|&p| p < object.node_count)
                    .map(|p| p as usize)
            })
            .collect();
        dobj_draw_order(&parents)
            .into_iter()
            .map(|i| i as u32)
            .collect()
    }

    /// [`Self::object_draw_order`] as runs of consecutive object-relative
    /// indices ([`draw_runs`]), or `None` where that order is node order
    /// and one node-order walk draws it.
    pub fn object_draw_runs(&self, object: &ObjectDesc) -> Option<Vec<core::ops::Range<u32>>> {
        let runs = draw_runs(&self.object_draw_order(object));
        (runs.len() > 1).then_some(runs)
    }

    pub fn node(&self, i: u32) -> Option<NodeDesc> {
        if i >= self.node_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; NodeDesc::SIZE] = self.data
            [self.node_table() + i as usize * NodeDesc::SIZE..][..NodeDesc::SIZE]
            .try_into()
            .unwrap();
        let world = core::array::from_fn(|k| f32_at(row, 8 + k * 4));
        let vec3 = |base: usize| {
            [
                f32_at(row, base),
                f32_at(row, base + 4),
                f32_at(row, base + 8),
            ]
        };
        Some(NodeDesc {
            mesh: u32_at(row, 0),
            parent: u32_at(row, 4),
            world,
            rest_translate: vec3(72),
            rest_rotate: vec3(84),
            rest_scale: vec3(96),
            flags: u32_at(row, 108),
        })
    }

    pub fn mesh(&self, i: u32) -> Option<MeshDesc> {
        if i >= self.mesh_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; MeshDesc::SIZE] = self.data
            [self.mesh_table() + i as usize * MeshDesc::SIZE..][..MeshDesc::SIZE]
            .try_into()
            .unwrap();
        Some(MeshDesc {
            vertex_offset: u32_at(row, 0),
            vertex_count: u32_at(row, 4),
            first_prim: u32_at(row, 8),
            prim_count: u32_at(row, 12),
            source_file: u32_at(row, 16),
            source_offset: u32_at(row, 20),
            binding_offset: u32_at(row, 24),
        })
    }

    pub fn prim(&self, i: u32) -> Option<PrimDesc> {
        if i >= self.prim_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; PrimDesc::SIZE] = self.data
            [self.prim_table() + i as usize * PrimDesc::SIZE..][..PrimDesc::SIZE]
            .try_into()
            .unwrap();
        Some(PrimDesc {
            texture: u32_at(row, 0),
            flags: u32_at(row, 4),
            prim_color: u32_at(row, 8),
            env_color: u32_at(row, 12),
            index_offset: u32_at(row, 16),
            index_count: u32_at(row, 20),
            texture_blend_base: u32_at(row, 24),
            texture_blend_target: u32_at(row, 28),
            flat_color: u32_at(row, 32),
            light1_color: u32_at(row, 36),
            light2_color: u32_at(row, 40),
            alpha_compare_ref: u32_at(row, 44),
            mat_anim: u32_at(row, 48),
            texgen_scale_s: u16_at(row, 52),
            texgen_scale_t: u16_at(row, 54),
            texgen_origin_s: u16_at(row, 56),
            texgen_origin_t: u16_at(row, 58),
            phase_s_q5: i16_at(row, 60),
            phase_t_q5: i16_at(row, 62),
        })
    }

    pub fn texture(&self, i: u32) -> Option<TextureDesc> {
        if i >= self.texture_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; TextureDesc::SIZE] = self.data
            [self.texture_table() + i as usize * TextureDesc::SIZE..][..TextureDesc::SIZE]
            .try_into()
            .unwrap();
        Some(TextureDesc {
            width: u16_at(row, 0),
            height: u16_at(row, 2),
            stride: u16_at(row, 4),
            psm: row[6],
            swizzled: row[7],
            data_offset: u32_at(row, 8),
            data_len: u32_at(row, 12),
            palette_offset: u32_at(row, 16),
            palette_len: u32_at(row, 20),
            levels: u32_at(row, 24).max(1),
            mat_anim: u32_at(row, 28),
            role: u32_at(row, 32),
            wrap: row[36],
            tile: row[37],
            tile_mirror: row[38],
            tile_period: [u16_at(row, 40), u16_at(row, 42)],
            tile_source_width: u16_at(row, 44),
            texels: row[39],
            source_digest: u32_at(row, 48),
        })
    }

    /// [`Self::texture`], always inlined: a copy for a caller that must leave
    /// the original's own inlining unchanged (RE-585).
    #[inline(always)]
    pub fn texture_inlined(&self, i: u32) -> Option<TextureDesc> {
        if i >= self.texture_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; TextureDesc::SIZE] = self.data
            [self.texture_table() + i as usize * TextureDesc::SIZE..][..TextureDesc::SIZE]
            .try_into()
            .unwrap();
        Some(TextureDesc {
            width: u16_at(row, 0),
            height: u16_at(row, 2),
            stride: u16_at(row, 4),
            psm: row[6],
            swizzled: row[7],
            data_offset: u32_at(row, 8),
            data_len: u32_at(row, 12),
            palette_offset: u32_at(row, 16),
            palette_len: u32_at(row, 20),
            levels: u32_at(row, 24).max(1),
            mat_anim: u32_at(row, 28),
            role: u32_at(row, 32),
            wrap: row[36],
            tile: row[37],
            tile_mirror: row[38],
            tile_period: [u16_at(row, 40), u16_at(row, 42)],
            tile_source_width: u16_at(row, 44),
            texels: row[39],
            source_digest: u32_at(row, 48),
        })
    }

    pub fn stage(&self, i: u32) -> Option<StageDesc> {
        if i >= self.stage_count {
            return None;
        }
        let at = self.stage_table() + i as usize * StageDesc::SIZE;
        let mut layers = [StageDesc::NO_LAYER; 4];
        for (k, l) in layers.iter_mut().enumerate() {
            *l = u32_at(self.data, at + 16 + k * 4);
        }
        Some(StageDesc {
            first_line: u32_at(self.data, at),
            line_count: u32_at(self.data, at + 4),
            first_point: u32_at(self.data, at + 8),
            point_count: u32_at(self.data, at + 12),
            layers,
            camera: extent_at(self.data, at + 32),
            bounds: extent_at(self.data, at + 40),
            bgm_id: u32_at(self.data, at + 48),
            source_file: u32_at(self.data, at + 52),
            source_offset: u32_at(self.data, at + 56),
            light_angle_xy: [
                f32::from_bits(u32_at(self.data, at + 60)),
                f32::from_bits(u32_at(self.data, at + 64)),
            ],
            camera_light_angle_z: f32::from_bits(u32_at(self.data, at + 68)),
            hazard: core::array::from_fn(|k| u32_at(self.data, at + 72 + k * 4) as i32),
            hazard_surface_y: f32::from_bits(u32_at(self.data, at + 100)),
            emblem_colors: core::array::from_fn(|k| {
                let c = at + 104 + k * 3;
                [self.data[c], self.data[c + 1], self.data[c + 2]]
            }),
            fog_color: [
                self.data[at + 120],
                self.data[at + 121],
                self.data[at + 122],
            ],
            item_weights: (self.data[at + 144] != 0)
                .then(|| core::array::from_fn(|k| self.data[at + 124 + k])),
            team_camera: extent_at(self.data, at + 148),
            team_bounds: extent_at(self.data, at + 156),
            zoom_start: core::array::from_fn(|k| i16_at(self.data, at + 164 + k * 2)),
            zoom_end: core::array::from_fn(|k| i16_at(self.data, at + 170 + k * 2)),
        })
    }

    /// The stage whose `MPGroundData` lives in `file`, if packed.
    pub fn stage_of_file(&self, file: u32) -> Option<u32> {
        (0..self.stage_count).find(|&i| self.stage(i).is_some_and(|s| s.source_file == file))
    }

    /// The address of the pack's bytes: tells two packs apart, for caches
    /// of decoded tables (RE-471).
    pub fn identity(&self) -> usize {
        self.data.as_ptr() as usize
    }

    pub fn line(&self, i: u32) -> Option<LineDesc> {
        if i >= self.line_count {
            return None;
        }
        let at = self.line_table() + i as usize * LineDesc::SIZE;
        Some(LineDesc {
            first_vertex: u32_at(self.data, at),
            vertex_count: u16_at(self.data, at + 4),
            kind: u16_at(self.data, at + 6),
            yakumono: u16_at(self.data, at + 8),
            id: u16_at(self.data, at + 10),
        })
    }

    pub fn coll_vertex(&self, i: u32) -> Option<CollisionVertex> {
        if i >= self.coll_vertex_count {
            return None;
        }
        let at = self.coll_vertex_table() + i as usize * CollisionVertex::SIZE;
        Some(CollisionVertex {
            x: i16_at(self.data, at),
            y: i16_at(self.data, at + 2),
            flags: u16_at(self.data, at + 4),
            vertex_id: u16_at(self.data, at + 6),
        })
    }

    pub fn map_point(&self, i: u32) -> Option<MapPoint> {
        if i >= self.point_count {
            return None;
        }
        let at = self.point_table() + i as usize * MapPoint::SIZE;
        Some(MapPoint {
            kind: u16_at(self.data, at),
            x: i16_at(self.data, at + 2),
            y: i16_at(self.data, at + 4),
            _pad: 0,
        })
    }

    /// A stage's collision lines, in table order.
    pub fn stage_lines(&self, s: &StageDesc) -> impl Iterator<Item = LineDesc> + '_ {
        let range = s.first_line..s.first_line + s.line_count;
        range.filter_map(move |i| self.line(i))
    }

    /// The points of one collision polyline.
    pub fn line_vertices(&self, l: &LineDesc) -> impl Iterator<Item = CollisionVertex> + '_ {
        let range = l.first_vertex..l.first_vertex + l.vertex_count as u32;
        range.filter_map(move |i| self.coll_vertex(i))
    }

    /// A stage's map points, in table order.
    pub fn stage_points(&self, s: &StageDesc) -> impl Iterator<Item = MapPoint> + '_ {
        let range = s.first_point..s.first_point + s.point_count;
        range.filter_map(move |i| self.map_point(i))
    }

    pub fn particle_bank(&self, i: u32) -> Option<ParticleBankDesc> {
        if i >= self.particle_bank_count {
            return None;
        }
        let at = self.particle_bank_table() + i as usize * ParticleBankDesc::SIZE;
        Some(ParticleBankDesc {
            first_script: u32_at(self.data, at),
            script_count: u32_at(self.data, at + 4),
            first_texture: u32_at(self.data, at + 8),
            texture_count: u32_at(self.data, at + 12),
        })
    }

    pub fn particle_script(&self, i: u32) -> Option<ParticleScriptDesc> {
        if i >= self.particle_script_count {
            return None;
        }
        let at = self.particle_script_table() + i as usize * ParticleScriptDesc::SIZE;
        Some(ParticleScriptDesc {
            kind: u16_at(self.data, at),
            texture_id: u16_at(self.data, at + 2),
            generator_lifetime: u16_at(self.data, at + 4),
            particle_lifetime: u16_at(self.data, at + 6),
            flags: u32_at(self.data, at + 8),
            gravity: f32_at(self.data, at + 12),
            friction: f32_at(self.data, at + 16),
            velocity: [
                f32_at(self.data, at + 20),
                f32_at(self.data, at + 24),
                f32_at(self.data, at + 28),
            ],
            unknown_20: f32_at(self.data, at + 32),
            unknown_24: f32_at(self.data, at + 36),
            update_rate: f32_at(self.data, at + 40),
            size: f32_at(self.data, at + 44),
            bytecode_offset: u32_at(self.data, at + 48),
            bytecode_len: u32_at(self.data, at + 52),
        })
    }

    pub fn particle_texture(&self, i: u32) -> Option<ParticleTextureDesc> {
        if i >= self.particle_texture_count {
            return None;
        }
        let at = self.particle_texture_table() + i as usize * ParticleTextureDesc::SIZE;
        Some(ParticleTextureDesc {
            first_frame: u32_at(self.data, at),
            frame_count: u32_at(self.data, at + 4),
            width: u16_at(self.data, at + 8),
            height: u16_at(self.data, at + 10),
            flags: u32_at(self.data, at + 12),
        })
    }

    pub fn sprite_count(&self) -> u32 {
        self.sprite_count
    }

    pub fn texture_part_count(&self) -> u32 {
        self.texture_part_count
    }

    /// The `i`th [`TexturePartDesc`], in `(mesh, prim)` order.
    pub fn texture_part_at(&self, i: u32) -> Option<TexturePartDesc> {
        if i >= self.texture_part_count {
            return None;
        }
        let at = self.texture_part_table() + i as usize * TexturePartDesc::SIZE;
        Some(TexturePartDesc {
            mesh: u32_at(self.data, at),
            prim: u32_at(self.data, at + 4),
            part: u32_at(self.data, at + 8),
            textures: core::array::from_fn(|k| u32_at(self.data, at + 12 + 4 * k)),
        })
    }

    /// The texture part primitive `prim` of mesh `mesh` samples, if any
    /// (RE-426).
    pub fn texture_part(&self, mesh: u32, prim: u32) -> Option<TexturePartDesc> {
        let key = |i: u32| {
            let at = self.texture_part_table() + i as usize * TexturePartDesc::SIZE;
            (u32_at(self.data, at), u32_at(self.data, at + 4))
        };
        let (mut lo, mut hi) = (0u32, self.texture_part_count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match key(mid).cmp(&(mesh, prim)) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return self.texture_part_at(mid),
            }
        }
        None
    }

    /// Whether any primitive of mesh `mesh` is a texture part's.
    pub fn mesh_has_texture_part(&self, mesh: u32) -> bool {
        let (mut lo, mut hi) = (0u32, self.texture_part_count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let at = self.texture_part_table() + mid as usize * TexturePartDesc::SIZE;
            if u32_at(self.data, at) < mesh {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        lo < self.texture_part_count
            && u32_at(
                self.data,
                self.texture_part_table() + lo as usize * TexturePartDesc::SIZE,
            ) == mesh
    }

    pub fn sprite_at(&self, i: u32) -> Option<SpriteDesc> {
        if i >= self.sprite_count {
            return None;
        }
        // One bounds check for the row; the field reads below need none (RE-470).
        let row: &[u8; SpriteDesc::SIZE] = self.data
            [self.sprite_table() + i as usize * SpriteDesc::SIZE..][..SpriteDesc::SIZE]
            .try_into()
            .unwrap();
        Some(SpriteDesc {
            source_file: u32_at(row, 0),
            source_offset: u32_at(row, 4),
            texture: u32_at(row, 8),
            width: u16_at(row, 12),
            height: u16_at(row, 14),
            color: [row[16], row[17], row[18], row[19]],
            attr: u16_at(row, 20),
            flags: u16_at(row, 22),
            fighter: row[24],
            role: row[25],
            costume: row[26],
            _pad: 0,
        })
    }

    /// `(source_file, source_offset)` of sprite row `i`, read without
    /// decoding the row.
    fn sprite_key(&self, i: u32) -> (u32, u32) {
        let at = self.sprite_table() + i as usize * SpriteDesc::SIZE;
        (u32_at(self.data, at), u32_at(self.data, at + 4))
    }

    fn sprite_role(&self, i: u32) -> u8 {
        self.data[self.sprite_table() + i as usize * SpriteDesc::SIZE + 25]
    }

    /// `(fighter, role, costume)` of sprite row `i`, undecoded.
    fn sprite_owner(&self, i: u32) -> (u8, u8, u8) {
        let at = self.sprite_table() + i as usize * SpriteDesc::SIZE;
        (self.data[at + 24], self.data[at + 25], self.data[at + 26])
    }

    fn sprite_index(&self) -> Option<&SpriteIndex> {
        if self.sprite_count < SPRITE_INDEX_MIN || self.sprite_count > u32::from(u16::MAX) {
            return None;
        }
        Some(self.sprite_index.get_or_init(|| {
            let mut by_source: alloc::vec::Vec<u16> = (0..self.sprite_count as u16).collect();
            shell_sort_by_key(&mut by_source, |i| (self.sprite_key(u32::from(i)), i));
            let roles = (0..self.sprite_count as u16)
                .filter(|&i| self.sprite_role(u32::from(i)) != SpriteDesc::ROLE_NONE)
                .collect();
            SpriteIndex {
                by_source,
                roles,
                memo: (0..SPRITE_MEMO_SLOTS)
                    .map(|_| core::cell::Cell::new(SPRITE_MEMO_EMPTY))
                    .collect(),
            }
        }))
    }

    /// The first row in table order keyed `(file, offset)` that `want`
    /// accepts.
    fn sprite_by_source(
        &self,
        file: u32,
        offset: u32,
        want: impl Fn(&SpriteDesc) -> bool,
    ) -> Option<SpriteDesc> {
        let Some(index) = self.sprite_index() else {
            return (0..self.sprite_count)
                .filter(|&i| self.sprite_key(i) == (file, offset))
                .filter_map(|i| self.sprite_at(i))
                .find(|s| want(s));
        };
        self.sprite_row_by_source(index, file, offset, want)
            .and_then(|i| self.sprite_at(i))
    }

    /// [`Self::sprite_by_source`]'s row, through `index`.
    fn sprite_row_by_source(
        &self,
        index: &SpriteIndex,
        file: u32,
        offset: u32,
        want: impl Fn(&SpriteDesc) -> bool,
    ) -> Option<u32> {
        let rows = &index.by_source;
        let start = rows.partition_point(|&i| self.sprite_key(u32::from(i)) < (file, offset));
        rows[start..]
            .iter()
            .map(|&i| u32::from(i))
            .take_while(|&i| self.sprite_key(i) == (file, offset))
            .find(|&i| self.sprite_at(i).is_some_and(|s| want(&s)))
    }

    /// The first row in table order with a role whose `(fighter, role,
    /// costume)` bytes `want` accepts.
    fn sprite_with_role(&self, want: impl Fn((u8, u8, u8)) -> bool) -> Option<SpriteDesc> {
        let row = match self.sprite_index() {
            Some(index) => index
                .roles
                .iter()
                .map(|&i| u32::from(i))
                .find(|&i| want(self.sprite_owner(i))),
            None => (0..self.sprite_count).find(|&i| {
                let owner = self.sprite_owner(i);
                owner.1 != SpriteDesc::ROLE_NONE && want(owner)
            }),
        };
        row.and_then(|i| self.sprite_at(i))
    }

    /// A fighter's emblem or its stock icon in one costume.
    pub fn fighter_sprite(&self, fighter: u8, role: u8, costume: u8) -> Option<SpriteDesc> {
        let want = |(f, r, c): (u8, u8, u8)| {
            f == fighter && r == role && (role != SpriteDesc::ROLE_STOCK || c == costume)
        };
        if role == SpriteDesc::ROLE_NONE {
            return (0..self.sprite_count)
                .find(|&i| want(self.sprite_owner(i)))
                .and_then(|i| self.sprite_at(i));
        }
        let Some(index) = self.sprite_index() else {
            return self.sprite_with_role(want);
        };
        let key = SPRITE_MEMO_FIGHTER
            | u32::from(fighter) << 16
            | u32::from(role) << 8
            | u32::from(costume);
        sprite_memo(index, [key, 0], || {
            index
                .roles
                .iter()
                .map(|&i| u32::from(i))
                .find(|&i| want(self.sprite_owner(i)))
        })
        .and_then(|i| self.sprite_at(i))
    }

    /// The sprite at `offset` of `file`: `lbRelocGetFileData(Sprite*, ...)`.
    pub fn sprite(&self, file: u32, offset: u32) -> Option<SpriteDesc> {
        let want = |s: &SpriteDesc| s.role != SpriteDesc::ROLE_LUT;
        match self.sprite_index() {
            Some(index) if file < SPRITE_MEMO_FIGHTER => sprite_memo(index, [file, offset], || {
                self.sprite_row_by_source(index, file, offset, want)
            })
            .and_then(|i| self.sprite_at(i)),
            _ => self.sprite_by_source(file, offset, want),
        }
    }

    /// The `wallpaper` of the VS stage `gkind`
    /// ([`SpriteDesc::ROLE_WALLPAPER`]).
    pub fn stage_wallpaper(&self, gkind: u8) -> Option<SpriteDesc> {
        self.sprite_with_role(|(_, role, costume)| {
            role == SpriteDesc::ROLE_WALLPAPER && costume == gkind
        })
    }

    /// The sprite at `offset` of `file` through its `lut`th swapped TLUT
    /// ([`SpriteDesc::ROLE_LUT`]).
    pub fn sprite_lut(&self, file: u32, offset: u32, lut: u8) -> Option<SpriteDesc> {
        self.sprite_by_source(file, offset, |s| {
            s.role == SpriteDesc::ROLE_LUT && s.costume == lut
        })
    }

    pub fn lod_blend_count(&self) -> u32 {
        self.lod_blend_count
    }

    /// The `i`th two-tile blend record in table order, for whole-table walks
    /// such as [`crate::strict::check`].
    pub fn lod_blend_at(&self, i: u32) -> Option<LodBlendDesc> {
        if i >= self.lod_blend_count {
            return None;
        }
        let at = self.lod_blend_table() + i as usize * LodBlendDesc::SIZE;
        self.lod_blend(u32_at(self.data, at))
    }

    /// The two-tile fractional blend record keyed by `mat_anim` (RE-321). A
    /// linear scan: the ROM has two, and only [`flags::LOD_BLEND`] primitives
    /// ask.
    pub fn lod_blend(&self, mat_anim: u32) -> Option<LodBlendDesc> {
        (0..self.lod_blend_count).find_map(|i| {
            let at = self.lod_blend_table() + i as usize * LodBlendDesc::SIZE;
            (u32_at(self.data, at) == mat_anim).then(|| {
                let word = |k: usize| u32_at(self.data, at + 4 * k);
                LodBlendDesc {
                    mat_anim,
                    next_count: word(1),
                    next_textures: core::array::from_fn(|j| word(2 + j)),
                    tile1_params: core::array::from_fn(|j| word(2 + MatAnimDesc::MAX_TEXTURES + j)),
                    origin_delta: {
                        let w = word(5 + MatAnimDesc::MAX_TEXTURES);
                        [w as u16 as i16, (w >> 16) as u16 as i16]
                    },
                    texel_alpha: LodBlendDesc::texel_alpha_from_word(word(
                        6 + MatAnimDesc::MAX_TEXTURES,
                    )),
                }
            })
        })
    }

    /// [`Self::lod_blend`], always inlined: a copy for a caller that must leave
    /// the original's own inlining unchanged (RE-585).
    #[inline(always)]
    pub fn lod_blend_inlined(&self, mat_anim: u32) -> Option<LodBlendDesc> {
        (0..self.lod_blend_count).find_map(|i| {
            let at = self.lod_blend_table() + i as usize * LodBlendDesc::SIZE;
            (u32_at(self.data, at) == mat_anim).then(|| {
                let word = |k: usize| u32_at(self.data, at + 4 * k);
                LodBlendDesc {
                    mat_anim,
                    next_count: word(1),
                    next_textures: core::array::from_fn(|j| word(2 + j)),
                    tile1_params: core::array::from_fn(|j| word(2 + MatAnimDesc::MAX_TEXTURES + j)),
                    origin_delta: {
                        let w = word(5 + MatAnimDesc::MAX_TEXTURES);
                        [w as u16 as i16, (w >> 16) as u16 as i16]
                    },
                    texel_alpha: LodBlendDesc::texel_alpha_from_word(word(
                        6 + MatAnimDesc::MAX_TEXTURES,
                    )),
                }
            })
        })
    }

    pub fn particle_bytecode(&self, script: &ParticleScriptDesc) -> Option<&'a [u8]> {
        self.blob(script.bytecode_offset, script.bytecode_len as usize)
    }

    /// Where player `n` starts. `MPMapObjKind` 0..=3 are the four spawns.
    pub fn spawn(&self, s: &StageDesc, player: u16) -> Option<MapPoint> {
        self.stage_points(s).find(|p| p.kind == player)
    }

    /// A slice of the blob region. Bounds-checked once, here, so the render
    /// loop can be free of checks.
    ///
    /// Bytes past the buffer the pack was opened on are an archive file's
    /// held elsewhere (RE-475): [`crate::residency`] finds them, or `None`
    /// when that file is not loaded.
    pub fn blob(&self, offset: u32, len: usize) -> Option<&'a [u8]> {
        let at = self.blob_offset.checked_add(offset as usize)?;
        if offset as usize + len > self.blob_len {
            return None;
        }
        match self.data.get(at..at + len) {
            Some(bytes) => Some(bytes),
            None => crate::residency::resolve(self.data.as_ptr(), offset, len),
        }
    }

    /// Raw vertex bytes for a mesh, ready to hand to the GE.
    pub fn vertices(&self, m: &MeshDesc) -> Option<&'a [u8]> {
        self.blob(m.vertex_offset, m.vertex_count as usize * VERTEX_SIZE)
    }

    pub fn vertex_bindings(&self, m: &MeshDesc) -> Option<&'a [u8]> {
        if m.binding_offset == u32::MAX {
            return None;
        }
        self.blob(m.binding_offset, m.vertex_count as usize * 8)
    }

    /// Raw index bytes for a primitive.
    pub fn indices(&self, p: &PrimDesc) -> Option<&'a [u8]> {
        self.blob(p.index_offset, p.index_count as usize * 2)
    }

    pub fn texture_data(&self, t: &TextureDesc) -> Option<&'a [u8]> {
        self.blob(t.data_offset, t.data_len as usize)
    }

    pub fn palette_data(&self, t: &TextureDesc) -> Option<&'a [u8]> {
        if t.palette_len == 0 {
            return None;
        }
        self.blob(t.palette_offset, t.palette_len as usize * 4)
    }
}

/// What the player reads when the pack beside the EBOOT is not this
/// build's: another version is loaded header-only and would otherwise run
/// the game on placeholder screens. After `impl Pack`: an impl before it
/// renumbers `Pack`'s symbol names, which `psp-game/link-order.txt` lists
/// (`tools/psp-link.py`).
impl core::fmt::Display for PackError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match *self {
            PackError::TooSmall => f.write_str("the file is too short to be a pack"),
            PackError::BadMagic(m) => {
                write!(f, "the file is not an SSB64PSP pack (magic {m:#010x})")
            }
            PackError::BadVersion(v) => write!(
                f,
                "it is pack version {v}; this EBOOT needs version {VERSION}"
            ),
            PackError::OutOfBounds => {
                f.write_str("a table points outside the file (damaged or truncated)")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesh::{Mesh, MeshMaterial, MeshVertex, Primitive};
    use crate::psp_texture::{Psm, PspTexture};

    fn sample_mesh() -> Mesh {
        Mesh {
            vertices: alloc::vec![
                MeshVertex {
                    pos: [1, 2, 3],
                    binding: None,
                    uv: [32, 64],
                    rgba: [0x11, 0x22, 0x33, 0x44],
                    lit: false,
                },
                MeshVertex {
                    pos: [4, 5, 6],
                    binding: None,
                    uv: [0, 0],
                    rgba: [255, 255, 255, 255],
                    lit: false,
                },
                MeshVertex {
                    pos: [7, 8, 9],
                    binding: None,
                    uv: [1, 2],
                    rgba: [0, 0, 0, 255],
                    lit: false,
                },
            ],
            primitives: alloc::vec![Primitive {
                material: MeshMaterial {
                    cull_back: true,
                    lit: true,
                    prim_color: Some([1, 2, 3, 4]),
                    ..Default::default()
                },
                indices: alloc::vec![0, 1, 2],
            }],
        }
    }

    #[test]
    fn borrowed_cache_vertex_tracks_loading_joint_after_pack_roundtrip() {
        use crate::scene::Mat4;
        let mut mesh = sample_mesh();
        mesh.vertices[0].binding = Some((3, [12, 0, 0]));
        mesh.vertices[0].pos = [-88, 0, 0]; // rest draw joint is +100
        let mut writer = PackWriter::new();
        writer.add_mesh(&mesh, 296, 0x1F10, |_| None, |_| None);
        let bytes = writer.finish();
        let pack = Pack::open(&bytes).unwrap();
        let desc = pack.mesh(0).unwrap();
        let bindings = pack.vertex_bindings(&desc).unwrap();
        assert_eq!(u16::from_le_bytes([bindings[0], bindings[1]]), 3);
        assert_eq!(&bindings[8..10], &u16::MAX.to_le_bytes());
        let current = Mat4::from_trs([100.0 / MODEL_SCALE, 0.0, 0.0], [0.0; 3], [1.0; 3]);
        let v = PackedVertex {
            nx: 127,
            ..Default::default()
        };
        let rest = pose_cached_vertex(
            v,
            bindings,
            current.inverse_affine().unwrap(),
            Mat4::IDENTITY,
        );
        assert_eq!([rest.x, rest.y, rest.z], [-88, 0, 0]);
        let source = Mat4::from_trs(
            [0.0, 30.0 / MODEL_SCALE, 0.0],
            [0.0, 0.0, core::f32::consts::FRAC_PI_2],
            [1.0; 3],
        );
        let animated = pose_cached_vertex(v, bindings, current.inverse_affine().unwrap(), source);
        assert_eq!([animated.x, animated.y, animated.z], [-100, 42, 0]);
        assert_eq!([animated.nx, animated.ny, animated.nz], [0, 127, 0]);
        assert_eq!(animated.u, v.u);
        assert_eq!(animated.color, v.color);
        let negative = PackedVertex { nx: -128, ..v };
        let unchanged = pose_cached_vertex(
            negative,
            bindings,
            current.inverse_affine().unwrap(),
            Mat4::IDENTITY,
        );
        assert_eq!(unchanged.nx, -128);
    }

    /// Any correctly rounded square root poses bit-identically to
    /// `pose`'s, which is what lets the PSP's `sqrt.s` stand in.
    #[test]
    fn pose_with_a_correctly_rounded_sqrt_matches_pose() {
        use crate::scene::Mat4;
        let current = Mat4::from_trs([0.3, -0.1, 0.2], [0.4, -1.1, 0.7], [1.0, 1.3, 0.8]);
        let source = Mat4::from_trs([-0.2, 0.25, 0.1], [-0.9, 0.35, 2.1], [0.9, 1.1, 1.2]);
        let poser = CachedVertexPose::new(current.inverse_affine().unwrap(), source);
        // f64's square root rounded to f32 is the correctly rounded f32 one.
        let sqrt = |x: f32| (x as f64).sqrt() as f32;
        let mut seed = 0x2545_f491u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed
        };
        for _ in 0..20_000 {
            let r = next();
            let v = PackedVertex {
                nx: r as i8,
                ny: (r >> 8) as i8,
                nz: (r >> 16) as i8,
                ..Default::default()
            };
            let mut binding = [0u8; 8];
            binding[2..8].copy_from_slice(&next().to_le_bytes()[..4].repeat(2)[..6]);
            let a = poser.pose(v, &binding);
            let b = poser.pose_with_sqrt(v, &binding, sqrt);
            assert_eq!(
                [a.x, a.y, a.z, a.nx as i16, a.ny as i16, a.nz as i16],
                [b.x, b.y, b.z, b.nx as i16, b.ny as i16, b.nz as i16]
            );
        }
    }

    #[test]
    fn round_trips_a_mesh() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 42, 0x1000, |_| None, |_| None);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.mesh_count(), 1);

        let m = pack.mesh(0).unwrap();
        assert_eq!(m.vertex_count, 3);
        assert_eq!(m.prim_count, 1);
        assert_eq!(m.source_file, 42);
        assert_eq!(m.source_offset, 0x1000);

        let p = pack.prim(m.first_prim).unwrap();
        assert_eq!(p.index_count, 3);
        assert_eq!(p.texture, PrimDesc::NO_TEXTURE);
        assert!(p.flags & flags::CULL_BACK != 0);
        assert!(p.flags & flags::LIT != 0);
        assert!(p.flags & flags::CULL_FRONT == 0);

        let idx = pack.indices(&p).unwrap();
        assert_eq!(idx, &[0, 0, 1, 0, 2, 0]); // little-endian u16
    }

    #[test]
    fn marks_negative_authored_uv_only_on_a_clamped_axis() {
        let texture = crate::mesh::TextureRef {
            data_file: None,
            data_offset: 0x100,
            format: crate::texture::Format::Rgba,
            size: crate::texture::BitSize::Bits16,
            width: 32,
            height: 32,
            source_width: 32,
            palette_file: None,
            palette_offset: None,
            palette_entries: 0,
            palette: 0,
            mirror_s: true,
            mirror_t: false,
            clamp_s: true,
            clamp_t: false,
            framebuffer: false,
            rgb_unused: false,
            rgb_lerp: None,
            origin_s: 0,
            origin_t: 0,
            mask_s: 5,
            mask_t: 5,
            drawn_width: 64,
            drawn_height: 32,
            tlut: crate::texture::TextureLut::None,
        };

        let packed_flags = |texture, mode| {
            let mut mesh = sample_mesh();
            mesh.vertices[0].uv = [-41, 64];
            mesh.primitives[0].material.texture = Some(texture);
            mesh.primitives[0].material.texture_gen = mode;
            let mut w = PackWriter::new();
            w.add_mesh(&mesh, 313, 0x1ED8, |_| Some(7), |_| None);
            let bytes = w.finish();
            Pack::open(&bytes).unwrap().prim(0).unwrap().flags
        };

        assert_ne!(
            packed_flags(texture, crate::mesh::TextureGen::None) & flags::SIGNED_CLAMP_UV,
            0,
            "Fox's negative U on a clamped face tile needs float UVs"
        );

        let repeat = crate::mesh::TextureRef {
            clamp_s: false,
            ..texture
        };
        assert_eq!(
            packed_flags(repeat, crate::mesh::TextureGen::None) & flags::SIGNED_CLAMP_UV,
            0,
            "unsigned wrap preserves a repeat axis's power-of-two mask phase"
        );
        assert_eq!(
            packed_flags(texture, crate::mesh::TextureGen::Regular) & flags::SIGNED_CLAMP_UV,
            0,
            "texgen does not consume authored UVs"
        );
    }

    #[test]
    fn light_colour_presence_preserves_an_authored_black_register() {
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.light1_color = Some([0, 0, 0, 0]);
        mesh.primitives[0].material.light2_color = Some([0x4C, 0x4C, 0x4C, 0]);
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let p = pack.prim(0).unwrap();

        assert_ne!(p.flags & flags::LIGHT1_COLOR, 0);
        assert_ne!(p.flags & flags::LIGHT2_COLOR, 0);
        assert_eq!(p.light1_color, 0, "black is a real LIGHT_1 write");
        assert_eq!(p.light2_color, 0x004C_4C4C);
    }

    /// The `TABLES` section follows the audio section (or the blob), on a
    /// cache line, and the header names it.
    #[test]
    fn the_tables_section_follows_the_audio_on_a_cache_line() {
        let tables: Vec<u8> = (0..40u8).collect();
        for audio in [Vec::new(), alloc::vec![7u8; 5]] {
            let mut w = PackWriter::new();
            w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
            w.set_audio(audio.clone());
            w.set_tables(tables.clone());
            let bytes = w.finish();
            let (at, len) = tables_range(&bytes).unwrap();
            assert_eq!(at % TABLES_ALIGN, 0);
            assert_eq!(len, tables.len());
            assert_eq!(at + len, bytes.len());
            let pack = Pack::open(&bytes).unwrap();
            assert_eq!(pack.tables(), Some(&tables[..]));
            let before = match audio_range(&bytes) {
                Some((a, n)) => a + n,
                None => pack.blob_start() + w_blob_len(&bytes),
            };
            assert!(before <= at && at - before < TABLES_ALIGN);
        }
        // No section: no range.
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        assert_eq!(tables_range(&bytes), None);
        assert_eq!(Pack::open(&bytes).unwrap().tables(), None);
    }

    /// The installer's gate (RE-588): a whole pack is `Ok` for every
    /// section layout; a cut copy, another version and a stranger file are
    /// not, from the header bytes alone.
    #[test]
    fn pack_state_reads_version_and_length_from_the_header() {
        for (audio, tables) in [
            (Vec::new(), Vec::new()),
            (alloc::vec![7u8; 5], Vec::new()),
            (alloc::vec![7u8; 5], (0..40u8).collect::<Vec<u8>>()),
        ] {
            let mut w = PackWriter::new();
            w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
            w.set_audio(audio);
            if !tables.is_empty() {
                w.set_tables(tables);
            }
            let bytes = w.finish();
            let len = bytes.len() as u64;
            let head = &bytes[..Header::SIZE];
            assert_eq!(pack_len(head), Some(len));
            assert_eq!(pack_state(head, len), PackState::Ok);
            assert_eq!(
                pack_state(head, len - 1),
                PackState::Truncated {
                    len: len - 1,
                    expected: len
                }
            );
            // A short header is a cut copy, never a pass.
            assert!(matches!(
                pack_state(&head[..Header::SIZE - 1], len),
                PackState::Truncated { .. }
            ));
            assert!(matches!(
                pack_state(&head[..6], 6),
                PackState::Truncated { .. }
            ));
            let mut old = head.to_vec();
            old[4..8].copy_from_slice(&(VERSION - 1).to_le_bytes());
            assert_eq!(
                pack_state(&old, len),
                PackState::Stale {
                    version: VERSION - 1
                }
            );
            assert_eq!(pack_len(&old), None);
        }
        assert_eq!(
            pack_state(&[0x80, 0x37, 0x12, 0x40, 0, 0, 0, 0], 8),
            PackState::NotAPack
        );
        assert_eq!(pack_state(b"ROM!", 4), PackState::NotAPack);
        assert!(matches!(pack_state(&[], 0), PackState::Truncated { .. }));
    }

    /// The header's `blob_len`.
    fn w_blob_len(bytes: &[u8]) -> usize {
        u32_at(bytes, 24) as usize
    }

    /// RE-543: a manager effect packs file 342 whole and the ground Thunder
    /// Jolt only its script window. Sharing the first blob by file id gave
    /// the jolt's window-relative offsets the whole file's bytes, and its
    /// animation stopped on the first unknown opcode.
    #[test]
    fn anim_blobs_share_only_identical_bytes_of_one_file() {
        let whole = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let window = [5u8, 6, 7, 8];
        let mut w = PackWriter::new();
        w.add_anim(AnimDesc::EFFECT, 20, 342, 0, &whole, &[]);
        w.add_anim(AnimDesc::WEAPON, 3, 342, 0, &window, &[]);
        w.add_anim(AnimDesc::WEAPON, 2, 342, 0, &window, &[]);
        assert_eq!(w.anim_file_len(342), Some(whole.len() as u32));
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let script = |i| pack.anim_script(&pack.anim(i).unwrap()).unwrap();
        assert_eq!(script(0), whole);
        assert_eq!(script(1), window);
        assert_eq!(
            pack.anim(1).unwrap().script_offset,
            pack.anim(2).unwrap().script_offset,
            "identical bytes stay shared"
        );
    }

    /// The serialised stride must match what `prim()` indexes with, or every
    /// primitive after the first reads shifted fields.
    #[test]
    fn prim_desc_size_matches_the_serialised_layout() {
        let mut w = PackWriter::new();
        let mut mesh = sample_mesh();
        mesh.primitives.push(mesh.primitives[0].clone());
        mesh.primitives[1].material.texture_gen = crate::mesh::TextureGen::Regular;
        mesh.primitives[1].material.texgen_scale = Some((0x0400, 0x0200));
        let mesh_index = w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        w.set_mesh_prim_phase(mesh_index, 1, [1, -2]);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.prim_count, 2);
        // The second primitive's fields must still be readable, which is only
        // true when SIZE matches the writer's own per-primitive byte count.
        let p1 = pack.prim(1).unwrap();
        assert_ne!(p1.flags & flags::TEXTURE_GEN, 0);
        assert_eq!((p1.texgen_scale_s, p1.texgen_scale_t), (0x0400, 0x0200));
        assert_eq!((p1.phase_s_q5, p1.phase_t_q5), (1, -2));
        assert_eq!(
            (
                pack.prim(0).unwrap().phase_s_q5,
                pack.prim(0).unwrap().phase_t_q5
            ),
            (0, 0)
        );
        assert_eq!(mesh.vertices[0].uv, [32, 64]);
        assert_eq!(PrimDesc::SIZE, 64);
    }

    #[test]
    fn texgen_scale_round_trips_for_both_generation_modes() {
        for (mode, want_linear) in [
            (crate::mesh::TextureGen::Regular, false),
            (crate::mesh::TextureGen::Linear, true),
        ] {
            let mut mesh = sample_mesh();
            mesh.primitives[0].material.texture_gen = mode;
            mesh.primitives[0].material.texgen_scale = Some((0x07C0, 0x0BC0));
            let mut w = PackWriter::new();
            w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
            let bytes = w.finish();
            let p = Pack::open(&bytes).unwrap().prim(0).unwrap();

            assert_ne!(p.flags & flags::TEXTURE_GEN, 0);
            assert_eq!(p.flags & flags::TEXTURE_GEN_LINEAR != 0, want_linear);
            assert_eq!(p.texgen_scale_s, 0x07C0);
            assert_eq!(p.texgen_scale_t, 0x0BC0);
        }
    }

    /// A texgen primitive has no pack-time coordinate to bake the render
    /// tile's origin out of, so it must carry the raw origin through instead.
    #[test]
    fn texgen_carries_the_render_tile_origin_it_cannot_bake_out() {
        let texture = crate::mesh::TextureRef {
            data_file: None,
            data_offset: 0x100,
            format: crate::texture::Format::Rgba,
            size: crate::texture::BitSize::Bits16,
            width: 16,
            height: 8,
            source_width: 16,
            palette_file: None,
            palette_offset: None,
            palette_entries: 0,
            palette: 0,
            mirror_s: false,
            mirror_t: false,
            clamp_s: true,
            clamp_t: false,
            framebuffer: false,
            rgb_unused: false,
            rgb_lerp: None,
            // S10.2 quarter-texels: 3 texels across, none down. The largest
            // real value `romtool texgen` measures.
            origin_s: 12,
            origin_t: 0,
            mask_s: 0,
            mask_t: 0,
            drawn_width: 16,
            drawn_height: 8,
            tlut: crate::texture::TextureLut::None,
        };
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.texture = Some(texture);
        mesh.primitives[0].material.texture_gen = crate::mesh::TextureGen::Regular;
        mesh.primitives[0].material.texgen_scale = Some((0x0400, 0x0200));
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| Some(7), |_| None);
        let bytes = w.finish();
        let p = Pack::open(&bytes).unwrap().prim(0).unwrap();

        assert_eq!(p.texgen_origin_s, 12);
        assert_eq!(p.texgen_origin_t, 0);

        // The same texture on a primitive that is *not* generating
        // coordinates keeps zero here: `push_vertex` already folded the
        // origin into its authored UVs.
        let mut plain = sample_mesh();
        plain.primitives[0].material.texture = Some(texture);
        let mut w = PackWriter::new();
        w.add_mesh(&plain, 0, 0, |_| Some(7), |_| None);
        let bytes = w.finish();
        let p = Pack::open(&bytes).unwrap().prim(0).unwrap();
        assert_eq!((p.texgen_origin_s, p.texgen_origin_t), (0, 0));
    }

    #[test]
    fn a_non_texgen_primitive_packs_no_texgen_scale() {
        let mesh = sample_mesh();
        assert_eq!(mesh.primitives[0].material.texture_gen, Default::default());
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let p = Pack::open(&bytes).unwrap().prim(0).unwrap();
        assert_eq!(p.flags & flags::TEXTURE_GEN, 0);
        assert_eq!((p.texgen_scale_s, p.texgen_scale_t), (0, 0));
    }

    /// RE-195/RE-214/RE-424: the two RDP alpha gates share one GE
    /// comparison. Each combination is pinned.
    #[test]
    fn both_alpha_gates_resolve_onto_one_ge_comparison() {
        let reference = |a: u8| (a as u32) << 24;
        let edge = GreaterOrEqual(TEX_EDGE_MIN_ALPHA);
        use AlphaGate::GreaterOrEqual;

        // Neither gate.
        assert_eq!(alpha_gate(0, reference(0x80)), AlphaGate::Off);

        // Cutout alone: zero alpha-scaled coverage below alpha 32.
        assert_eq!(alpha_gate(flags::ALPHA_TEST, 0), edge);
        assert_eq!(TEX_EDGE_MIN_ALPHA, 32);
        // `(alpha * 8 + 4) >> 8`, the coverage a fully covered pixel keeps.
        assert_eq!((31u32 * 8 + 4) >> 8, 0);
        assert_eq!((32u32 * 8 + 4) >> 8, 1);

        // Threshold alone.
        assert_eq!(
            alpha_gate(flags::ALPHA_COMPARE_THRESHOLD, reference(0x80)),
            GreaterOrEqual(0x80)
        );
        assert_eq!(
            alpha_gate(flags::ALPHA_COMPARE_THRESHOLD, 0),
            GreaterOrEqual(0),
            "a threshold of zero on its own is a real no-op gate"
        );

        // Overlap: the larger bound.
        assert_eq!(
            alpha_gate(flags::ALPHA_TEST | flags::ALPHA_COMPARE_THRESHOLD, 0),
            edge
        );
        assert_eq!(
            alpha_gate(
                flags::ALPHA_TEST | flags::ALPHA_COMPARE_THRESHOLD,
                reference(0x80)
            ),
            GreaterOrEqual(0x80)
        );
        assert_eq!(
            alpha_gate(
                flags::ALPHA_TEST | flags::ALPHA_COMPARE_THRESHOLD,
                reference(1)
            ),
            edge
        );

        // Only the alpha channel of the packed reference is read.
        assert_eq!(
            alpha_gate(flags::ALPHA_COMPARE_THRESHOLD, 0x8011_2233),
            GreaterOrEqual(0x80)
        );
    }

    /// The overlap must survive *packing* too, not just the draw-time
    /// decision: an implementation that dropped the threshold whenever the
    /// cutout was also set would make the test above unreachable.
    #[test]
    fn overlapping_alpha_gates_survive_packing_at_zero_reference() {
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.alpha_test = true;
        mesh.primitives[0].material.alpha_compare_threshold = true;
        mesh.primitives[0].material.blend_color = Some([0x11, 0x22, 0x33, 0x00]);
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let p = Pack::open(&bytes).unwrap().prim(0).unwrap();

        assert_ne!(p.flags & flags::ALPHA_TEST, 0);
        assert_ne!(p.flags & flags::ALPHA_COMPARE_THRESHOLD, 0);
        assert_eq!((p.alpha_compare_ref >> 24) & 0xFF, 0);
        assert_eq!(
            alpha_gate(p.flags, p.alpha_compare_ref),
            AlphaGate::GreaterOrEqual(TEX_EDGE_MIN_ALPHA)
        );
    }

    #[test]
    fn alpha_compare_threshold_is_packed_with_its_reference_alpha() {
        // RE-195: only meaningful once a real `G_SETBLENDCOLOR` gave it a
        // reference value.
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.alpha_compare_threshold = true;
        mesh.primitives[0].material.blend_color = Some([0x11, 0x22, 0x33, 0x80]);
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let p = pack.prim(0).unwrap();

        assert_ne!(p.flags & flags::ALPHA_COMPARE_THRESHOLD, 0);
        assert_eq!((p.alpha_compare_ref >> 24) & 0xFF, 0x80);
    }

    #[test]
    fn alpha_compare_threshold_is_packed_alongside_alpha_test() {
        // A nonzero threshold implies the existing `alpha > 0` cutout
        // approximation, so both gates fit the GE's one comparison.
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.alpha_test = true;
        mesh.primitives[0].material.alpha_compare_threshold = true;
        mesh.primitives[0].material.blend_color = Some([0x11, 0x22, 0x33, 0x80]);
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let p = pack.prim(0).unwrap();

        assert_ne!(p.flags & flags::ALPHA_COMPARE_THRESHOLD, 0);
        assert_eq!((p.alpha_compare_ref >> 24) & 0xFF, 0x80);
    }

    #[test]
    fn alpha_compare_threshold_needs_a_real_blend_color() {
        // A list that never set `G_SETBLENDCOLOR` has no real reference
        // value to compare against; packing it anyway would invent a
        // threshold of zero that always passes, silently different from
        // "no compare at all" only by chance.
        let mut mesh = sample_mesh();
        mesh.primitives[0].material.alpha_compare_threshold = true;
        let mut w = PackWriter::new();
        w.add_mesh(&mesh, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let p = pack.prim(0).unwrap();

        assert_eq!(p.flags & flags::ALPHA_COMPARE_THRESHOLD, 0);
    }

    /// The declared stride must match the struct the GE is told to read.
    #[test]
    fn vertex_size_matches_the_struct() {
        assert_eq!(VERTEX_SIZE, core::mem::size_of::<PackedVertex>());
    }

    #[test]
    fn vertices_are_packed_at_the_declared_stride() {
        // Unlit, so the colour bytes pass through untouched and this test
        // isolates stride rather than also depending on the lighting bake.
        let mut m = sample_mesh();
        m.primitives[0].material.lit = false;
        // `sample_mesh`'s `prim_color` is a `combiner_shade_scale` result
        // (RE-106), not a literal colour: it would multiply into every
        // vertex here too, defeating this test's own point.
        m.primitives[0].material.prim_color = None;
        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let m = pack.mesh(0).unwrap();

        let v = pack.vertices(&m).unwrap();
        assert_eq!(v.len(), 3 * VERTEX_SIZE);

        // First vertex: u=32, v=64, colour ABGR, raw signed normal, then
        // x/y/z.  The normal must survive even while this primitive is drawn
        // unlit: the GE-lighting path selects it later from the material.
        assert_eq!(i16::from_le_bytes([v[0], v[1]]), 32);
        assert_eq!(i16::from_le_bytes([v[2], v[3]]), 64);
        assert_eq!(u32_at(v, 4), 0x4433_2211);
        assert_eq!(&v[8..12], &[0x11, 0x22, 0x33, 0]);
        assert_eq!(i16::from_le_bytes([v[12], v[13]]), 1);
        assert_eq!(i16::from_le_bytes([v[14], v[15]]), 2);
        assert_eq!(i16::from_le_bytes([v[16], v[17]]), 3);

        // Check the SECOND vertex too. Only checking the first cannot detect a
        // wrong stride, which is exactly the bug this test missed once already.
        let s = VERTEX_SIZE;
        assert_eq!(i16::from_le_bytes([v[s + 12], v[s + 13]]), 4, "vertex 1 x");
        assert_eq!(i16::from_le_bytes([v[s + 14], v[s + 15]]), 5, "vertex 1 y");
        assert_eq!(i16::from_le_bytes([v[s + 16], v[s + 17]]), 6, "vertex 1 z");
        assert_eq!(u32_at(v, s + 4), 0xFFFF_FFFF, "vertex 1 colour");

        // And the third, so an off-by-one stride cannot slip through either.
        let t = 2 * VERTEX_SIZE;
        assert_eq!(i16::from_le_bytes([v[t + 12], v[t + 13]]), 7, "vertex 2 x");
    }

    #[test]
    fn every_ge_blob_is_sixteen_byte_aligned() {
        // Unaligned vertex or texture data renders garbage on the GE with no
        // error, so this is the invariant most worth asserting.
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![0xABu8; 128],
            swizzled: true,
            palette: alloc::vec![0xFF00_00FFu32; 16],
            levels: 1,
        };
        w.add_texture(&tex, false, false);
        w.add_mesh(&sample_mesh(), 0, 0, |_| Some(0), |_| None);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert!(
            pack.blob_offset.is_multiple_of(ALIGN),
            "blob region must be aligned"
        );

        let m = pack.mesh(0).unwrap();
        assert!(m.vertex_offset.is_multiple_of(ALIGN as u32));
        let p = pack.prim(0).unwrap();
        assert!(p.index_offset.is_multiple_of(ALIGN as u32));
        let t = pack.texture(0).unwrap();
        assert!(t.data_offset.is_multiple_of(ALIGN as u32));
        assert!(t.palette_offset.is_multiple_of(ALIGN as u32));

        // And the absolute positions within the file, which is what actually
        // reaches the hardware.
        assert!((pack.blob_offset + m.vertex_offset as usize).is_multiple_of(ALIGN));
        assert!((pack.blob_offset + t.data_offset as usize).is_multiple_of(ALIGN));
    }

    /// Descriptor sizes must match exactly what the writer emits. A mismatch
    /// silently misreads every entry after the first.
    #[test]
    fn descriptor_sizes_match_the_serialised_layout() {
        let mut w = PackWriter::new();
        let tex = |n: u8| PspTexture {
            width: 16 + n as u32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![n; 128],
            swizzled: false,
            palette: alloc::vec![0u32; 16],
            levels: 1,
        };
        for n in 0..4 {
            w.add_texture(&tex(n), false, false);
        }
        w.add_mesh(&sample_mesh(), 1, 2, |_| Some(3), |_| None);
        w.add_object(&chain_graph(3), 11, |_| None, &[]);
        let (ground, map) = sample_stage();
        w.add_stage(&ground, Some(&map), |_, _| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        // Every table is populated, so a wrong `SIZE` anywhere moves the blob.
        let expected_tables = Header::SIZE
            + pack.mesh_count as usize * MeshDesc::SIZE
            + pack.prim_count as usize * PrimDesc::SIZE
            + pack.texture_count as usize * TextureDesc::SIZE
            + pack.object_count as usize * ObjectDesc::SIZE
            + pack.node_count as usize * NodeDesc::SIZE
            + pack.stage_count as usize * StageDesc::SIZE
            + pack.line_count as usize * LineDesc::SIZE
            + pack.coll_vertex_count as usize * CollisionVertex::SIZE
            + pack.point_count as usize * MapPoint::SIZE
            + pack.file_count as usize * FileDesc::SIZE
            + pack.file_dep_count as usize * 2;
        // Exactly, not merely "at least": a `SIZE` that overstates its
        // descriptor still satisfies `>=` while every reader offset is wrong.
        assert_eq!(
            pack.blob_offset,
            align_up(expected_tables),
            "a descriptor SIZE disagrees with what the writer emitted"
        );

        // Every texture must read back with the width it was written with --
        // checking only index 0 cannot detect a wrong stride.
        for n in 0..4u32 {
            let t = pack.texture(n).expect("texture present");
            assert_eq!(t.width, 16 + n as u16, "texture {n} misread");
            assert_eq!(t.palette_len, 16, "texture {n} palette misread");
            assert_eq!(
                pack.texture_data(&t).unwrap()[0],
                n as u8,
                "texture {n} points at the wrong bytes"
            );
        }
    }

    /// Builds a graph of `n` nodes: a root plus a descending chain, each node
    /// translated 100 units along +x and carrying display list `0x100 * i`.
    fn chain_graph(n: usize) -> crate::scene::SceneGraph {
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let nodes = (0..n)
            .map(|i| DObjNode {
                desc: DObjDesc {
                    id: i as u32,
                    dl: Some(0x100 * i as u32),
                    translate: [100.0, 0.0, 0.0],
                    rotate: [0.0; 3],
                    scale: [1.0; 3],
                },
                parent: i.checked_sub(1),
            })
            .collect();
        SceneGraph {
            offset: 0x2000,
            nodes,
        }
    }

    /// `scene_deps` follows object → node → mesh (costume override first)
    /// → primitive → texture, and totals texel and CLUT bytes.
    #[test]
    fn scene_deps_follow_costumes_to_textures() {
        use crate::scene_deps::SceneDeps;
        let mut w = PackWriter::new();
        let tex = |fill: u8| PspTexture {
            width: 32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![fill; 128],
            swizzled: false,
            palette: alloc::vec![0xFF00_00FFu32; 16],
            levels: 1,
        };
        let base_tex = w.add_texture(&tex(1), false, false);
        let costume_tex = w.add_texture(&tex(2), false, false);
        let _unused_tex = w.add_texture(&tex(3), false, false);
        let base = w.add_mesh(&sample_mesh(), 1, 0, |_| Some(base_tex), |_| None);
        let costume = w.add_mesh(&sample_mesh(), 1, 0, |_| Some(costume_tex), |_| None);
        let object = w.add_object(&chain_graph(2), 7, |n| (n == 0).then_some(base), &[]);
        w.add_costume_override(0, 1, costume);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        let mut deps = SceneDeps::new();
        deps.add_object(&pack, object, 0);
        assert_eq!(deps.nodes.len(), 2);
        assert_eq!(deps.meshes.iter().copied().collect::<Vec<_>>(), [base]);
        assert_eq!(
            deps.textures.iter().copied().collect::<Vec<_>>(),
            [base_tex]
        );
        let f = deps.footprint(&pack);
        assert_eq!((f.texel_bytes, f.palette_bytes), (128, 64));

        let mut deps = SceneDeps::new();
        deps.add_object(&pack, object, 1);
        assert_eq!(
            deps.textures.iter().copied().collect::<Vec<_>>(),
            [costume_tex]
        );
        assert_eq!(deps.unresolved, 0);
    }

    #[test]
    fn objects_and_nodes_round_trip() {
        let mut w = PackWriter::new();
        // Two objects, so a wrong ObjectDesc::SIZE shows up as a misread second
        // entry rather than passing by luck -- the trap that made every texture
        // after the first read from the wrong offset.
        // Node index -> mesh index, the mapping the packer supplies.
        w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        w.add_object(&chain_graph(2), 22, |_| None, &[]);

        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.object_count(), 2);
        assert_eq!(pack.node_count(), 5);

        let a = pack.object(0).unwrap();
        let b = pack.object(1).unwrap();
        assert_eq!((a.first_node, a.node_count, a.source_file), (0, 3, 11));
        assert_eq!((b.first_node, b.node_count, b.source_file), (3, 2, 22));
        assert_eq!(a.source_offset, 0x2000);

        // Parent indices are absolute, so object 1's root must still be a root
        // and its child must point at node 3, not node 0.
        assert_eq!(pack.node(0).unwrap().parent, NodeDesc::NO_PARENT);
        assert_eq!(pack.node(1).unwrap().parent, 0);
        assert_eq!(pack.node(2).unwrap().parent, 1);
        assert_eq!(pack.node(3).unwrap().parent, NodeDesc::NO_PARENT);
        assert_eq!(pack.node(4).unwrap().parent, 3);

        // Nodes without a resolvable display list become pure transforms.
        assert_eq!(pack.node(2).unwrap().mesh, 2);
        assert_eq!(pack.node(4).unwrap().mesh, NodeDesc::NO_MESH);
    }

    #[test]
    fn costume_mesh_falls_back_to_the_nodes_own_mesh_when_untouched() {
        // RE-098: most nodes of a costume-bearing object draw identically at
        // every costume, so `costume_mesh` returning `None` (fall back to the
        // node's own baked `NodeDesc::mesh`) has to be the common case, not
        // an error path.
        let mut w = PackWriter::new();
        let object = w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        assert_eq!(w.object(object).unwrap().first_node, 0);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.costume_override_count(), 0);
        assert_eq!(pack.costume_mesh(1, 2), None);
        // Costume 0 is never stored -- it is exactly the node's own mesh --
        // so asking for it must also miss, even on a pack with real entries.
        assert_eq!(pack.costume_mesh(1, 0), None);
    }

    #[test]
    fn costume_mesh_returns_the_overriding_meshes_own_index() {
        let mut w = PackWriter::new();
        let object = w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        let first_node = w.object(object).unwrap().first_node;
        // Added out of (node, costume) order on purpose -- `finish` has to
        // sort before writing, not merely accept already-sorted input. Node
        // 1 changes at costumes 1 and 2; node 2 never changes -- the real
        // archive shape (RE-098), not every node overridden uniformly.
        w.add_costume_override(first_node + 1, 2, 91);
        w.add_costume_override(first_node, 1, 80);
        w.add_costume_override(first_node + 1, 1, 90);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.costume_override_count(), 3);
        assert_eq!(pack.costume_mesh(first_node, 1), Some(80));
        assert_eq!(pack.costume_mesh(first_node + 1, 1), Some(90));
        assert_eq!(pack.costume_mesh(first_node + 1, 2), Some(91));
        // Verified capable of failing: a lookup for a node/costume pair that
        // was never added must miss, not return a neighbouring entry -- the
        // binary search's exact-match `Ordering::Equal` arm is what this
        // pins, not just "the table has two rows now".
        assert_eq!(pack.costume_mesh(first_node + 1, 3), None);
        assert_eq!(pack.costume_mesh(first_node + 2, 1), None);
        assert_eq!(pack.costume_mesh(first_node, 2), None);
        // Costume 0 must never be readable back even if somehow present in
        // the raw table -- `costume_mesh` short-circuits on it before ever
        // reaching the search.
        assert_eq!(pack.costume_mesh(first_node + 1, 0), None);
    }

    #[test]
    fn object_costume_count_finds_the_highest_costume_within_its_own_node_range() {
        let mut w = PackWriter::new();
        // Two objects, so a wrong node-range bound could leak the second
        // object's overrides into the first's count instead of stopping at
        // its own `node_count`.
        let a = w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        let b = w.add_object(&chain_graph(2), 22, |n| Some(n as u32), &[]);
        let a_first = w.object(a).unwrap().first_node;
        let b_first = w.object(b).unwrap().first_node;
        w.add_costume_override(a_first + 1, 1, 90);
        w.add_costume_override(a_first + 2, 3, 91);
        w.add_costume_override(b_first, 1, 92);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(
            pack.object_costume_count(&pack.object(a).unwrap()),
            4,
            "highest costume named for object a is 3, so it has costumes 0..=3"
        );
        assert_eq!(
            pack.object_costume_count(&pack.object(b).unwrap()),
            2,
            "object b's own override must not see object a's costume-3 entry"
        );
    }

    #[test]
    fn object_costume_count_is_one_when_the_object_has_no_overrides() {
        let mut w = PackWriter::new();
        let a = w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        // Another object *does* have overrides, so this pins that an empty
        // table isn't the only way to read back "just costume 0".
        let b = w.add_object(&chain_graph(2), 22, |n| Some(n as u32), &[]);
        let b_first = w.object(b).unwrap().first_node;
        w.add_costume_override(b_first, 5, 90);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.object_costume_count(&pack.object(a).unwrap()), 1);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn node_transforms_accumulate_and_are_scaled_into_vertex_space() {
        let mut w = PackWriter::new();
        w.add_object(&chain_graph(3), 0, |_| None, &[]);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        // Each link adds 100 world units, and the translation column is divided
        // by MODEL_SCALE so it matches the i16 vertex positions the GE
        // normalises by the same factor (RE-020). Without this the hierarchy
        // would assemble 32768x too large relative to its own geometry.
        for (i, expect) in [100.0f32, 200.0, 300.0].into_iter().enumerate() {
            let n = pack.node(i as u32).unwrap();
            let got = n.world[12] * MODEL_SCALE;
            assert!((got - expect).abs() < 1e-2, "node {i}: {got} != {expect}");
        }
    }

    #[test]
    fn texture_round_trips_with_palette() {
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![0xABu8; 128],
            swizzled: true,
            palette: alloc::vec![0xFF00_00FFu32; 16],
            levels: 1,
        };
        w.add_texture(&tex, false, false);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let t = pack.texture(0).unwrap();
        assert_eq!((t.width, t.height, t.stride), (32, 8, 32));
        assert_eq!(t.psm, Psm::PsmT4 as u8);
        assert_eq!(t.swizzled, 1);
        assert_eq!(t.palette_len, 16);

        assert_eq!(pack.texture_data(&t).unwrap(), &[0xABu8; 128]);
        let pal = pack.palette_data(&t).unwrap();
        assert_eq!(pal.len(), 64);
        assert_eq!(u32_at(pal, 0), 0xFF00_00FF);
    }

    #[test]
    fn fighter_shadow_texture_keeps_its_semantic_role() {
        let mut w = PackWriter::new();
        let texture = PspTexture {
            width: 32,
            height: 32,
            stride: 32,
            format: Psm::Psm8888,
            data: alloc::vec![0xA5; 32 * 32 * 4],
            swizzled: true,
            palette: alloc::vec![],
            levels: 1,
        };
        w.add_fighter_shadow_texture(&texture);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(
            pack.texture(0).unwrap().role,
            TextureDesc::ROLE_FIGHTER_SHADOW
        );
    }

    #[test]
    fn particle_bank_round_trips_scripts_series_and_frames() {
        let code = [0x00, 0xFF, 0, 0];
        let image = [0x12, 0x34];
        let script = crate::particle::Script {
            kind: 2,
            texture_id: 0,
            generator_lifetime: 7,
            particle_lifetime: 11,
            flags: 0x1234,
            gravity: -0.5,
            friction: 0.75,
            velocity: [1.0, 2.0, 3.0],
            unknown_20: 4.0,
            unknown_24: 5.0,
            update_rate: -1.0,
            size: 16.0,
            bytecode: &code,
        };
        let source_texture = crate::particle::Texture {
            format: crate::texture::Format::I,
            size: crate::texture::BitSize::Bits4,
            width: 2,
            height: 2,
            flags: 1,
            images: alloc::vec![&image],
            palettes: alloc::vec![],
        };
        let frame = PspTexture {
            width: 2,
            height: 2,
            stride: 2,
            format: Psm::PsmT4,
            data: alloc::vec![0x12, 0x34],
            swizzled: false,
            palette: crate::psp_texture::intensity_palette(crate::texture::BitSize::Bits4),
            levels: 1,
        };

        let mut writer = PackWriter::new();
        writer.add_particle_bank(&[script], &[source_texture], &[alloc::vec![frame]]);
        let bytes = writer.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(
            (pack.particle_bank_count(), pack.particle_script_count()),
            (1, 1)
        );
        let bank = pack.particle_bank(0).unwrap();
        assert_eq!((bank.script_count, bank.texture_count), (1, 1));
        let packed_script = pack.particle_script(bank.first_script).unwrap();
        assert_eq!(
            (packed_script.kind, packed_script.particle_lifetime),
            (2, 11)
        );
        assert_eq!(
            pack.particle_bytecode(&packed_script),
            Some(code.as_slice())
        );
        let series = pack.particle_texture(bank.first_texture).unwrap();
        assert_eq!((series.frame_count, series.width, series.height), (1, 2, 2));
        assert_eq!(
            pack.texture(series.first_frame).unwrap().psm,
            Psm::PsmT4 as u8
        );
    }

    #[test]
    fn a_framebuffer_texture_round_trips_with_no_baked_bytes() {
        // RE-099/RE-100, VERSION 14: added after an ordinary texture, so a
        // wrong `TextureDesc::SIZE` (the exact bug the doc comment on
        // `TextureDesc::SIZE` describes) would misread this one's offset,
        // not just its own -- the same guard `texture_round_trips_with_palette`
        // exercises for `mat_anim`.
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![0xABu8; 128],
            swizzled: true,
            palette: alloc::vec![0xFF00_00FFu32; 16],
            levels: 1,
        };
        w.add_texture(&tex, false, false);
        w.add_framebuffer_texture(300, 6);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();

        let normal = pack.texture(0).unwrap();
        assert_eq!(normal.role, TextureDesc::ROLE_NORMAL);

        let fb = pack.texture(1).unwrap();
        assert_eq!(fb.role, TextureDesc::ROLE_FRAMEBUFFER);
        assert_eq!((fb.width, fb.height), (300, 6));
        assert_eq!(
            fb.stride, 512,
            "stride must pad to a power of two like every other texture"
        );
        assert_eq!(fb.data_len, 0, "a framebuffer entry has no baked bytes");
        assert_eq!(fb.palette_len, 0);
        assert_eq!(fb.mat_anim, TextureDesc::NO_ANIM);
    }

    #[test]
    fn texture_source_record_round_trips() {
        // RE-336, VERSION 37: the second descriptor reads its fields from
        // the right offset only if `TextureDesc::SIZE` matches the writer.
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 8,
            height: 8,
            stride: 8,
            format: Psm::Psm8888,
            data: alloc::vec![0x11u8; 256],
            swizzled: false,
            palette: Vec::new(),
            levels: 1,
        };
        let raw = w.add_texture(&tex, false, false);
        let compensated = w.add_texture(&tex, false, false);
        w.set_texture_source(raw, b"raw", false);
        w.set_texture_source(compensated, b"source", true);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        let a = pack.texture(raw).unwrap();
        // One colour: both are stored palettized (RE-491).
        assert_eq!(a.texels, TextureDesc::TEXELS_PALETTIZED);
        assert_eq!(a.psm, Psm::PsmT4 as u8);
        assert_eq!(a.source_digest, source_digest(b"raw"));
        let b = pack.texture(compensated).unwrap();
        assert_eq!(
            b.texels,
            TextureDesc::TEXELS_COMPENSATED | TextureDesc::TEXELS_PALETTIZED
        );
        assert_eq!(b.source_digest, source_digest(b"source"));
        assert_ne!(a.source_digest, b.source_digest);
        // FNV-1a's published 32-bit value for "a".
        assert_eq!(source_digest(b"a"), 0xE40C_292C);
    }

    #[test]
    fn lit_vertices_are_shaded_from_their_normal() {
        // A normal pointing straight at the light must be brightest; one facing
        // away must fall back to ambient, not go black.
        let toward = [
            (LIGHT_DIR[0] * 127.0) as i8 as u8,
            (LIGHT_DIR[1] * 127.0) as i8 as u8,
            (LIGHT_DIR[2] * 127.0) as i8 as u8,
            0xAB,
        ];
        let away = [
            (-LIGHT_DIR[0] * 127.0) as i8 as u8,
            (-LIGHT_DIR[1] * 127.0) as i8 as u8,
            (-LIGHT_DIR[2] * 127.0) as i8 as u8,
            0xAB,
        ];

        let bright = shade_normal(toward);
        let dark = shade_normal(away);

        assert!(bright[0] > 240, "facing the light should be near-white");
        assert_eq!(dark[0], (AMBIENT * 255.0) as u8, "away = ambient floor");
        assert!(dark[0] > 0, "must not be pure black");
        // Grey, and alpha preserved.
        assert_eq!(bright[0], bright[1]);
        assert_eq!(bright[1], bright[2]);
        assert_eq!(bright[3], 0xAB);
        assert_eq!(dark[3], 0xAB);
    }

    /// RE-424: an unlit vertex keeps its colour even when its bytes read as
    /// a unit normal, and a lit one is shaded; the bytes' shape decides
    /// nothing.
    #[test]
    fn an_unlit_normal_shaped_colour_keeps_its_colour() {
        let pack_colour = |lit: bool| {
            let mut m = sample_mesh();
            m.primitives[0].material.lit = false;
            m.primitives[0].material.prim_color = None;
            // Yoshi's Island's right platform top (file 111 + 0x48E0).
            m.vertices[1].rgba = [227, 227, 132, 255];
            m.vertices[1].lit = lit;
            let mut w = PackWriter::new();
            w.add_mesh(&m, 0, 0, |_| None, |_| None);
            let bytes = w.finish();
            let pack = Pack::open(&bytes).unwrap();
            u32_at(
                pack.vertices(&pack.mesh(0).unwrap()).unwrap(),
                VERTEX_SIZE + 4,
            )
        };
        assert_eq!(pack_colour(false), 0xFF84_E3E3, "unlit colour kept");
        assert_ne!(pack_colour(true), 0xFF84_E3E3, "lit vertex shaded");
    }

    #[test]
    fn only_lit_primitives_get_their_vertices_shaded() {
        let mut m = sample_mesh();
        // Vertex 1 is white; unlit, it must survive untouched.
        m.primitives[0].material.lit = false;
        // Not a literal colour (RE-106); it would multiply into the "must
        // survive untouched" vertex below too.
        m.primitives[0].material.prim_color = None;
        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();
        assert_eq!(u32_at(v, VERTEX_SIZE + 4), 0xFFFF_FFFF, "unlit unchanged");

        // The same mesh marked lit must have that vertex replaced by a shade.
        let mut m = sample_mesh();
        m.primitives[0].material.lit = true;
        m.primitives[0].material.prim_color = None;
        // RE-241: `add_mesh` trusts each vertex's own load-time `lit`, not
        // the primitive's -- set it explicitly.
        for v in &mut m.vertices {
            v.lit = true;
        }
        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();
        assert_ne!(u32_at(v, VERTEX_SIZE + 4), 0xFFFF_FFFF, "lit was shaded");
    }

    #[test]
    fn unit_normals_are_distinguished_from_colours() {
        // A unit normal along an axis.
        assert!(looks_like_unit_normal([127, 0, 0, 255]));
        // A diagonal unit normal: 73² * 3 ≈ 15987.
        assert!(looks_like_unit_normal([73, 73, 73, 255]));
        // Opaque white is a colour, not a normal: (-1)² * 3 = 3.
        assert!(!looks_like_unit_normal([255, 255, 255, 255]));
        // Black likewise.
        assert!(!looks_like_unit_normal([0, 0, 0, 255]));
    }

    #[test]
    fn unlit_normal_shaped_bytes_are_drawn_as_their_colour() {
        // RE-424: the bytes' shape decides nothing. An unlit vertex whose
        // bytes read as a unit normal is drawn as that colour.
        let mut m = sample_mesh();
        m.primitives[0].material.lit = false;
        m.primitives[0].material.prim_color = None; // not a literal colour (RE-106)
        for v in &mut m.vertices {
            v.rgba = [127, 0, 0, 255];
            v.lit = false;
        }

        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();
        assert_eq!(u32_at(v, 4), 0xFF00_007F, "the colour is kept");
    }

    #[test]
    fn genuine_vertex_colours_are_left_alone() {
        let mut m = sample_mesh();
        m.primitives[0].material.lit = false;
        m.primitives[0].material.prim_color = None; // not a literal colour (RE-106)
        for v in &mut m.vertices {
            v.rgba = [255, 255, 255, 255]; // clearly a colour
        }
        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();
        assert_eq!(u32_at(v, 4), 0xFFFF_FFFF, "colours must survive untouched");
    }

    #[test]
    fn a_mixed_primitive_shades_only_its_lit_vertices() {
        // RE-103: a fighter's decal highlights (literal colour) and lit body
        // (normals) routinely share one primitive's vertex buffer, nowhere
        // near the old 80% per-primitive majority either way -- Fox's,
        // Falcon's, and Kirby's models measured splits as even as 20/80.
        // Voting sent every vertex on the minority side to the wrong
        // interpretation; deciding per-vertex must not.
        let mut m = sample_mesh();
        m.primitives[0].material.lit = false;
        m.primitives[0].material.prim_color = None; // not a literal colour (RE-106)
        m.vertices[0].rgba = [127, 0, 0, 255]; // a unit normal along x
        m.vertices[0].lit = true; // loaded under G_LIGHTING
        m.vertices[1].rgba = [255, 255, 255, 255]; // a genuine colour
        m.vertices[1].lit = false;
        m.primitives[0].indices = alloc::vec![0, 1, 0]; // both in one primitive

        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();

        let normal_shaded = u32_at(v, 4);
        let c = normal_shaded;
        let (r, g, b) = (c as u8, (c >> 8) as u8, (c >> 16) as u8);
        assert_eq!(r, g, "the lit vertex must be shaded to grey");
        assert_eq!(g, b);

        assert_eq!(
            u32_at(v, VERTEX_SIZE + 4),
            0xFFFF_FFFF,
            "the unlit vertex in the same primitive must survive untouched"
        );
    }

    #[test]
    fn unlit_prim_color_scale_is_baked_by_push_vertex_not_pack_time() {
        // RE-106/RE-240: `material.prim_color` is `combiner_shade_scale`'s
        // result (RE-043) whenever the combiner is a `SHADE * PRIMITIVE`
        // shape -- e.g. Mario's own hat (file 296, offset 0x1E80). For an
        // *unlit* vertex, `mesh.rs`'s `push_vertex` already folds this scale
        // into the vertex bytes before `add_mesh` ever sees them (real
        // `Mesh`es always arrive this way); this test feeds `add_mesh` a
        // vertex that already looks like `push_vertex`'s output (mid-grey
        // scaled by a pure-red constant) and checks `add_mesh` leaves it
        // alone rather than applying the same scale a second time -- RE-240
        // found and fixed exactly that double application.
        let mut m = sample_mesh();
        m.primitives[0].material.lit = false;
        m.primitives[0].material.prim_color = Some([255, 0, 0, 255]); // pure red scale
        for v in &mut m.vertices {
            v.rgba = [200, 0, 0, 255]; // `push_vertex`'s own already-scaled output
        }

        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();

        let c = u32_at(v, 4);
        let (r, g, b) = (c as u8, (c >> 8) as u8, (c >> 16) as u8);
        assert_eq!(
            r, 200,
            "already-scaled red must survive untouched, not be scaled again"
        );
        assert_eq!(g, 0);
        assert_eq!(b, 0);
        assert_eq!(
            pack.prim(0).unwrap().prim_color,
            0xFF00_00FF,
            "runtime lighting must retain the same red SHADE scale"
        );
    }

    #[test]
    fn lit_prim_color_scale_is_applied_after_shading_not_onto_the_raw_normal() {
        // RE-240: for a *lit* vertex the raw bytes are a normal, not a
        // shade, so `push_vertex` (mesh.rs) leaves them untouched -- the
        // scale has nowhere to apply until `add_mesh` computes an actual
        // shade from that normal via `shade_normal`. A normal pointing
        // straight at the light shades to near-white; scaling that by a
        // pure-red `prim_color` must zero green/blue while leaving red at
        // the shaded (not literal 255) intensity.
        let toward = [
            (LIGHT_DIR[0] * 127.0) as i8 as u8,
            (LIGHT_DIR[1] * 127.0) as i8 as u8,
            (LIGHT_DIR[2] * 127.0) as i8 as u8,
            255,
        ];
        let expected_shade = shade_normal(toward)[0];

        let mut m = sample_mesh();
        m.primitives[0].material.lit = true;
        m.primitives[0].material.prim_color = Some([255, 0, 0, 255]); // pure red scale
        for v in &mut m.vertices {
            v.rgba = toward;
            // RE-241: `add_mesh` trusts each vertex's own load-time `lit`.
            v.lit = true;
        }

        let mut w = PackWriter::new();
        w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let v = pack.vertices(&pack.mesh(0).unwrap()).unwrap();

        let c = u32_at(v, 4);
        let (r, g, b) = (c as u8, (c >> 8) as u8, (c >> 16) as u8);
        assert_eq!(
            r, expected_shade,
            "red channel keeps the shaded intensity, not a literal 255"
        );
        assert_eq!(g, 0, "green is zeroed by the scale");
        assert_eq!(b, 0, "blue is zeroed by the scale");
        // The raw normal must still reach `nx`/`ny`/`nz` unscaled -- the
        // scale only affects the baked-light colour, never the normal
        // runtime GE lighting reads back.
        assert_eq!(v[8] as i8, toward[0] as i8);
        assert_eq!(v[9] as i8, toward[1] as i8);
        assert_eq!(v[10] as i8, toward[2] as i8);
        assert_eq!(
            pack.prim(0).unwrap().prim_color,
            0xFF00_00FF,
            "runtime lighting must retain the same red SHADE scale"
        );
    }

    #[test]
    fn untextured_primitive_has_no_palette() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.texture_count(), 0);
        assert!(pack.texture(0).is_none());
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(Pack::open(&[]), Err(PackError::TooSmall)));
        assert!(matches!(Pack::open(&[0u8; 8]), Err(PackError::TooSmall)));
    }

    #[test]
    fn rejects_bad_magic_and_version() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let mut bytes = w.finish();

        let good = bytes.clone();
        bytes[0] = 0xFF;
        assert!(matches!(Pack::open(&bytes), Err(PackError::BadMagic(_))));

        let mut bytes = good.clone();
        bytes[4] = 0xEE;
        assert!(matches!(Pack::open(&bytes), Err(PackError::BadVersion(_))));

        assert!(Pack::open(&good).is_ok());
    }

    #[test]
    fn rejects_truncated_file() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let resident = Pack::open(&bytes).unwrap().resident_len();
        let truncated = &bytes[..resident - 8];
        assert!(matches!(Pack::open(truncated), Err(PackError::OutOfBounds)));
    }

    #[test]
    fn the_blob_groups_by_archive_file() {
        let mut w = PackWriter::new();
        let tex = |n: u8| PspTexture {
            width: 16,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![n; 64],
            swizzled: false,
            palette: alloc::vec![u32::from(n); 16],
            levels: 1,
        };
        // Texture 0 is file 7's alone, texture 1 both files', texture 2
        // nobody's.
        for n in 0..3 {
            w.add_texture(&tex(n + 1), false, false);
        }
        w.add_mesh(&sample_mesh(), 9, 0, |_| Some(1), |_| None);
        w.add_mesh(&sample_mesh(), 7, 0, |_| Some(0), |_| None);
        w.add_mesh(&sample_mesh(), 7, 0x40, |_| Some(1), |_| None);
        w.set_file_deps(9, &[7, 3]);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        let files: Vec<FileDesc> = (0..pack.file_count())
            .filter_map(|i| pack.file_at(i))
            .collect();
        assert_eq!(files.iter().map(|f| f.file).collect::<Vec<_>>(), [7, 9]);
        assert_eq!(pack.file_index(9), Some(1));
        assert_eq!(pack.file_index(8), None);
        assert_eq!(
            (0..files[1].dep_count)
                .filter_map(|k| pack.file_dep(&files[1], k))
                .collect::<Vec<_>>(),
            [7, 3]
        );
        let within = |f: &FileDesc, off: u32| off >= f.blob_start && off < f.blob_start + f.len;
        // The shared textures stay before every file.
        for t in [1, 2] {
            assert!(pack.texture(t).unwrap().data_offset < pack.shared_len());
        }
        assert!(within(&files[0], pack.texture(0).unwrap().data_offset));
        for (m, f) in [(0, &files[1]), (1, &files[0]), (2, &files[0])] {
            let mesh = pack.mesh(m).unwrap();
            assert!(within(f, mesh.vertex_offset));
            assert_eq!(
                pack.file_at_offset(mesh.vertex_offset),
                pack.file_index(f.file)
            );
            let prim = pack.prim(mesh.first_prim).unwrap();
            assert!(within(f, prim.index_offset));
        }
        // Every texture still reads its own bytes.
        for t in 0..3u8 {
            let d = pack.texture(u32::from(t)).unwrap();
            assert_eq!(pack.texture_data(&d).unwrap(), &[t + 1; 64][..]);
        }

        // Opened on the resident bytes only, the files' bytes are absent.
        let resident = &bytes[..pack.resident_len()];
        let short = Pack::open(resident).unwrap();
        assert!(short.vertices(&short.mesh(0).unwrap()).is_none());
        assert!(short.texture_data(&short.texture(1).unwrap()).is_some());
    }

    #[test]
    fn many_meshes_keep_their_own_vertex_buffers() {
        let mut w = PackWriter::new();
        for i in 0..5u32 {
            w.add_mesh(&sample_mesh(), i, i * 16, |_| None, |_| None);
        }
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.mesh_count(), 5);

        let mut offsets = alloc::vec![];
        for i in 0..5 {
            let m = pack.mesh(i).unwrap();
            assert_eq!(m.source_file, i);
            assert_eq!(pack.vertices(&m).unwrap().len(), 3 * VERTEX_SIZE);
            offsets.push(m.vertex_offset);
        }
        offsets.dedup();
        assert_eq!(offsets.len(), 5, "each mesh gets distinct storage");
    }

    // -----------------------------------------------------------------------
    // Stages
    // -----------------------------------------------------------------------

    /// Dream Land in miniature: a wide main platform, one floating platform,
    /// and two player spawns. Layer 0 and layer 2 are occupied, 1 and 3 are
    /// not — real stages leave slots empty, and a packer that just appended
    /// layers in order would silently shift them.
    fn sample_stage() -> (crate::stage::GroundData, crate::collision::CollisionMap) {
        use crate::collision::{CollisionLine, CollisionMap, CollisionVertex as V, LineKind};
        use crate::stage::{Bounds, GroundData, GroundLayer};

        let ground = GroundData {
            file: 104,
            offset: 0x14,
            layers: alloc::vec![
                GroundLayer {
                    index: 0,
                    graph: (33, 0x2000),
                    mobjsub_table: None,
                    anim_joints: None,
                    matanim_joints: None,
                },
                GroundLayer {
                    index: 2,
                    graph: (44, 0x2000),
                    mobjsub_table: None,
                    anim_joints: None,
                    matanim_joints: None,
                },
            ],
            map_geometry: Some((104, 0x400)),
            map_nodes: None,
            camera_bounds: Bounds {
                top: 1600,
                bottom: -600,
                right: 2400,
                left: -2400,
            },
            map_bounds: Bounds {
                top: 2500,
                bottom: -1500,
                right: 3500,
                left: -3500,
            },
            bgm_id: 0x11,
            // Deliberately non-zero in every component: a pack round-trip
            // must not silently retain only the camera's Z component.
            light_angle: [20.0, 45.0, -0.174_532_94],
            emblem_colors: [
                [0xFF, 0, 0],
                [0, 0, 0xFF],
                [0xFF, 0xFF, 0],
                [0, 0xFF, 0],
                [0xDC; 3],
            ],
            fog_color: [0x10, 0x20, 0x30],
            wallpaper: None,
            item_weights: None,
            camera_team_bounds: crate::stage::Bounds {
                top: 1200,
                bottom: -900,
                right: 1700,
                left: -1800,
            },
            map_team_bounds: crate::stage::Bounds {
                top: 9000,
                bottom: -4200,
                right: 9500,
                left: -9400,
            },
            zoom_start: [110, 220, 330],
            zoom_end: [-110, -220, -330],
        };

        let v = |vertex_id, x, y, flags| V {
            vertex_id,
            pos: [x, y],
            flags,
        };
        let map = CollisionMap {
            lines: alloc::vec![
                CollisionLine {
                    yakumono: 0,
                    kind: LineKind::Floor,
                    id: 3,
                    points: alloc::vec![v(5, -2318, 0, 0x8000), v(6, 2318, 0, 0)],
                },
                CollisionLine {
                    yakumono: 0,
                    kind: LineKind::Floor,
                    id: 1,
                    points: alloc::vec![
                        v(15, 951, 907, 1),
                        v(14, 1421, 907, 1),
                        v(13, 1892, 907, 1)
                    ],
                },
                CollisionLine {
                    yakumono: 1,
                    kind: LineKind::RightWall,
                    id: 5,
                    points: alloc::vec![v(6, 2318, 0, 0), v(8, 2290, -331, 0)],
                },
            ],
            map_objects: alloc::vec![
                crate::collision::MapObject {
                    kind: 0,
                    pos: [0, 6],
                },
                crate::collision::MapObject {
                    kind: 1,
                    pos: [-1397, 906],
                },
            ],
        };
        (ground, map)
    }

    #[test]
    fn stage_hazard_data_round_trips_per_stage() {
        let (ground, map) = sample_stage();
        let mut other = ground.clone();
        other.file = 0x101;
        let mut w = PackWriter::new();
        w.add_stage(&ground, Some(&map), |_, _| None);
        let zebes = w.add_stage(&other, None, |_, _| None);
        w.set_stage_hazard(zebes, [0, 16, 80, 130, 0, 30, 1], -282.725);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let plain = pack.stage(0).unwrap();
        assert_eq!((plain.hazard, plain.hazard_surface_y), ([0; 7], 0.0));
        assert_eq!(pack.stage_of_file(0x101), Some(1));
        assert_eq!(pack.stage_of_file(0x102), None);
        let s = pack.stage(1).unwrap();
        assert_eq!(s.hazard, [0, 16, 80, 130, 0, 30, 1]);
        assert_eq!(s.hazard_surface_y, -282.725);
        // The trailing fields sit after the camera angle, not over it.
        assert_eq!(s.camera_light_angle_z, plain.camera_light_angle_z);
    }

    #[test]
    fn a_stage_round_trips_with_its_collision() {
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        w.add_stage(&ground, Some(&map), |_, _| None);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.stage_count(), 1);
        let s = pack.stage(0).unwrap();
        assert_eq!((s.source_file, s.source_offset), (104, 0x14));
        assert_eq!(s.bgm_id, 0x11);
        assert_eq!(s.camera.top, 1600);
        assert_eq!((s.team_camera.bottom, s.team_camera.left), (-900, -1800));
        assert_eq!((s.team_bounds.top, s.team_bounds.left), (9000, -9400));
        assert_eq!(s.camera.left, -2400);
        assert_eq!(s.bounds.bottom, -1500);
        assert_eq!(s.emblem_colors[1], [0, 0, 0xFF]);
        assert_eq!(s.emblem_colors[3], [0, 0xFF, 0]);
        assert_eq!(s.emblem_colors[4], [0xDC; 3]);
        assert_eq!(s.fog_color, [0x10, 0x20, 0x30]);
        assert_eq!((s.team_camera.top, s.team_camera.bottom), (1200, -900));
        assert_eq!((s.team_bounds.right, s.team_bounds.left), (9500, -9400));

        let lines: alloc::vec::Vec<LineDesc> = pack.stage_lines(&s).collect();
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0].kind, line_kind::FLOOR);
        assert_eq!(lines[0].id, 3);
        assert_eq!(lines[2].kind, line_kind::RIGHT_WALL);
        assert_eq!(lines[2].yakumono, 1);

        // The main platform: two points, symmetric about the origin, with the
        // first carrying its surface flags.
        let pts: alloc::vec::Vec<CollisionVertex> = pack.line_vertices(&lines[0]).collect();
        assert_eq!(pts.len(), 2);
        assert_eq!((pts[0].x, pts[0].y), (-2318, 0));
        assert_eq!((pts[1].x, pts[1].y), (2318, 0));
        assert_eq!(pts[0].flags, 0x8000);
        assert_eq!(pts[0].vertex_id, 5);
        assert_eq!(pts[1].vertex_id, 6);
        let wall_start = pack.line_vertices(&lines[2]).next().unwrap();
        assert_eq!(wall_start.vertex_id, pts[1].vertex_id);

        // A three-point polyline stays three points, not collapsed to a
        // segment: `vertex_count` is a point count (RE-029).
        assert_eq!(lines[1].vertex_count, 3);
        let pts: alloc::vec::Vec<CollisionVertex> = pack.line_vertices(&lines[1]).collect();
        assert_eq!(pts.len(), 3);
        assert_eq!(pts[1].x, 1421);
        assert_eq!(pts[1].vertex_id, 14);
    }

    #[test]
    fn empty_layer_slots_stay_empty() {
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        // Both named graphs resolve, but they belong in slots 0 and 2.
        w.add_stage(&ground, Some(&map), |file, offset| match (file, offset) {
            (33, 0x2000) => Some(7),
            (44, 0x2000) => Some(9),
            _ => None,
        });
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let s = pack.stage(0).unwrap();
        assert_eq!(s.layers, [7, StageDesc::NO_LAYER, 9, StageDesc::NO_LAYER]);
        assert_eq!(s.light_angle_xy, [20.0, 45.0]);
        assert_eq!(s.camera_light_angle_z, -0.174_532_94);
    }

    #[test]
    fn a_layer_whose_object_was_never_packed_is_reported_as_absent() {
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        w.add_stage(&ground, Some(&map), |file, _| (file == 33).then_some(7));
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.stage(0).unwrap().layers[2], StageDesc::NO_LAYER);
    }

    #[test]
    fn spawns_are_found_by_player_number() {
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        w.add_stage(&ground, Some(&map), |_, _| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let s = pack.stage(0).unwrap();

        let p1 = pack.spawn(&s, 0).expect("player 1 start");
        assert_eq!((p1.x, p1.y), (0, 6));
        let p2 = pack.spawn(&s, 1).expect("player 2 start");
        assert_eq!((p2.x, p2.y), (-1397, 906));
        assert!(pack.spawn(&s, 3).is_none(), "this fixture has only two");
    }

    #[test]
    fn a_second_stage_does_not_read_the_first_ones_bytes() {
        // The trap `TextureDesc::SIZE` fell into: a wrong descriptor size still
        // reads entry 0 correctly and mangles every entry after it.
        let (ground, map) = sample_stage();
        let mut other = ground.clone();
        other.file = 200;
        other.bgm_id = 0x22;
        other.camera_bounds.top = 999;

        let mut w = PackWriter::new();
        w.add_stage(&ground, Some(&map), |_, _| None);
        w.add_stage(&other, None, |_, _| None);

        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.stage_count(), 2);

        let b = pack.stage(1).unwrap();
        assert_eq!((b.source_file, b.bgm_id, b.camera.top), (200, 0x22, 999));
        // A stage whose geometry could not be read still carries its bounds.
        assert_eq!(b.line_count, 0);
        assert_eq!(b.point_count, 0);
        // And it must not borrow the first stage's lines.
        assert_eq!(b.first_line, 3);
        assert_eq!(pack.stage_lines(&b).count(), 0);
    }

    #[test]
    fn stage_tables_do_not_disturb_the_geometry_tables() {
        // Stages sit after the node table, so a wrong size here would silently
        // move the blob and corrupt vertices rather than fail to load.
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 42, 0x1000, |_| None, |_| None);
        w.add_object(&chain_graph(3), 11, |n| Some(n as u32), &[]);
        w.add_stage(&ground, Some(&map), |_, _| None);

        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let m = pack.mesh(0).unwrap();
        assert_eq!(m.source_file, 42);
        assert_eq!(pack.vertices(&m).unwrap().len(), 3 * VERTEX_SIZE);
        assert_eq!(pack.node(2).unwrap().mesh, 2);
        assert_eq!(pack.stage(0).unwrap().bgm_id, 0x11);
        assert_eq!(pack.coll_vertex_count(), 7);
        assert_eq!(pack.point_count(), 2);
    }

    #[test]
    fn a_pack_with_no_stages_still_loads() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.stage_count(), 0);
        assert!(pack.stage(0).is_none());
        assert!(pack.line(0).is_none());
        assert!(pack.coll_vertex(0).is_none());
        assert!(pack.map_point(0).is_none());
        assert_eq!(pack.fighter_count(), 0);
        assert!(pack.fighter(0).is_none());
    }

    /// Mario's real animation lengths, as `romtool anims` reads them.
    fn sample_anims() -> crate::anim::FighterLengths {
        crate::anim::FighterLengths {
            name: "Mario",
            frames: {
                // Mario's seven timed lengths; the looping slots have none.
                let mut f = [0u16; crate::anim::SLOT_COUNT];
                f[..7].copy_from_slice(&[23, 12, 23, 8, 12, 7, 25]);
                f
            },
        }
    }

    fn sample_fighter(kind: u8) -> crate::fighter::Fighter {
        use crate::fighter::{FighterAttributes, FighterFile, ObjectColl};
        crate::fighter::Fighter {
            file: FighterFile {
                kind,
                name: "Mario",
                file: 203,
                offset: 0x0428,
                specials: [None; 4],
            },
            setup_parts: 0x00FF_FFFF,
            animlock: 0,
            attributes: FighterAttributes {
                size: 1.12,
                walkslow_anim_length: 90.0,
                walkmiddle_anim_length: 60.0,
                walkfast_anim_length: 40.0,
                throw_walkslow_anim_length: 0.0,
                throw_walkmiddle_anim_length: 0.0,
                throw_walkfast_anim_length: 0.0,
                rebound_anim_length: 16.0,
                walk_speed_mul: 0.3,
                traction: 1.5,
                dash_speed: 54.0,
                dash_decel: 2.8,
                run_speed: 44.0,
                kneebend_anim_length: 3.0,
                jump_vel_x: 0.35,
                jump_height_mul: 0.7,
                jump_height_base: 26.0,
                jumpaerial_vel_x: 0.35,
                jumpaerial_height: 0.9,
                air_accel: 0.025,
                air_speed_max_x: 30.0,
                air_friction: 0.2,
                gravity: 2.4,
                tvel_base: 44.0,
                tvel_fast: 70.0,
                jumps_max: 2,
                weight: 1.0,
                attack1_followup_frames: 24.0,
                dash_to_run: 14.0,
                shield_size: 260.0,
                shield_break_vel_y: 70.0,
                shadow_size: 200.0,
                jostle_width: 112.5,
                jostle_x: 0.0,
                is_metallic: false,
                cam_offset_y: 250.0,
                closeup_camera_zoom: 1600.0,
                camera_zoom: 1.0,
                camera_zoom_base: 500.0,
                map_coll: ObjectColl {
                    top: 320.0,
                    center: 190.0,
                    bottom: 0.0,
                    width: 150.0,
                },
                cliffcatch_coll: (400.0, 360.0),
                cliff_air_mask: 2,
                shade_color: [[0xFF, 0xFF, 0xFF, 0x50], [0, 0, 0, 0x50], [0; 4]],
                fog_color: [0xFF, 0, 0, 0],
            },
        }
    }

    #[test]
    fn a_fighter_round_trips_through_the_pack() {
        let mut w = PackWriter::new();
        w.add_fighter(&sample_fighter(0), &sample_anims());
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.fighter_count(), 1);
        let f = pack.fighter(0).unwrap();
        assert_eq!(f.kind, 0);
        assert_eq!(f.source_file, 203);
        assert_eq!(f.source_offset, 0x0428);
        // One field from each group, so a mis-ordered writer shows up.
        assert_eq!(f.walk_speed_mul, 0.3);
        assert_eq!(f.gravity, 2.4);
        assert_eq!(f.jumps_max, 2);
        assert_eq!(f.is_metallic, 0);
        assert_eq!(f.coll_top, 320.0);
        assert_eq!(f.coll_width, 150.0);
        assert_eq!(f.cliffcatch_height, 360.0);
        // The animation lengths land after the attribute scalars, so a stride
        // or ordering slip shows up here first.
        assert_eq!(f.dash_anim_length, 23.0);
        assert_eq!(f.turn_anim_length, 12.0);
        assert_eq!(f.pass_anim_length, 25.0);
        // The colours trail the cliff mask.
        assert_eq!(f.cliff_air_mask, 2);
        let shade = pack.fighter_shade(0).unwrap();
        assert_eq!(shade[0], [0xFF, 0xFF, 0xFF, 0x50]);
        assert_eq!(shade[1], [0, 0, 0, 0x50]);
        assert_eq!(shade[3], [0xFF, 0, 0, 0]);
        assert_eq!(pack.fighter_shade(1), None);
    }

    #[test]
    fn the_fighter_stride_matches_what_the_writer_emits() {
        // The reader indexes by `FighterDesc::SIZE`, so a struct that does not
        // serialise to exactly that many bytes reads the next fighter's data
        // rather than failing.
        let mut w = PackWriter::new();
        for k in 0..3 {
            w.add_fighter(&sample_fighter(k), &sample_anims());
        }
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.fighter_count(), 3);
        for k in 0..3 {
            assert_eq!(pack.fighter(k).unwrap().kind, k);
            assert_eq!(pack.fighter(k).unwrap().gravity, 2.4);
            assert_eq!(pack.fighter(k).unwrap().pass_anim_length, 25.0);
        }
        assert!(pack.fighter(3).is_none());
    }

    #[test]
    fn fighters_do_not_disturb_the_tables_before_them() {
        let (ground, map) = sample_stage();
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 42, 0x1000, |_| None, |_| None);
        w.add_stage(&ground, Some(&map), |_, _| None);
        w.add_fighter(&sample_fighter(0), &sample_anims());

        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let m = pack.mesh(0).unwrap();
        assert_eq!(pack.vertices(&m).unwrap().len(), 3 * VERTEX_SIZE);
        assert_eq!(pack.stage(0).unwrap().bgm_id, 0x11);
        assert_eq!(pack.point_count(), 2);
        assert_eq!(pack.fighter(0).unwrap().coll_top, 320.0);
    }

    #[test]
    fn an_animation_round_trips_with_its_joints_and_its_script() {
        let mut w = PackWriter::new();
        // Three joints: two animated, one not. The unanimated one is the
        // common case -- roughly a fifth of joints are left at rest by any
        // given animation -- and it must come back as NO_SCRIPT rather than
        // as a script at offset zero.
        let script = alloc::vec![0xABu8; 96];
        let i = w.add_anim(
            0,
            crate::anim::SLOT_DASH as u32,
            504,
            23,
            &script,
            &[(Some(0x40), Some(7)), (None, Some(8)), (Some(0x60), None)],
        );
        assert_eq!(i, 0);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.anim_count(), 1);
        assert_eq!(pack.anim_joint_count(), 3);

        let a = pack.fighter_anim(0, crate::anim::SLOT_DASH as u32).unwrap();
        assert_eq!(a.source_file, 504);
        assert_eq!(a.frames, 23);
        assert_eq!(a.joint_count, 3);
        assert_eq!(pack.anim_script(&a), Some(&script[..]));

        let j: alloc::vec::Vec<AnimJoint> = (0..a.joint_count)
            .map(|k| pack.anim_joint(a.first_joint + k).unwrap())
            .collect();
        assert_eq!(
            j[0],
            AnimJoint {
                script: 0x40,
                node: 7
            }
        );
        assert_eq!(
            j[1],
            AnimJoint {
                script: AnimJoint::NO_SCRIPT,
                node: 8
            }
        );
        assert_eq!(
            j[2],
            AnimJoint {
                script: 0x60,
                node: AnimJoint::NO_NODE
            }
        );
    }

    /// RE-469: `fighter_anim`'s binary search over the sorted prefix finds
    /// exactly the row a scan in table order finds, with duplicate keys, a
    /// gap, a key only in the unsorted tail and one in both.
    #[test]
    fn fighter_anim_finds_the_first_row_in_table_order() {
        let rows: &[(u32, u32)] = &[
            (0, 1),
            (0, 3),
            (0, 3),
            (1, 0),
            (1, 7),
            (2, 2),
            // The unsorted tail: a special row, then fighter rows after it.
            (AnimDesc::GROUND, 4),
            (1, 5),
            (0, 3),
            (0, 9),
        ];
        let mut w = PackWriter::new();
        for (i, &(fighter, slot)) in rows.iter().enumerate() {
            w.add_anim(fighter, slot, 4000 + i as u32, 10, &[0u8; 4], &[]);
        }
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        // The special row still sorts after the fighter rows before it.
        assert_eq!(pack.anim_sorted, 7);
        let scan = |fighter: u32, slot: u32| {
            (0..pack.anim_count())
                .filter_map(|i| pack.anim(i))
                .find(|a| a.fighter == fighter && a.slot == slot)
        };
        for fighter in 0..4 {
            for slot in 0..12 {
                assert_eq!(
                    pack.fighter_anim(fighter, slot),
                    scan(fighter, slot),
                    "({fighter}, {slot})"
                );
            }
        }
        // (0, 3)'s first row is index 1; (1, 5) and (0, 9) are only in the
        // tail.
        assert_eq!(pack.fighter_anim(0, 3).unwrap().source_file, 4001);
        assert_eq!(pack.fighter_anim(1, 5).unwrap().source_file, 4007);
        assert_eq!(pack.fighter_anim(0, 9).unwrap().source_file, 4009);
    }

    #[test]
    fn a_shared_animation_file_is_stored_once() {
        // Kirby and Jigglypuff share three animation files outright, and every
        // polygon variant shares all seven with the character it copies. Nine
        // copies of the same 2 KB would be most of a megabyte across the
        // roster.
        let mut w = PackWriter::new();
        let script = alloc::vec![0x5Au8; 1024];
        w.add_anim(8, 4, 1280, 10, &script, &[]);
        w.add_anim(10, 4, 1280, 10, &script, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let a = pack.anim(0).unwrap();
        let b = pack.anim(1).unwrap();
        assert_eq!(a.script_offset, b.script_offset, "same file, same bytes");
        assert_eq!(pack.anim_script(&a), pack.anim_script(&b));
        // Both must still be findable under their own fighter.
        assert_eq!(pack.anim(0).unwrap().fighter, 8);
        assert_eq!(pack.anim(1).unwrap().fighter, 10);
    }

    /// RE-089/RE-090/RE-091: a `PaletteID`-cycling material animation's
    /// script and every resolved palette variant, round-tripped and pointed
    /// at from the texture it animates.
    #[test]
    fn a_mat_anim_round_trips_with_its_script_and_palettes() {
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 32,
            height: 8,
            stride: 32,
            format: Psm::PsmT4,
            data: alloc::vec![0xCDu8; 128],
            swizzled: true,
            palette: alloc::vec![0xFF00_00FFu32; 16],
            levels: 1,
        };
        let texture = w.add_texture(&tex, false, false);

        // Zero words: `End` everywhere.
        let file_bytes = alloc::vec![0u8; 200];
        // File 117's real shape (RE-089/RE-090): a script cycling through
        // several distinct palettes.
        let palettes = alloc::vec![
            alloc::vec![0x1111_1111u32; 16],
            alloc::vec![0x2222_2222u32; 16],
            alloc::vec![0x3333_3333u32; 16],
        ];
        let mat_anim = w.add_mat_anim(117, 0x30, 0x2AA8, &palettes, &[], [0; 10], 1, [3, 64, 32]);
        w.set_texture_mat_anim(texture, mat_anim);
        w.place_mat_anim_file(117, &file_bytes).unwrap();
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.mat_anim_count(), 1);
        assert_eq!(pack.mat_anim_palette_count(), 3);

        let t = pack.texture(0).unwrap();
        assert_eq!(t.mat_anim, mat_anim);

        let a = pack.mat_anim(mat_anim).unwrap();
        // The window: its two counts, one root row, then the script's one
        // `End` word.
        assert_eq!(a.script, 16);
        assert_eq!(pack.mat_anim_script(mat_anim, 0x30), Some(16));
        assert_eq!(pack.mat_anim_script(mat_anim, 0x34), None);
        assert_eq!(a.palette_count, 3);
        assert_eq!(a.source_file, 117);
        assert_eq!(a.source_offset, 0x2AA8);
        assert_eq!(a.uv_mode, 1);
        assert_eq!(a.uv_tile_params, [3, 64, 32]);
        let window: alloc::vec::Vec<u8> = [1u32, 0, 0x30, 16, 0]
            .iter()
            .flat_map(|w| w.to_le_bytes())
            .collect();
        assert_eq!(pack.mat_anim_file(&a), Some(&window[..]));

        let got: alloc::vec::Vec<u32> = (0..a.palette_count)
            .map(|k| {
                let p = pack.mat_anim_palette(a.first_palette + k).unwrap();
                let data = pack.mat_anim_palette_data(&p).unwrap();
                u32_at(data, 0)
            })
            .collect();
        assert_eq!(got, alloc::vec![0x1111_1111, 0x2222_2222, 0x3333_3333]);
    }

    /// A texture nothing animates must read back `NO_ANIM`, not index 0 --
    /// the same "absent, not accidentally valid" shape `AnimJoint::NO_SCRIPT`
    /// already guards against.
    #[test]
    fn a_texture_with_no_mat_anim_reads_back_no_anim() {
        let mut w = PackWriter::new();
        let tex = PspTexture {
            width: 8,
            height: 8,
            stride: 8,
            format: Psm::Psm8888,
            data: alloc::vec![0u8; 256],
            swizzled: false,
            palette: alloc::vec::Vec::new(),
            levels: 1,
        };
        w.add_texture(&tex, false, false);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.texture(0).unwrap().mat_anim, TextureDesc::NO_ANIM);
    }

    /// Mirrors `a_shared_animation_file_is_stored_once`: two animated
    /// textures whose driving scripts live in the same archive file share
    /// one script window, holding only their scripts.
    #[test]
    fn a_shared_mat_anim_file_is_stored_once() {
        let mut w = PackWriter::new();
        let file_bytes = alloc::vec![0u8; 0x300];
        let one = alloc::vec![alloc::vec![0xAAAA_AAAAu32; 16]];
        w.add_mat_anim(114, 0x100, 0x4F54, &one, &[], [0; 10], 0, [0; 3]);
        w.add_mat_anim(114, 0x200, 0x5098, &one, &[], [0; 10], 0, [0; 3]);
        w.place_mat_anim_file(114, &file_bytes).unwrap();
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let a = pack.mat_anim(0).unwrap();
        let b = pack.mat_anim(1).unwrap();
        assert_eq!(a.file_offset, b.file_offset, "same file, same bytes");
        assert_eq!(pack.mat_anim_file(&a), pack.mat_anim_file(&b));
        // Two root rows, then each script's `End`.
        assert_eq!(a.script, 24);
        assert_eq!(b.script, 28);
        assert_eq!(a.file_len, 32);
        // The animators' narrow lookup reads the same range, and the same
        // `None` past the table.
        for i in 0..3 {
            let whole = pack.mat_anim(i).and_then(|d| pack.mat_anim_file(&d));
            assert_eq!(pack.mat_anim_file_at(i), whole, "{i}");
        }
        assert!(pack.mat_anim_file_at(2).is_none());
    }

    /// `VERSION` 149: the restart rows and roots a file's window carries
    /// read back by key, and only by key.
    #[test]
    fn a_mat_anim_window_answers_its_restarts_and_roots() {
        let mut w = PackWriter::new();
        let file_bytes = alloc::vec![0u8; 0x40];
        let a = w.add_mat_anim(130, 0x10, 0x400, &[], &[], [0; 10], 0, [0; 3]);
        let restart = MatAnimRestart {
            table: 0x500,
            subs: 0x600,
            node: 2,
            sub: 0x400,
            script: 0x20,
        };
        w.add_mat_anim_restart(130, restart);
        w.add_mat_anim_restart(
            130,
            MatAnimRestart {
                node: 0,
                script: 0x30,
                ..restart
            },
        );
        assert_eq!(w.unplaced_mat_anim_files(), alloc::vec![130]);
        w.place_mat_anim_file(130, &file_bytes).unwrap();
        assert!(w.unplaced_mat_anim_files().is_empty());
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        // Two counts, three root rows, two restart rows: the words start
        // at 72, one `End` per root.
        assert_eq!(pack.mat_anim(a).unwrap().script, 72);
        assert_eq!(pack.mat_anim_file_at(a).unwrap().len(), 84);
        assert_eq!(
            pack.mat_anim_roots(a).collect::<alloc::vec::Vec<_>>(),
            alloc::vec![(0x10, 72), (0x20, 76), (0x30, 80)]
        );
        assert_eq!(pack.mat_anim_restarts(a).count(), 2);
        assert_eq!(pack.mat_anim_restart(a, 0x500, 0x600, 2), Some(0x20));
        assert_eq!(pack.mat_anim_restart(a, 0x500, 0x600, 0), Some(0x30));
        assert_eq!(pack.mat_anim_restart(a, 0x500, 0x600, 1), None);
        assert_eq!(pack.mat_anim_restart(a, 0x504, 0x600, 2), None);
        assert_eq!(pack.mat_anim_script(a, 0x20), Some(76));
        assert_eq!(pack.mat_anim_script(a, 0x24), None);
    }

    /// Every desc's file must have its window packed before the write.
    #[test]
    #[should_panic(expected = "no packed script window")]
    fn an_unplaced_mat_anim_file_fails_the_write() {
        let mut w = PackWriter::new();
        w.add_mat_anim(131, 0, 0, &[], &[], [0; 10], 0, [0; 3]);
        w.finish();
    }

    /// RE-175: a material animation's sprite (texture-id) variants -- up to
    /// [`MatAnimDesc::MAX_TEXTURES`], the measured maximum across every real
    /// manager-effect stream -- round-trip in full, not truncated.
    #[test]
    fn a_mat_anim_with_eight_textures_round_trips() {
        let mut w = PackWriter::new();
        let file_bytes = alloc::vec![0u8; 64];
        let textures: alloc::vec::Vec<u32> = (10..18).collect();
        let mat_anim = w.add_mat_anim(120, 0x10, 0x2000, &[], &textures, [0; 10], 0, [0; 3]);
        w.place_mat_anim_file(120, &file_bytes).unwrap();
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let a = pack.mat_anim(mat_anim).unwrap();
        assert_eq!(a.texture_count, 8);
        assert_eq!(&a.textures[..], &textures[..]);
    }

    /// A script that never names a texture id (colour- or palette-only)
    /// must read back a zero count and every slot `NO_ANIM`, not garbage
    /// left over from another entry.
    #[test]
    fn a_mat_anim_with_no_textures_round_trips_as_zero_count() {
        let mut w = PackWriter::new();
        let file_bytes = alloc::vec![0u8; 32];
        let mat_anim = w.add_mat_anim(121, 0x10, 0x2000, &[], &[], [0; 10], 0, [0; 3]);
        w.place_mat_anim_file(121, &file_bytes).unwrap();
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let a = pack.mat_anim(mat_anim).unwrap();
        assert_eq!(a.texture_count, 0);
        assert!(a.textures.iter().all(|&t| t == TextureDesc::NO_ANIM));
    }

    /// `MatAnimDesc::MAX_TEXTURES` is a real bound taken from the archive,
    /// not an arbitrary cap -- a script that needs more must fail loudly at
    /// pack time rather than silently lose frames the way the old
    /// `min(MAX_TEXTURES)` truncation would have.
    #[test]
    #[should_panic(expected = "more than the packed format's 8 slots")]
    fn add_mat_anim_rejects_more_than_eight_textures() {
        let mut w = PackWriter::new();
        let textures: alloc::vec::Vec<u32> = (0..9).collect();
        w.add_mat_anim(122, 0x10, 0x2000, &[], &textures, [0; 10], 0, [0; 3]);
    }

    /// RE-175: a primitive's own `mat_anim` (untextured effect colour/UV
    /// scripts, distinct from `TextureDesc::mat_anim`'s texture-cycling use)
    /// round-trips through `add_mesh`'s `mat_anim_for` closure.
    #[test]
    fn a_primitive_mat_anim_round_trips_independent_of_its_texture() {
        let mut w = PackWriter::new();
        let file_bytes = alloc::vec![0u8; 32];
        let mat_anim = w.add_mat_anim(123, 0x10, 0x2000, &[], &[], [0; 10], 0, [0; 3]);
        let m = sample_mesh();
        assert!(m.primitives[0].material.texture.is_none(), "untextured");
        w.add_mesh(&m, 0, 0, |_| None, |_| Some(mat_anim));
        w.place_mat_anim_file(123, &file_bytes).unwrap();
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.prim(0).unwrap().mat_anim, mat_anim);
        assert_eq!(pack.prim(0).unwrap().texture, PrimDesc::NO_TEXTURE);
    }

    /// RE-322: the register-liveness flags need a packed script, and the
    /// light ones a lit primitive.
    #[test]
    fn anim_colour_flags_need_a_script_and_lights_need_lighting() {
        use crate::mesh::AnimColors;
        let all = AnimColors {
            prim: true,
            light1: true,
            light2: true,
        };
        let flags_of = |lit: bool, with_script: bool| {
            let mut m = sample_mesh();
            m.primitives[0].material.lit = lit;
            m.primitives[0].material.anim_colors = all;
            let mut w = PackWriter::new();
            let a = w.add_mat_anim(149, 0, 0, &[], &[], [0; 10], 0, [0; 3]);
            w.add_mesh(&m, 0, 0, |_| None, move |_| with_script.then_some(a));
            w.place_mat_anim_file(149, &[0u8; 8]).unwrap();
            let bytes = w.finish();
            Pack::open(&bytes).unwrap().prim(0).unwrap().flags
        };
        let anim = flags::PRIM_ANIM | flags::LIGHT1_ANIM | flags::LIGHT2_ANIM;
        assert_eq!(flags_of(true, true) & anim, anim);
        assert_eq!(flags_of(false, true) & anim, flags::PRIM_ANIM);
        assert_eq!(flags_of(true, false) & anim, 0);
    }

    /// RE-326: each texture-state ownership bit reaches its own flag, and
    /// the primitive names its entry for the image and palette only while
    /// it owns them.
    #[test]
    fn anim_texture_flags_follow_ownership_and_need_a_script() {
        use crate::mesh::AnimTexture;
        let prim_of = |t: AnimTexture, with_script: bool| {
            let mut m = sample_mesh();
            m.primitives[0].material.anim_texture = t;
            let mut w = PackWriter::new();
            let a = w.add_mat_anim(107, 0, 0, &[], &[], [0; 10], 0, [0; 3]);
            w.add_mesh(&m, 0, 0, |_| None, move |_| with_script.then_some(a));
            w.place_mat_anim_file(107, &[0u8; 8]).unwrap();
            let bytes = w.finish();
            Pack::open(&bytes).unwrap().prim(0).unwrap()
        };
        let anim = flags::IMAGE_ANIM | flags::PALETTE_ANIM | flags::TILE0_ANIM | flags::SCALE_ANIM;
        let one = |image, palette, tile0, scale| AnimTexture {
            image,
            palette,
            tile0,
            scale,
        };
        assert_eq!(
            prim_of(one(true, true, true, true), true).flags & anim,
            anim
        );
        assert_eq!(prim_of(one(true, true, true, true), false).flags & anim, 0);
        assert_eq!(
            prim_of(one(false, false, true, false), true).flags & anim,
            flags::TILE0_ANIM
        );
        assert_eq!(
            prim_of(one(false, false, false, true), true).flags & anim,
            flags::SCALE_ANIM
        );
        let image = prim_of(one(true, false, false, false), true);
        assert_eq!((image.image_anim(), image.palette_anim()), (Some(0), None));
        let palette = prim_of(one(false, true, false, false), true);
        assert_eq!(
            (palette.image_anim(), palette.palette_anim()),
            (None, Some(0))
        );
    }

    /// RE-322: a lit `TEXTURE_BLEND` vertex takes its RGB from the blend base
    /// but keeps `AlphaBlend::Prim`'s primitive alpha.
    #[test]
    fn a_lit_prim_alpha_blend_vertex_keeps_the_primitive_alpha() {
        let mut m = sample_mesh();
        for v in &mut m.vertices {
            v.lit = true;
            v.rgba = [0, 127, 0, 0x69];
        }
        let material = &mut m.primitives[0].material;
        material.prim_color = None;
        material.texture_blend = Some(([0xFF, 0, 0, 255], [0xFF, 0xFF, 0xFF, 255]));
        material.translucent = true;
        material.alpha_blend = Some(crate::mesh::AlphaBlend::Prim(0x69));
        let mut w = PackWriter::new();
        let mesh = w.add_mesh(&m, 0, 0, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let verts = pack.vertices(&pack.mesh(mesh).unwrap()).unwrap();
        let color = u32::from_le_bytes(verts[4..8].try_into().unwrap());
        assert_eq!(color, 0x6900_00FF, "red base, primitive alpha 0x69");
        assert_ne!(pack.prim(0).unwrap().flags & flags::ALPHA_BLEND, 0);
    }

    /// A primitive `mat_anim_for` never names must read back `NO_ANIM`, the
    /// same "absent, not accidentally valid" shape every other optional
    /// index in this format already guards.
    #[test]
    fn a_primitive_with_no_mat_anim_reads_back_no_anim() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 0, 0, |_| None, |_| None);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.prim(0).unwrap().mat_anim, TextureDesc::NO_ANIM);
    }

    /// Fighter motion tables are sparse, and stage animations share the table.
    /// Lookup must select the exact fighter/slot pair across both facts.
    #[test]
    fn fighter_lookup_crosses_sparse_and_stage_rows() {
        let mut w = PackWriter::new();
        w.add_anim(0, 0, 300, 10, &[0u8; 8], &[(Some(0), Some(0))]);
        w.add_anim(AnimDesc::STAGE, 7, 104, 0, &[0u8; 8], &[(Some(0), Some(0))]);
        // Fighter 0 slot 1 and fighter 1 slot 0 are intentionally absent.
        w.add_anim(1, 1, 301, 11, &[0u8; 8], &[(Some(0), Some(0))]);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.fighter_anim(0, 0).unwrap().source_file, 300);
        assert_eq!(pack.fighter_anim(0, 1), None);
        assert_eq!(pack.fighter_anim(1, 0), None);
        assert_eq!(pack.fighter_anim(1, 1).unwrap().source_file, 301);
        let s = pack
            .stage_anim(7)
            .expect("the stage entry is still findable");
        assert_eq!(s.fighter, AnimDesc::STAGE);
        assert_eq!(s.source_file, 104);
        assert_eq!(pack.stage_anim(8), None);
    }

    #[test]
    fn transition_animation_finds_the_object_its_joint_drives() {
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};

        let mut w = PackWriter::new();
        let graph = SceneGraph {
            offset: 0x1234,
            nodes: vec![DObjNode {
                desc: DObjDesc {
                    id: 0,
                    dl: None,
                    translate: [0.0; 3],
                    rotate: [0.0; 3],
                    scale: [1.0; 3],
                },
                parent: None,
            }],
        };
        let object_index = w.add_object(&graph, 40, |_| None, &[]);
        let object = w.object(object_index).unwrap();
        w.add_anim(
            AnimDesc::TRANSITION,
            3,
            40,
            64,
            &[0u8; 8],
            &[(Some(0), Some(object.first_node))],
        );

        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let anim = pack.transition_anim(3).unwrap();
        assert_eq!(anim.frames, 64);
        assert_eq!(pack.transition_object(&anim), Some(object));
        assert_eq!(pack.transition_anim(2), None);
    }

    #[test]
    fn effect_animation_is_selected_by_source_inventory_slot() {
        let mut w = PackWriter::new();
        w.add_anim(
            AnimDesc::EFFECT,
            12,
            85,
            0,
            &[0u8; 8],
            &[(Some(0), Some(0))],
        );
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.effect_anim(12).unwrap().source_file, 85);
        assert_eq!(pack.effect_anim(11), None);
    }

    #[test]
    fn weapon_animation_is_selected_by_its_own_key() {
        let mut w = PackWriter::new();
        // An effect in the same slot must not answer a weapon lookup.
        w.add_anim(AnimDesc::EFFECT, 0, 85, 0, &[0u8; 8], &[(Some(0), Some(0))]);
        w.add_anim(
            AnimDesc::WEAPON,
            AnimDesc::WEAPON_ANIM_LINK_BOOMERANG,
            325,
            0,
            &[0u8; 8],
            &[(Some(0), Some(1))],
        );
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let anim = pack
            .weapon_anim(AnimDesc::WEAPON_ANIM_LINK_BOOMERANG)
            .unwrap();
        assert_eq!(anim.source_file, 325);
        assert_eq!(pack.anim_joint(anim.first_joint).unwrap().node, 1);
        assert_eq!(pack.weapon_anim(1), None);
    }

    #[test]
    fn ground_animation_round_trips_by_controller_slot() {
        let mut w = PackWriter::new();
        w.add_anim(
            AnimDesc::GROUND,
            18,
            152,
            0,
            &[0u8; 8],
            &[(Some(0), Some(7))],
        );
        // Other animation namespaces may carry the same slot.
        w.add_anim(
            AnimDesc::EFFECT,
            18,
            85,
            0,
            &[0u8; 8],
            &[(Some(0), Some(9))],
        );
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        let anim = pack.ground_anim(18).unwrap();
        assert_eq!(anim.fighter, AnimDesc::GROUND);
        assert_eq!(anim.source_file, 152);
        assert_eq!(pack.anim_joint(anim.first_joint).unwrap().node, 7);
        assert_eq!(pack.anim_script(&anim), Some(&[0u8; 8][..]));
        assert_eq!(pack.ground_anim(17), None);
        assert_eq!(pack.effect_anim(18).unwrap().source_file, 85);
    }

    #[test]
    fn a_billboard_node_is_flagged_through_the_pack() {
        // `DObjDesc.id & 0xF000` selects a camera-relative matrix kind, and it
        // has to survive serialisation or the device never sees it. Dream
        // Land's canopy sprites use 0x4001: depth 1, kind 0x4000 (RE-048).
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let sprite = DObjDesc {
            id: 0x4001,
            dl: None,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: [1.0; 3],
        };
        let plain = DObjDesc { id: 1, ..sprite };
        let graph = SceneGraph {
            offset: 0x100,
            nodes: alloc::vec![
                DObjNode {
                    desc: plain,
                    parent: None
                },
                DObjNode {
                    desc: sprite,
                    parent: Some(0)
                },
            ],
        };
        let mut w = PackWriter::new();
        w.add_object(&graph, 104, |_| None, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.node(0).unwrap().flags & NodeDesc::FLAG_BILLBOARD, 0);
        assert_eq!(
            pack.node(1).unwrap().flags & NodeDesc::FLAG_BILLBOARD,
            NodeDesc::FLAG_BILLBOARD,
            "a 0x4000 node must reach the device flagged"
        );
    }

    #[test]
    fn billboard_spin_uses_z_only_for_rom_kind_46() {
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        // Deliberately distinct angles catch the old rotate.x shortcut and
        // accidental spinning of Kind48's authored nonzero Z rotations.
        for (id, expected) in [(0x4001, -0.75), (0x8001, 0.0), (0x2001, 0.0), (0x1001, 0.0)] {
            let graph = SceneGraph {
                offset: 0x100,
                nodes: alloc::vec![DObjNode {
                    desc: DObjDesc {
                        id,
                        dl: None,
                        translate: [0.0; 3],
                        rotate: [0.25, 0.5, -0.75],
                        scale: [1.0; 3],
                    },
                    parent: None,
                }],
            };
            let mut writer = PackWriter::new();
            writer.add_object(&graph, 104, |_| None, &[]);
            let bytes = writer.finish();
            let pack = Pack::open(&bytes).unwrap();
            let node = pack.node(0).unwrap();
            assert_eq!(node.rest_rotate, [0.25, 0.5, -0.75]);
            assert_eq!(node.billboard_rest_spin(), expected, "kind {id:#x}");
        }
    }

    #[test]
    fn a_recalc_node_is_flagged_as_a_spin_free_billboard() {
        // Case 44 ignores rotation, unlike case 46 (RE-141).
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let sprite = DObjDesc {
            id: 0x8001,
            dl: None,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: [1.0; 3],
        };
        let graph = SceneGraph {
            offset: 0x100,
            nodes: alloc::vec![DObjNode {
                desc: sprite,
                parent: None
            }],
        };
        let mut w = PackWriter::new();
        w.add_object(&graph, 104, |_| None, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(
            pack.node(0).unwrap().flags & NodeDesc::FLAG_BILLBOARD,
            NodeDesc::FLAG_BILLBOARD,
            "a 0x8000 node must reach the device flagged"
        );
    }

    #[test]
    fn a_kind_48_node_is_flagged_pitch_locked_but_kind_46_is_not() {
        // RE-132: `Kind48` (`0x2000`) gets its own `FLAG_BILLBOARD_PITCH_LOCKED`
        // bit alongside `FLAG_BILLBOARD`; `Kind46` (`0x4000`) gets only the
        // latter, since its real transform is fully screen-aligned, not
        // camera-pitch-locked.
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let pitch_locked = DObjDesc {
            id: 0x2001,
            dl: None,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: [1.0; 3],
        };
        let screen_aligned = DObjDesc {
            id: 0x4001,
            ..pitch_locked
        };
        let graph = SceneGraph {
            offset: 0x100,
            nodes: alloc::vec![
                DObjNode {
                    desc: pitch_locked,
                    parent: None
                },
                DObjNode {
                    desc: screen_aligned,
                    parent: None
                },
            ],
        };
        let mut w = PackWriter::new();
        w.add_object(&graph, 104, |_| None, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let kind48 = pack.node(0).unwrap().flags;
        let kind46 = pack.node(1).unwrap().flags;
        assert_eq!(
            kind48 & (NodeDesc::FLAG_BILLBOARD | NodeDesc::FLAG_BILLBOARD_PITCH_LOCKED),
            NodeDesc::FLAG_BILLBOARD | NodeDesc::FLAG_BILLBOARD_PITCH_LOCKED,
            "a 0x2000 node must reach the device flagged as pitch-locked"
        );
        assert_eq!(
            kind46 & NodeDesc::FLAG_BILLBOARD_PITCH_LOCKED,
            0,
            "a 0x4000 node must not be flagged pitch-locked"
        );
        assert_eq!(kind46 & NodeDesc::FLAG_BILLBOARD, NodeDesc::FLAG_BILLBOARD);
    }

    #[test]
    fn a_kind_50_node_is_flagged_as_a_billboard_like_kind_48() {
        // `gcPrepDObjMatrix` case 50 (`0x1000`/`Kind50`, `objdisplay.c`) is
        // the same move-word layout and per-node scale math as case 48
        // (`Kind48`, already `FLAG_BILLBOARD`), just sourced from
        // `sGCMatrixMod2F` instead of `sGCMatrixMod1F`. No shipped node uses
        // this bit (RE-063: 0/3117 archive-wide), so this is fidelity with
        // the decomp's case structure, not a fix for an observed bug.
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let sprite = DObjDesc {
            id: 0x1001,
            dl: None,
            translate: [0.0; 3],
            rotate: [0.0; 3],
            scale: [1.0; 3],
        };
        let graph = SceneGraph {
            offset: 0x100,
            nodes: alloc::vec![DObjNode {
                desc: sprite,
                parent: None
            }],
        };
        let mut w = PackWriter::new();
        w.add_object(&graph, 104, |_| None, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(
            pack.node(0).unwrap().flags & NodeDesc::FLAG_BILLBOARD,
            NodeDesc::FLAG_BILLBOARD,
            "a 0x1000 node must reach the device flagged"
        );
    }

    #[test]
    fn a_node_carries_the_local_transform_an_animation_starts_from() {
        // The rest pose has to survive the pack: an animation overwrites only
        // the tracks it names and leaves the rest of the joint where the model
        // put it (RE-036). A world matrix alone cannot supply that -- pulling
        // a rotation and a scale back out of one is lossy.
        use crate::scene::{DObjDesc, DObjNode, SceneGraph};
        let desc = DObjDesc {
            id: 0,
            dl: None,
            translate: [1.5, -2.5, 3.0],
            rotate: [0.25, 0.5, -0.75],
            scale: [1.0, 2.0, 0.5],
        };
        let graph = SceneGraph {
            offset: 0x100,
            nodes: alloc::vec![DObjNode { desc, parent: None }],
        };
        let mut w = PackWriter::new();
        w.add_object(&graph, 296, |_| None, &[]);
        let bytes = w.finish();

        let pack = Pack::open(&bytes).unwrap();
        let n = pack.node(0).unwrap();
        assert_eq!(n.rest_translate, [1.5, -2.5, 3.0]);
        assert_eq!(n.rest_rotate, [0.25, 0.5, -0.75]);
        assert_eq!(n.rest_scale, [1.0, 2.0, 0.5]);
        // And the baked world matrix is still there for the static path.
        assert_eq!(n.world[12], 1.5 / MODEL_SCALE);
    }

    #[test]
    fn lod_blend_records_round_trip_after_every_other_table() {
        // RE-321: the table sits last, so a wrong `SIZE` would move the blob
        // and misread the second record.
        let mut w = PackWriter::new();
        let mesh = w.add_mesh(&sample_mesh(), 104, 0x22C8, |_| None, |_| Some(7));
        let first = LodBlendDesc {
            mat_anim: 7,
            next_count: 2,
            next_textures: [
                10,
                11,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
            ],
            tile1_params: [384, 128, 128],
            origin_delta: [0, 0],
            texel_alpha: None,
        };
        let second = LodBlendDesc {
            mat_anim: 9,
            next_count: 1,
            next_textures: [
                12,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
            ],
            tile1_params: [64, 32, 64],
            // Master Hand's Fall: tile 0 at (256,128), tile 1 at (256,0); a
            // negative S checks the sign survives the packed word.
            origin_delta: [-4, 128],
            // and its texel-alpha lowering's mean, including a zero mean.
            texel_alpha: Some(0),
        };
        assert!(w.add_lod_blend(first));
        assert!(
            w.add_lod_blend(first),
            "an identical record is accepted once"
        );
        assert!(!w.add_lod_blend(LodBlendDesc {
            next_count: 1,
            ..first
        }));
        assert!(w.add_lod_blend(second));
        w.set_mesh_prim_lod_blend(mesh, 0);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();

        assert_eq!(pack.lod_blend_count(), 2);
        assert_eq!(pack.lod_blend(7), Some(first));
        assert_eq!(pack.lod_blend(9), Some(second));
        assert_eq!(pack.lod_blend(8), None);
        let expected_tables = Header::SIZE
            + MeshDesc::SIZE
            + PrimDesc::SIZE
            + 2 * LodBlendDesc::SIZE
            + pack.file_count as usize * FileDesc::SIZE;
        assert_eq!(pack.blob_offset, align_up(expected_tables));

        let prim = pack.prim(0).unwrap();
        assert_ne!(prim.flags & flags::LOD_BLEND, 0);
        assert_eq!(prim.mat_anim, 7);
    }

    #[test]
    fn sprites_round_trip_after_the_lod_blends() {
        // RE-392: sprites sit after the LOD blends, so both must read back.
        let mut w = PackWriter::new();
        let blend = LodBlendDesc {
            mat_anim: 3,
            next_count: 1,
            next_textures: [
                4,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
                u32::MAX,
            ],
            tile1_params: [1, 2, 3],
            origin_delta: [0, 0],
            texel_alpha: None,
        };
        assert!(w.add_lod_blend(blend));
        let digit = SpriteDesc {
            source_file: 164,
            source_offset: 0x148,
            texture: 5,
            width: 16,
            height: 19,
            color: [0xFF, 0xF0, 0xF0, 0xFF],
            attr: 0x220,
            flags: SpriteDesc::TINTED,
            fighter: 0,
            role: SpriteDesc::ROLE_NONE,
            costume: 0,
            _pad: 0,
        };
        let percent = SpriteDesc {
            source_offset: 0x1458,
            texture: 6,
            flags: 0,
            ..digit
        };
        let stock = SpriteDesc {
            source_file: 296,
            source_offset: 0x72D0,
            texture: 7,
            fighter: 3,
            role: SpriteDesc::ROLE_STOCK,
            costume: 2,
            ..digit
        };
        w.add_sprite(digit);
        w.add_sprite(percent);
        w.add_sprite(stock);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.sprite_count(), 3);
        assert_eq!(
            pack.fighter_sprite(3, SpriteDesc::ROLE_STOCK, 2),
            Some(stock)
        );
        assert_eq!(pack.fighter_sprite(3, SpriteDesc::ROLE_STOCK, 1), None);
        assert_eq!(pack.sprite(164, 0x148), Some(digit));
        assert_eq!(pack.sprite(164, 0x1458), Some(percent));
        assert_eq!(pack.sprite(164, 0x2D8), None);
        assert_eq!(pack.lod_blend(3), Some(blend));
        let expected_tables = Header::SIZE + LodBlendDesc::SIZE + 3 * SpriteDesc::SIZE;
        assert_eq!(pack.blob_offset, align_up(expected_tables));
    }

    #[test]
    fn texture_parts_round_trip_after_the_sprites() {
        let mut w = PackWriter::new();
        let mut textures = [TextureDesc::NO_ANIM; TexturePartDesc::MAX_IDS];
        textures[0] = 4;
        textures[3] = 9;
        w.add_texture_part(7, 2, 1, textures);
        w.add_texture_part(5, 0, 0, textures);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.texture_part_count(), 2);
        assert_eq!(pack.texture_part_at(0).unwrap().mesh, 5);
        let t = pack.texture_part(7, 2).unwrap();
        assert_eq!(
            (t.part, t.textures[3], t.textures[1]),
            (1, 9, TextureDesc::NO_ANIM)
        );
        assert_eq!(pack.texture_part(7, 1), None);
        assert!(pack.mesh_has_texture_part(5) && pack.mesh_has_texture_part(7));
        assert!(!pack.mesh_has_texture_part(6) && !pack.mesh_has_texture_part(8));
    }

    #[test]
    fn fighter_models_round_trip_after_the_texture_parts() {
        let mut w = PackWriter::new();
        w.add_texture_part(1, 0, 0, [TextureDesc::NO_ANIM; TexturePartDesc::MAX_IDS]);
        w.add_fighter_model(3, 10, 11);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(
            pack.fighter_model(3).map(|m| (m.high, m.low)),
            Some((10, 11))
        );
        assert_eq!(pack.fighter_model(4), None);
    }

    #[test]
    fn lod_blend_is_zero_cost_for_a_pack_without_one() {
        let mut w = PackWriter::new();
        w.add_mesh(&sample_mesh(), 1, 2, |_| None, |_| None);
        let bytes = w.finish();
        let pack = Pack::open(&bytes).unwrap();
        assert_eq!(pack.lod_blend_count(), 0);
        assert_eq!(pack.prim(0).unwrap().flags & flags::LOD_BLEND, 0);
        assert_eq!(
            pack.blob_offset,
            align_up(Header::SIZE + MeshDesc::SIZE + PrimDesc::SIZE + FileDesc::SIZE)
        );
    }

    #[test]
    #[should_panic(expected = "LOD_BLEND primitive without a LodBlendDesc")]
    fn a_lod_blend_flag_needs_its_record() {
        let mut w = PackWriter::new();
        let mesh = w.add_mesh(&sample_mesh(), 1, 2, |_| None, |_| Some(3));
        w.set_mesh_prim_lod_blend(mesh, 0);
    }

    /// The ending room's background (file 52 at 0x7E98): its 51 `DObjDesc`
    /// nodes, then the leaves for DObj 20's and 37's second links (RE-459).
    fn room_background_parents() -> Vec<Option<usize>> {
        let mut parents = alloc::vec![None, Some(0)];
        parents.extend([1; 7].map(Some));
        parents.extend([0, 9, 10, 9, 9, 13, 0, 15, 0, 0].map(Some));
        parents.extend([18, 18, 18, 18, 22, 22, 22, 18, 18, 18, 18, 29].map(Some));
        parents.extend([0, 31, 32, 32, 31, 35, 31, 31].map(Some));
        parents.extend([0, 39, 40, 40, 39, 43, 43, 39, 39, 39, 39, 0].map(Some));
        parents.extend([20, 37].map(Some));
        parents
    }

    #[test]
    fn an_appended_link_leaf_draws_right_after_its_node() {
        let parents = room_background_parents();
        assert_eq!(parents.len(), 53);
        let mut expected: Vec<usize> = (0..=20).collect();
        expected.push(51);
        expected.extend(21..=37);
        expected.push(52);
        expected.extend(38..=50);
        assert_eq!(dobj_draw_order(&parents), expected);
    }

    #[test]
    fn the_room_background_draws_in_five_runs() {
        let order: Vec<u32> = dobj_draw_order(&room_background_parents())
            .into_iter()
            .map(|i| i as u32)
            .collect();
        assert_eq!(draw_runs(&order), [0..21, 51..52, 21..38, 52..53, 38..51]);
        assert_eq!(
            draw_runs(&(0..51).collect::<Vec<_>>()),
            vec![core::ops::Range { start: 0, end: 51 }]
        );
        assert!(draw_runs(&[]).is_empty());
    }

    #[test]
    fn a_preorder_array_keeps_its_order() {
        let mut parents = room_background_parents();
        parents.truncate(51);
        assert_eq!(dobj_draw_order(&parents), (0..51).collect::<Vec<_>>());
        // A leaf that does continue its parent's subtree stays in place.
        parents.push(Some(0));
        assert_eq!(dobj_draw_order(&parents), (0..52).collect::<Vec<_>>());
    }

    /// Another version's pack: the boot reads its header only
    /// (`resident_len`), `Pack::open` names both versions, and the PSP
    /// shows that line instead of running on placeholder screens.
    #[test]
    fn another_versions_header_is_named_not_opened() {
        let mut head = alloc::vec![0u8; Header::SIZE];
        head[0..4].copy_from_slice(&MAGIC.to_le_bytes());
        head[4..8].copy_from_slice(&(VERSION - 1).to_le_bytes());
        assert_eq!(u32_at(&head, 4), VERSION - 1);
        assert_eq!(resident_len(&head), None);
        assert_eq!(audio_range(&head), None);
        assert_eq!(tables_range(&head), None);
        let e = Pack::open(&head).err().unwrap();
        assert_eq!(e, PackError::BadVersion(VERSION - 1));
        assert_eq!(
            alloc::format!("{e}"),
            alloc::format!(
                "it is pack version {}; this EBOOT needs version {VERSION}",
                VERSION - 1
            )
        );
        head[0] ^= 0xFF;
        let e = Pack::open(&head).err().unwrap();
        assert!(matches!(e, PackError::BadMagic(_)));
        assert!(alloc::format!("{e}").starts_with("the file is not an SSB64PSP pack"));
        assert_eq!(Pack::open(&head[..8]).err(), Some(PackError::TooSmall));
    }
}
