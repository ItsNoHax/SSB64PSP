//! Fighter motion scripts — `ftMainParseMotionEvent` and the three passes,
//! `ftMainUpdateMotionEventsAll`, `...Forward` and `...ForwardEffect`.
//!
//! A status's attack collisions, hit-status windows, hurtbox edits and
//! script flags are `ftMotionCommand` bytecode in the fighter's
//! `relocData/*MainMotion.c`, not tables. The pack's `TABLES` section
//! (`crates/ssb-tablegen`'s `motion`, RE-589) carries that bytecode word for
//! word, read in place, and this module runs it the
//! way the original does: `ftMainSetStatus` starts the status's script with
//! `script_wait = anim_speed - frame_begin`, and every frame outside hitlag
//! the wait drops by the animation speed and the commands run until the next
//! wait. A status entered part-way (`frame_begin != 0`) fast-forwards,
//! skipping attack creation, sounds, flags 0-2, colour animations, rumble,
//! the after-image and effects exactly as
//! `ftMainUpdateMotionEventsForward` does.
//!
//! Only commands with gameplay effects act here: attack collisions,
//! hit statuses, hurtbox edits, the four flags, the aerial-jump commands,
//! the colour animations ([`crate::colanim`]) and the effects
//! ([`crate::fteffect`]). The effects follow the source's two copies of the
//! scripts: from `ftMainProcUpdateInterrupt` to the end of
//! `ftMainProcPhysicsMap` (`is_events_forward`) the status scripts skip
//! them and [`forward_effect`] makes them from the copies after the map
//! step; a status set outside those passes makes them at once.
//! The model-part commands set [`crate::modelpart`]'s state (RE-425).
//! Texture-part commands select the joint material's sprite (RE-426).
//! Rumble commands queue [`crate::rumble::Cmd`]s on the fighter.
//! Sounds, slope contours and throw descriptors are
//! decoded and skipped; the ported status code owns throws.

use ssb_engine::math::Vec3;
use ssb_tables::{Hot, Kind, Pod, Table, TableId};

use crate::combat::{AttackState, Element, HitStatus};
use crate::fighter::{Fighter, FighterKind};
use crate::status::AnyStatus;

/// `FTKind`s: every fighter has scripts, attributes and demo scripts.
const KINDS: usize = 27;

/// `nFTCommonStatusSpecialStart`.
pub const SPECIAL_STATUS_START: u16 = 220;

/// `dFTCommonActionStatusDescs[..].mflags.motion_id`, indexed by status id
/// (`-1`/`-2`: no motion). Read in place from the pack's `TABLES` section
/// (RE-589).
pub static COMMON_STATUS_MOTION: Table<[i16; SPECIAL_STATUS_START as usize]> =
    Table::new(TableId::CommonStatusMotion);

/// `FTCommonMoveset` (relocData 201): the item-swing, damage and star
/// scripts fighter scripts call as subroutines. A script index with
/// [`COMMON_BIT`] set points here.
static COMMON_MOVESET: Table<[u32; TableId::CommonMovesetWords.size() / 4]> =
    Table::new(TableId::CommonMovesetWords);

/// Every `MainMotion` blob back to back (`ssb-tablegen`'s `motion`): the
/// words [`FighterScripts::words`] slices.
static MOTION_WORDS: Table<[u32; TableId::MotionWords.size() / 4]> =
    Table::new(TableId::MotionWords);
/// Every fighter's [`MotionDesc`]s back to back, read in place.
static MOTION_DESCS: Table<[MotionDesc; TableId::MotionDescs.size() / 16]> =
    Table::new(TableId::MotionDescs);
/// Every base fighter's special statuses' motion ids.
static MOTION_SPECIAL: Table<[i16; TableId::MotionSpecial.size() / 2]> =
    Table::new(TableId::MotionSpecial);
/// Per `FTKind`: start and count in [`MOTION_WORDS`], [`MOTION_DESCS`],
/// [`MOTION_SPECIAL`] and [`DEMO_WORDS`].
static MOTION_INDEX: Table<[[u32; 8]; KINDS]> = Table::new(TableId::MotionIndex);
/// The `END_BLOCKS` pool: per run, a `u8` count, then the payloads
/// ([`end_blocks`]).
static END_BLOCKS: Table<[u8; TableId::MotionEndBlocks.size()]> =
    Table::new(TableId::MotionEndBlocks);
/// Per `FTKind`: the `FTAttributes` words [`CombatAttrs`] decodes.
static ATTR_WORDS: Table<[[u32; 41]; KINDS]> = Table::new(TableId::CombatAttrs);
/// Every fighter's demo blob back to back.
static DEMO_WORDS: Table<[u32; TableId::DemoWords.size() / 4]> = Table::new(TableId::DemoWords);
/// Per `FTKind`: each demo row's script word, or [`NO_SCRIPT`].
static DEMO_ROWS: Table<[[u32; 24]; KINDS]> = Table::new(TableId::DemoRows);

/// `table[at..at + len]`, empty when the run is outside it (the stub).
fn span<T>(table: &'static [T], at: u32, len: u32) -> &'static [T] {
    let (at, len) = (at as usize, len as usize);
    table.get(at..at.saturating_add(len)).unwrap_or(&[])
}

/// Every fighter's [`FighterScripts`], by `FTKind`: slices of the store.
/// Read every fighter tick, so a [`Hot`] (RE-589).
static FIGHTER_SCRIPTS: Hot<[FighterScripts; KINDS]> =
    Hot::new([FighterScripts::EMPTY; KINDS], || {
        let index = MOTION_INDEX.get();
        core::array::from_fn(|k| {
            let i = &index[k];
            FighterScripts {
                words: span(MOTION_WORDS.get(), i[0], i[1]),
                motions: span(MOTION_DESCS.get(), i[2], i[3]),
                special_status_motion: span(MOTION_SPECIAL.get(), i[4], i[5]),
            }
        })
    });

/// Every fighter's [`DemoScripts`], by `FTKind`.
static DEMO_SCRIPTS: Hot<[DemoScripts; KINDS]> = Hot::new([DemoScripts::EMPTY; KINDS], || {
    let (index, rows) = (MOTION_INDEX.get(), DEMO_ROWS.get());
    core::array::from_fn(|k| DemoScripts {
        words: span(DEMO_WORDS.get(), index[k][6], index[k][7]),
        rows: rows[k],
    })
});

/// Every fighter's [`CombatAttrs`], by `FTKind`, decoded once.
static COMBAT_ATTRS: Hot<[CombatAttrs; KINDS]> = Hot::new([CombatAttrs::EMPTY; KINDS], || {
    let words = ATTR_WORDS.get();
    core::array::from_fn(|k| CombatAttrs::decode(&words[k]))
});

/// Decodes the motion tables' [`Hot`] values ([`crate::tables::fill`]).
///
/// # Safety
///
/// [`Hot::fill`]'s contract.
pub(crate) unsafe fn fill() {
    // SAFETY: the caller's contract.
    unsafe {
        FIGHTER_SCRIPTS.fill();
        DEMO_SCRIPTS.fill();
        COMBAT_ATTRS.fill();
    }
}

/// A motion without a script (`0x80000000` in `FTMotionDesc::offset`), or a
/// pointer outside the fighter's own file (common item movesets).
pub const NO_SCRIPT: u32 = u32::MAX;

/// A script index with this bit set reads `FTCommonMoveset`
/// ([`COMMON_MOVESET`]) instead of the fighter's own words.
pub const COMMON_BIT: u32 = 0x4000_0000;

/// `FTMotionDesc`, reduced to its script and its figatree's length: a
/// `MotionDescs` record of the pack's `TABLES` section, read in place
/// (four little-endian words: script, `anim_desc`, length and clip, the
/// `END_BLOCKS` run).
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionDesc {
    /// Word index into [`FighterScripts::words`], or [`NO_SCRIPT`].
    pub script: u32,
    /// `FTMotionDesc.anim_desc` (`FTANIM_FLAG_*`).
    pub anim_flags: u32,
    /// Frames the figatree runs for; `0` without one, `0xFFFF` when it
    /// loops.
    pub anim_length: u16,
    /// The figatree's clock (RE-474): its frames to the `End` or the first
    /// `Loop` command, with [`CLIP_LOOPS`] set when it loops, or
    /// [`CLIP_UNKNOWN`] without a figatree the generator could walk.
    pub clip: u16,
    /// Index of the figatree's run in `END_BLOCKS` (see [`end_blocks`]), or
    /// [`NO_END_BLOCKS`].
    pub end_blocks: u16,
    /// The record's last half-word: 0.
    pub pad: u16,
}

// SAFETY: `repr(C)`, four `u32`-sized words of integers (16 bytes, 4-byte
// aligned, no padding): every bit pattern is a value.
unsafe impl Pod for MotionDesc {
    const KIND: Kind = Kind::U32;
}

/// [`MotionDesc::end_blocks`] for a figatree without a run: it loops, its
/// last scripted joint does not run [`MotionDesc::anim_length`] frames, or a
/// payload or the block count passes 255 (none do in the US ROM).
pub const NO_END_BLOCKS: u16 = 0xFFFF;

/// [`MotionDesc::clip`]'s loop bit: the figatree ends in `Loop` (back to
/// its first frame) rather than `End`.
pub const CLIP_LOOPS: u16 = 0x8000;

/// [`MotionDesc::clip`] without a figatree file (`anim_file_id` 0, or a
/// shield pose): `ftMainSetStatus` leaves the playing figatree alone.
pub const CLIP_NONE: u16 = 0xFFFE;

/// [`MotionDesc::clip`] for a figatree the generator could not walk: the
/// figatree clock then counts on, as the status clock does.
pub const CLIP_UNKNOWN: u16 = 0xFFFF;

/// `FTAnimDesc.flags.is_use_animlocks`, the word's lowest bit.
pub const ANIM_FLAG_ANIMLOCKS: u32 = 0x0000_0001;

/// `FTAnimDesc.flags.is_use_transn_joint`.
pub const ANIM_FLAG_TRANSN: u32 = 0x4000_0000;

/// `FTAnimDesc.flags.is_use_xrotn_joint` (`ftdef.h`'s
/// `FTANIM_FLAG_TRANSN_JOINT`, the names swapped).
pub const ANIM_FLAG_XROTN: u32 = 0x8000_0000;

/// `FTAnimDesc.flags.is_use_yrotn_joint`.
pub const ANIM_FLAG_YROTN: u32 = 0x2000_0000;

/// Whether the status's motion animates `YRotN` (`is_use_yrotn_joint`):
/// `ftMainSetStatus` resets the joint and the figatree drives it.
pub fn uses_yrotn(kind: FighterKind, status: AnyStatus) -> bool {
    motion_desc(kind, status).is_some_and(|d| d.anim_flags & ANIM_FLAG_YROTN != 0)
}

/// Whether the status's motion interposes `XRotN` between TopN and the
/// model: the clip's `XRotN` joint then poses the whole model (RE-468).
/// It leads the clip, after a detached `TransN` when the motion also has
/// one ([`uses_transn`]; Link's entry).
pub fn leads_with_xrotn(kind: FighterKind, status: AnyStatus) -> bool {
    motion_desc(kind, status).is_some_and(|d| d.anim_flags & ANIM_FLAG_XROTN != 0)
}

/// `FTAnimDesc::flags.is_use_animlocks`, bit 0: the motion animates the
/// fighter's `animlock` parts and builds every part with the
/// accumulated-scale matrices. Without it, those parts stay at their rest
/// transform (`ftParamSetAnimLocks`, RE-509). `ftMainSetStatus` copies it
/// to `fp->is_use_animlocks` only when the motion installs a figatree.
pub fn uses_animlocks(kind: FighterKind, status: AnyStatus) -> bool {
    motion_desc(kind, status).is_some_and(|d| d.anim_flags & ANIM_FLAG_ANIMLOCKS != 0)
}

/// Whether the status's motion moves the fighter by its TransN joint
/// (`fp->anim_desc.flags.is_use_transn_joint`), which
/// `ftPhysicsApplyGroundFrictionOrTransN` reads.
pub fn uses_transn(kind: FighterKind, status: AnyStatus) -> bool {
    motion_desc(kind, status).is_some_and(|d| d.anim_flags & ANIM_FLAG_TRANSN != 0)
}

/// One fighter's `*MainMotion` file and motion table.
#[derive(Debug)]
pub struct FighterScripts {
    pub words: &'static [u32],
    pub motions: &'static [MotionDesc],
    /// `dFT<Name>SpecialStatusDescs[..].mflags.motion_id`.
    pub special_status_motion: &'static [i16],
}

impl FighterScripts {
    /// No scripts (the stub's).
    const EMPTY: Self = Self {
        words: &[],
        motions: &[],
        special_status_motion: &[],
    };
}

/// A script index with this bit set reads the fighter's demo scripts
/// ([`DemoScripts::words`]): a demo fighter's threads ([`start_demo`]) and
/// the part-event walk.
pub const DEMO_BIT: u32 = 0x2000_0000;

/// One fighter's `dFT<Name>SubMotionDescs` scripts (`sc/scsubsys`): the
/// demo statuses the selects and the results set (`nFTDemoStatusNull` to
/// `nFTDemoStatusLose`, `D_ovl1_80390BE8`'s motion ids 0 to 5), RE-426.
#[derive(Debug)]
pub struct DemoScripts {
    pub words: &'static [u32],
    /// Word index of each row's script, or [`NO_SCRIPT`].
    pub rows: [u32; 24],
}

impl DemoScripts {
    /// No scripts (the stub's).
    const EMPTY: Self = Self {
        words: &[],
        rows: [0; 24],
    };
}

/// The fighter's [`DemoScripts`] (every kind has one).
pub fn demo_scripts(kind: FighterKind) -> Option<&'static DemoScripts> {
    DEMO_SCRIPTS.get().get(kind as usize)
}

/// `FTAttributes` fields the hit pipeline reads (generated from the
/// fighters' `relocData/*Main.c`, US).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CombatAttrs {
    /// Model scale; `MakeAttackCollScaled` offsets divide by it.
    pub size: f32,
    /// `ReboundWait`'s animation spreads over the rebound time.
    pub rebound_anim_length: f32,
    pub shield_size: f32,
    /// `ShieldBreakFly`'s launch speed.
    pub shield_break_vel_y: f32,
    pub jostle_width: f32,
    pub jostle_x: f32,
    /// `hit_detect_range`: up, down, sideways reach from TopN.
    pub hit_detect_range: [f32; 3],
    /// `effect_joint_ids`: the joints `ftParamGetEffectJointPosition`
    /// cycles through for flames, sparks and shocks.
    pub effect_joint_ids: [u8; 5],
    /// `joint_itemlight_id`: `ftParamGetJointID`'s `-2`.
    pub joint_itemlight_id: u8,
    /// `dead_fgm_ids`: the KO voice and sound `ftCommonDeadInitStatusVars`
    /// queues.
    pub dead_fgm_ids: [u16; 2],
    /// `deadup_sfx`: the Star-KO voice.
    pub deadup_sfx: u16,
    /// `damage_sfx`: `ftCommonDamageInitDamageVars`'s voice.
    pub damage_sfx: u16,
    /// `smash_sfx`: `nFTMotionEventPlaySmashVoice` picks one at random.
    pub smash_sfx: [u16; 3],
    /// `heavyget_sfx`: `itMainSetFighterHold` for a heavy item.
    pub heavyget_sfx: u16,
    /// `is_have_voice`: gates `PlayVoiceStoreInfo` and
    /// `PlayLoopVoiceStoreInfo`.
    pub is_have_voice: bool,
    /// `is_have_attacks3`, `is_have_attackhi3`, `is_have_attacklw3`: set
    /// for every fighter in the ROM, so the tilt checks never read them
    /// (`status::check_ftilt`).
    pub is_have_tilts: [bool; 3],
    /// `joint_rfoot_id`, `joint_lfoot_id`: the leg roots
    /// `mpCommonUpdateFighterSlopeContour` bends.
    pub foot_joint_ids: [u8; 2],
    /// `joint_rfoot_rotate`, `joint_lfoot_rotate`: the knee-local x of the
    /// point it holds over the floor.
    pub foot_rotates: [f32; 2],
    /// `unk_0x31C`: how far below the leg root `func_ovl2_800DDF74` lets
    /// the foot target reach.
    pub foot_reach: f32,
    /// `unk_0x320`: the steepest slope (radians) `func_ovl2_800DDF74` lets
    /// a foot target drop below TopN along.
    pub foot_slope_angle: f32,
    /// `item_pickup` (`FTItemPickup`): `pickup_offset_light`,
    /// `pickup_range_light`, `pickup_offset_heavy`, `pickup_range_heavy`,
    /// `x` then `y` each.
    pub item_pickup: [f32; 8],
    /// `throw_walkslow_anim_length`, `throw_walkmiddle_anim_length` and
    /// `throw_walkfast_anim_length`: Donkey Kong's cargo walks.
    pub throw_walk_anim_lengths: [f32; 3],
}

impl CombatAttrs {
    /// Zeros (the stub's).
    const EMPTY: Self = Self {
        size: 0.0,
        rebound_anim_length: 0.0,
        shield_size: 0.0,
        shield_break_vel_y: 0.0,
        jostle_width: 0.0,
        jostle_x: 0.0,
        hit_detect_range: [0.0; 3],
        effect_joint_ids: [0; 5],
        joint_itemlight_id: 0,
        dead_fgm_ids: [0; 2],
        deadup_sfx: 0,
        damage_sfx: 0,
        smash_sfx: [0; 3],
        heavyget_sfx: 0,
        is_have_voice: false,
        is_have_tilts: [false; 3],
        foot_joint_ids: [0; 2],
        foot_rotates: [0.0; 2],
        foot_reach: 0.0,
        foot_slope_angle: 0.0,
        item_pickup: [0.0; 8],
        throw_walk_anim_lengths: [0.0; 3],
    };

    /// One `CombatAttrs` row of the pack's `TABLES` section (41 words, in
    /// the order `ssb-tablegen`'s `motion::attr_words` writes them).
    fn decode(w: &[u32; 41]) -> Self {
        let f = |i: usize| f32::from_bits(w[i]);
        // `joint_itemlight_id`: Master Hand's -1, no item-light joint.
        let light = w[14] as i32;
        // `is_have_attack11..is_have_voice`, MSB first: `is_have_voice` is
        // the 22nd field, `is_have_attacks3`..`is_have_attacklw3` the 4th
        // to 6th.
        let have = |bit: u32| w[23] & (1 << (31 - bit)) != 0;
        // `joint_rfoot_id`, `joint_lfoot_id`: -1 for none.
        let foot = |i: usize| (w[i] as i32).clamp(-1, 254) as u8;
        Self {
            size: f(0),
            rebound_anim_length: f(1),
            shield_size: f(2),
            shield_break_vel_y: f(3),
            jostle_width: f(4),
            jostle_x: f(5),
            hit_detect_range: [f(6), f(7), f(8)],
            effect_joint_ids: core::array::from_fn(|i| w[9 + i] as u8),
            joint_itemlight_id: if light < 0 { u8::MAX } else { light as u8 },
            dead_fgm_ids: [w[15] as u16, w[16] as u16],
            deadup_sfx: w[17] as u16,
            damage_sfx: w[18] as u16,
            smash_sfx: [w[19] as u16, w[20] as u16, w[21] as u16],
            heavyget_sfx: w[22] as u16,
            is_have_voice: have(21),
            is_have_tilts: [have(3), have(4), have(5)],
            foot_joint_ids: [foot(24), foot(25)],
            foot_rotates: [f(26), f(27)],
            foot_reach: f(28),
            foot_slope_angle: f(29),
            item_pickup: core::array::from_fn(|i| f(30 + i)),
            throw_walk_anim_lengths: [f(38), f(39), f(40)],
        }
    }
}

/// `attr->is_have_voice`.
fn has_voice(f: &Fighter) -> bool {
    combat_attrs(f.kind).is_some_and(|a| a.is_have_voice)
}

/// The fighter's [`CombatAttrs`] (every kind has them).
#[inline(never)]
pub fn combat_attrs(kind: FighterKind) -> Option<&'static CombatAttrs> {
    COMBAT_ATTRS.get().get(kind as usize)
}

/// `FTMotionEvent`.
mod op {
    pub const END: u32 = 0;
    pub const SYNC_WAIT: u32 = 1;
    pub const ASYNC_WAIT: u32 = 2;
    pub const MAKE_ATTACK_COLL: u32 = 3;
    pub const MAKE_ATTACK_COLL_SCALED: u32 = 4;
    pub const CLEAR_ATTACK_COLL_ID: u32 = 5;
    pub const CLEAR_ATTACK_COLL_ALL: u32 = 6;
    pub const SET_ATTACK_COLL_OFFSET: u32 = 7;
    pub const SET_ATTACK_COLL_DAMAGE: u32 = 8;
    pub const SET_ATTACK_COLL_SIZE: u32 = 9;
    pub const SET_ATTACK_COLL_SOUND_LEVEL: u32 = 10;
    pub const REFRESH_ATTACK_COLL_ID: u32 = 11;
    pub const SET_THROW: u32 = 12;
    pub const SET_DAMAGE_THROWN: u32 = 13;
    pub const PLAY_FGM: u32 = 14;
    pub const PLAY_LOOP_SFX_STORE_INFO: u32 = 15;
    pub const STOP_LOOP_SFX: u32 = 16;
    pub const PLAY_VOICE_STORE_INFO: u32 = 17;
    pub const PLAY_LOOP_VOICE_STORE_INFO: u32 = 18;
    pub const PLAY_FGM_STORE_INFO: u32 = 19;
    pub const PLAY_SMASH_VOICE: u32 = 20;
    pub const SET_FLAG0: u32 = 21;
    pub const SET_FLAG2: u32 = 23;
    pub const SET_FLAG3: u32 = 24;
    pub const SET_AIR_JUMP_ADD: u32 = 25;
    pub const SET_AIR_JUMP_MAX: u32 = 26;
    pub const SET_HIT_STATUS_PART_ALL: u32 = 27;
    pub const SET_HIT_STATUS_PART_ID: u32 = 28;
    pub const SET_HIT_STATUS_ALL: u32 = 29;
    pub const RESET_DAMAGE_COLL_PART_ALL: u32 = 30;
    pub const SET_DAMAGE_COLL_PART_ID: u32 = 31;
    pub const LOOP_BEGIN: u32 = 32;
    pub const LOOP_END: u32 = 33;
    pub const SUBROUTINE: u32 = 34;
    pub const RETURN: u32 = 35;
    pub const GOTO: u32 = 36;
    pub const PAUSE_SCRIPT: u32 = 37;
    pub const EFFECT: u32 = 38;
    pub const EFFECT_ITEM_HOLD: u32 = 39;
    pub const SET_MODEL_PART_ID: u32 = 40;
    pub const RESET_MODEL_PART_ALL: u32 = 41;
    pub const HIDE_MODEL_PART_ALL: u32 = 42;
    pub const SET_TEXTURE_PART_ID: u32 = 43;
    pub const SET_COL_ANIM: u32 = 44;
    pub const RESET_COL_ANIM: u32 = 45;
    pub const SET_PARALLEL_SCRIPT: u32 = 46;
    pub const SET_SLOPE_CONTOUR: u32 = 47;
    pub const HIDE_ITEM: u32 = 48;
    pub const MAKE_RUMBLE: u32 = 49;
    pub const STOP_RUMBLE: u32 = 50;
    pub const SET_AFTER_IMAGE: u32 = 51;
}

/// Words each command occupies (`ftMotionEventAdvance` sizes).
fn command_words(opcode: u32) -> u32 {
    match opcode {
        op::MAKE_ATTACK_COLL | op::MAKE_ATTACK_COLL_SCALED => 5,
        op::EFFECT | op::EFFECT_ITEM_HOLD | op::SET_DAMAGE_COLL_PART_ID => 4,
        op::SET_ATTACK_COLL_OFFSET
        | op::SET_THROW
        | op::SET_DAMAGE_THROWN
        | op::SUBROUTINE
        | op::GOTO
        | op::SET_PARALLEL_SCRIPT => 2,
        _ => 1,
    }
}

const STACK_MAX: usize = 8;

/// `FTMotionScript`: one running script. `p_goto`/`loop_count` share one
/// stack indexed by `script_id`; a loop takes two slots, a subroutine one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScriptThread {
    pub pc: u32,
    pub wait: f32,
    script_id: usize,
    p_goto: [u32; STACK_MAX],
    loop_count: [i32; STACK_MAX],
}

impl Default for ScriptThread {
    fn default() -> Self {
        ScriptThread {
            pc: NO_SCRIPT,
            wait: 0.0,
            script_id: 0,
            p_goto: [NO_SCRIPT; STACK_MAX],
            loop_count: [0; STACK_MAX],
        }
    }
}

/// `FTStruct::motion_scripts` and `motion_vars.flags`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MotionState {
    /// `motion_scripts[0]`: `[0]` the status's script, `[1]` a
    /// `SetParallelScript` thread.
    pub threads: [ScriptThread; 2],
    /// `motion_scripts[1]`: the copies whose `Effect` events
    /// `ftMainUpdateMotionEventsForwardEffect` makes at the end of
    /// `ftMainProcPhysicsMap`.
    pub effect_threads: [ScriptThread; 2],
    /// `is_events_forward`: set from `ftMainProcUpdateInterrupt` to the end
    /// of `ftMainProcPhysicsMap`. While it is set the status scripts skip
    /// their `Effect` events, which the effect copies make later.
    pub is_events_forward: bool,
    /// `motion_vars.flags.flag0`..`flag3`.
    pub flags: [u32; 4],
}

/// How a pass reads the script (`ftMainUpdateMotionEventsAll`,
/// `...Forward` and `...ForwardEffect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pass {
    All,
    Forward,
    ForwardEffect,
}

/// The fighter's script table (every kind has one).
///
/// This and the other motion lookups stay out of line: inlined, their
/// store reads grew hot callers off their `.text` pins on the PSP (+0.15 ms
/// busy, RE-589 item 8).
#[inline(never)]
pub fn fighter_scripts(kind: FighterKind) -> Option<&'static FighterScripts> {
    FIGHTER_SCRIPTS.get().get(kind as usize)
}

/// `status_desc->mflags.motion_id`, or `None` for `-1`/`-2` (no new motion).
#[inline(never)]
pub fn motion_id(kind: FighterKind, status: AnyStatus) -> Option<usize> {
    let id = status.id();
    let motion = if id < SPECIAL_STATUS_START {
        *COMMON_STATUS_MOTION.get().get(usize::from(id))?
    } else {
        *fighter_scripts(kind)?
            .special_status_motion
            .get(usize::from(id - SPECIAL_STATUS_START))?
    };
    usize::try_from(motion).ok()
}

/// The motion desc a status plays.
#[inline(never)]
pub fn motion_desc(kind: FighterKind, status: AnyStatus) -> Option<MotionDesc> {
    let table = fighter_scripts(kind)?;
    table.motions.get(motion_id(kind, status)?).copied()
}

/// What `ftMainSetStatus` does to the figatree and its clock
/// (`gobj->anim_frame`) when it enters `status` (RE-474).
/// Whether `ftMainSetStatus` sets a motion (`motion_id` neither -1 nor
/// -2), and with it runs `ftMainPlayAnim`, which resets every part's
/// `transform_update_mode` (RE-509).
#[inline(never)]
pub fn sets_motion(kind: FighterKind, status: AnyStatus) -> bool {
    let Some(table) = fighter_scripts(kind) else {
        return true;
    };
    let id = status.id();
    let motion = if id < SPECIAL_STATUS_START {
        COMMON_STATUS_MOTION.get().get(usize::from(id)).copied()
    } else {
        table
            .special_status_motion
            .get(usize::from(id - SPECIAL_STATUS_START))
            .copied()
    };
    motion.is_none_or(|m| m >= 0)
}

#[inline(never)]
pub fn clip_on_set_status(kind: FighterKind, status: AnyStatus) -> crate::status::ClipStart {
    use crate::status::{Clip, ClipStart};
    let Some(table) = fighter_scripts(kind) else {
        return ClipStart::Restart(Clip::Unknown);
    };
    let id = status.id();
    let motion = if id < SPECIAL_STATUS_START {
        COMMON_STATUS_MOTION.get().get(usize::from(id)).copied()
    } else {
        table
            .special_status_motion
            .get(usize::from(id - SPECIAL_STATUS_START))
            .copied()
    };
    match motion {
        None => ClipStart::Restart(Clip::Unknown),
        // `motion_id` -1: the figatree plays on; -2: `ftParamPlayAnim`
        // skips the figatrees, so it stands still.
        Some(-1) => ClipStart::Keep,
        Some(m) if m < 0 => ClipStart::Freeze,
        Some(m) => match table.motions.get(m as usize).map(|d| d.clip) {
            None | Some(CLIP_UNKNOWN) => ClipStart::Restart(Clip::Unknown),
            Some(CLIP_NONE) => ClipStart::Keep,
            Some(c) if c & CLIP_LOOPS != 0 => {
                ClipStart::Restart(Clip::Loops(f32::from(c & !CLIP_LOOPS)))
            }
            Some(c) => ClipStart::Restart(Clip::Ends(f32::from(c))),
        },
    }
}

/// The block payloads of the status's figatree's last scripted joint, in
/// order: the `wait` countdown whose `End` sets `gobj->anim_frame <= 0`
/// (`ftAnimParseDObjFigatree`, `ftanim.c:82-121`; `ftParamUpdateAnimKeys`
/// parses `fp->joints` in order, so that joint writes it last). `None`
/// without a figatree that ends after [`anim_length`] frames.
#[inline(never)]
pub fn end_blocks(kind: FighterKind, status: AnyStatus) -> Option<&'static [u8]> {
    let at = usize::from(motion_desc(kind, status)?.end_blocks);
    let pool = END_BLOCKS.get();
    let len = usize::from(*pool.get(at)?);
    pool.get(at + 1..at + 1 + len)
}

/// The status's figatree length in frames, for statuses that end with their
/// animation (`ftAnimEndCheckSetStatus`). `None` without a figatree, for a
/// looping one, or for an unported fighter.
#[inline(never)]
pub fn anim_length(kind: FighterKind, status: AnyStatus) -> Option<f32> {
    match motion_desc(kind, status)?.anim_length {
        0 | 0xFFFF => None,
        n => Some(f32::from(n)),
    }
}

/// `ftMainSetStatus`'s script half: every thread stops, the status's own
/// script starts `frame_begin` into its motion, and the time-zero commands
/// run (or, entered part-way, the script fast-forwards). A status with no
/// motion (`-1`/`-2`) leaves every thread stopped.
pub fn start(f: &mut Fighter, frame_begin: f32) {
    f.motion_script.threads = [ScriptThread::default(); 2];
    f.motion_script.effect_threads = [ScriptThread::default(); 2];
    let Some(desc) = motion_desc(f.kind, f.status.status) else {
        return;
    };
    let speed = f.status.timing.anim_speed;
    f.motion_script.threads[0] = ScriptThread {
        pc: desc.script,
        wait: speed - frame_begin,
        ..ScriptThread::default()
    };
    f.motion_script.effect_threads[0] = f.motion_script.threads[0];
    if frame_begin != 0.0 {
        run_all(f, Pass::Forward);
        // `ftMainUpdateMotionEventsForward` always copies.
        f.motion_script.effect_threads = f.motion_script.threads;
    } else {
        advance(f);
    }
    // `ftMainSetStatus`: a status that starts at frame 0 also runs a frame
    // of its colour animation.
    if frame_begin == 0.0 {
        crate::colanim::run_update(f);
    }
}

/// `ftMainSetStatus(fighter_gobj, nFTDemoStatusNull + row,
/// FTSTATUS_PRESERVE_NONE, 1.0F, 0.0F)`'s script half for a demo status
/// (`scSubsysFighterSetStatus`, the `D_ovl1_80390BE8` rows: 0 the selects'
/// wait, 1 to 4 Win1 to Win4, 5 Lose, then the opening and stage-card
/// rows): the row's script from the fighter's [`DemoScripts`] starts at
/// speed 1 from frame 0 and its time-zero commands run, then a frame of
/// the colour animation. A row without a script leaves every thread
/// stopped.
pub fn start_demo(f: &mut Fighter, row: usize) {
    f.motion_script.threads = [ScriptThread::default(); 2];
    f.motion_script.effect_threads = [ScriptThread::default(); 2];
    f.status.timing.anim_speed = 1.0;
    f.status.anim_frame = 0.0;
    let pc = demo_scripts(f.kind)
        .and_then(|d| d.rows.get(row).copied())
        .filter(|&pc| pc != NO_SCRIPT)
        .map_or(NO_SCRIPT, |pc| pc | DEMO_BIT);
    f.motion_script.threads[0] = ScriptThread {
        pc,
        wait: 1.0,
        ..ScriptThread::default()
    };
    f.motion_script.effect_threads[0] = f.motion_script.threads[0];
    advance(f);
    crate::colanim::run_update(f);
}

/// `ftMainUpdateMotionEventsAll`: one frame of every running thread. Call
/// once per frame outside hitlag, after the animation clock advances.
pub fn advance(f: &mut Fighter) {
    run_all(f, Pass::All);
    if !f.motion_script.is_events_forward {
        f.motion_script.effect_threads = f.motion_script.threads;
    }
}

/// `ftMainUpdateMotionEventsForwardEffect`: the effect copies run their
/// flow and `Effect` events only. `ftMainProcPhysicsMap` runs it outside
/// hitlag, after `proc_map`; `ftMainSetStatus` before a new status's
/// scripts while the frame's passes run.
pub fn forward_effect(f: &mut Fighter) {
    run_all(f, Pass::ForwardEffect);
}

/// The end of `ftMainProcPhysicsMap`: the effect copies' pass outside
/// hitlag, then `is_events_forward = FALSE`.
pub fn end_physics(f: &mut Fighter) {
    if !f.is_in_hitlag() {
        forward_effect(f);
    }
    f.motion_script.is_events_forward = false;
}

fn run_all(f: &mut Fighter, pass: Pass) {
    for thread in 0..2 {
        run(f, thread, pass);
    }
}

fn thread_mut(f: &mut Fighter, pass: Pass, thread: usize) -> &mut ScriptThread {
    if pass == Pass::ForwardEffect {
        &mut f.motion_script.effect_threads[thread]
    } else {
        &mut f.motion_script.threads[thread]
    }
}

fn sign(value: u32, bits: u32) -> i32 {
    let shift = 32 - bits;
    ((value << shift) as i32) >> shift
}

fn run(f: &mut Fighter, thread: usize, pass: Pass) {
    let Some(table) = fighter_scripts(f.kind) else {
        return;
    };
    let words = table.words;
    let speed = f.status.timing.anim_speed;
    let anim_frame = f.status.anim_frame;
    {
        let t = thread_mut(f, pass, thread);
        if t.pc == NO_SCRIPT {
            return;
        }
        if t.wait != f32::MAX {
            t.wait -= speed;
        }
    }
    // A script that loops without waiting would hang the original too; the
    // cap only keeps a data error from hanging the port.
    for _ in 0..4096 {
        let t = *thread_mut(f, pass, thread);
        let (words, base) = if t.pc == NO_SCRIPT {
            (words, 0)
        } else if t.pc & COMMON_BIT != 0 {
            (&COMMON_MOVESET.get()[..], COMMON_BIT)
        } else if t.pc & DEMO_BIT != 0 {
            // A demo status's script ([`start_demo`]).
            (demo_scripts(f.kind).map_or(&[][..], |d| d.words), DEMO_BIT)
        } else {
            (words, 0)
        };
        if t.pc == NO_SCRIPT || (t.pc - base) as usize >= words.len() {
            thread_mut(f, pass, thread).pc = NO_SCRIPT;
            return;
        }
        if t.wait == f32::MAX {
            if speed <= anim_frame {
                return;
            }
            thread_mut(f, pass, thread).wait = -anim_frame;
        } else if t.wait > 0.0 {
            return;
        }
        let pc = (t.pc - base) as usize;
        let w = words[pc];
        let opcode = w >> 26;
        let skip = skips(pass, opcode, f.motion_script.is_events_forward);
        if skip {
            thread_mut(f, pass, thread).pc += command_words(opcode);
            continue;
        }
        execute(
            f, pass, thread, words, base, pc, w, opcode, anim_frame, speed,
        );
    }
}

/// Whether `pass` steps over `opcode` (`ftMotionEventAdvance` by
/// [`command_words`]) instead of handing it to `ftMainParseMotionEvent`
/// (`ftmain.c:697-939`).
///
/// - `All`: `Effect`/`EffectItemHold` while `is_events_forward`
///   (`ftmain.c:735`).
/// - `Forward`: attack-collision, sound, flag 0-2, aerial-jump, colour
///   animation, rumble, after-image and effect commands
///   (`ftmain.c:795-834`); `SetFlag3` and the rest run.
/// - `ForwardEffect`: everything but the flow commands, `SetDamageThrown`
///   and the effects (`ftmain.c:892-931`).
fn skips(pass: Pass, opcode: u32, is_events_forward: bool) -> bool {
    let is_effect = matches!(opcode, op::EFFECT | op::EFFECT_ITEM_HOLD);
    match pass {
        Pass::All => is_effect && is_events_forward,
        Pass::Forward => {
            is_effect
                || matches!(
                    opcode,
                    op::MAKE_ATTACK_COLL
                        | op::MAKE_ATTACK_COLL_SCALED
                        | op::SET_ATTACK_COLL_OFFSET
                        | op::CLEAR_ATTACK_COLL_ID
                        | op::CLEAR_ATTACK_COLL_ALL
                        | op::SET_ATTACK_COLL_DAMAGE
                        | op::SET_ATTACK_COLL_SIZE
                        | op::SET_ATTACK_COLL_SOUND_LEVEL
                        | op::REFRESH_ATTACK_COLL_ID
                        | op::PLAY_FGM..=op::PLAY_SMASH_VOICE
                        | op::SET_FLAG0..=op::SET_FLAG2
                        | op::SET_AIR_JUMP_ADD
                        | op::SET_AIR_JUMP_MAX
                        | op::SET_COL_ANIM
                        | op::RESET_COL_ANIM
                        | op::MAKE_RUMBLE
                        | op::STOP_RUMBLE
                        | op::SET_AFTER_IMAGE
                )
        }
        Pass::ForwardEffect => {
            !(is_effect
                || matches!(
                    opcode,
                    op::END
                        | op::SYNC_WAIT
                        | op::ASYNC_WAIT
                        | op::SET_DAMAGE_THROWN
                        | op::LOOP_BEGIN
                        | op::LOOP_END
                        | op::SUBROUTINE
                        | op::RETURN
                        | op::GOTO
                        | op::PAUSE_SCRIPT
                ))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn execute(
    f: &mut Fighter,
    pass: Pass,
    thread: usize,
    words: &'static [u32],
    base: u32,
    pc: usize,
    w: u32,
    opcode: u32,
    anim_frame: f32,
    speed: f32,
) {
    let value = w & 0x03FF_FFFF;
    let next = base + (pc as u32) + command_words(opcode);
    let word = |i: usize| words.get(pc + i).copied().unwrap_or(0);
    // A pointer in the demo words is a plain index into them; the main
    // and common words' pointers carry their table already.
    let target = |t: u32| {
        if t == NO_SCRIPT {
            t
        } else {
            t | (base & DEMO_BIT)
        }
    };
    match opcode {
        op::END => {
            thread_mut(f, pass, thread).pc = NO_SCRIPT;
            return;
        }
        op::SYNC_WAIT => thread_mut(f, pass, thread).wait += value as f32,
        op::ASYNC_WAIT => thread_mut(f, pass, thread).wait = value as f32 - anim_frame,
        // `fp->pkind != nFTPlayerKindDemo`.
        op::MAKE_ATTACK_COLL | op::MAKE_ATTACK_COLL_SCALED if f.is_demo => {}
        op::MAKE_ATTACK_COLL | op::MAKE_ATTACK_COLL_SCALED => {
            make_attack_coll(f, [w, word(1), word(2), word(3), word(4)], opcode);
        }
        op::SET_ATTACK_COLL_OFFSET => {
            let id = ((w >> 23) & 7) as usize;
            let w2 = word(1);
            if let Some(coll) = f.attack_colls.get_mut(id) {
                coll.offset = Vec3::new(
                    sign((w >> 7) & 0xFFFF, 16) as f32,
                    sign(w2 >> 16, 16) as f32,
                    sign(w2 & 0xFFFF, 16) as f32,
                );
            }
        }
        op::SET_ATTACK_COLL_DAMAGE if f.is_demo => {}
        op::SET_ATTACK_COLL_DAMAGE => {
            let id = ((w >> 23) & 7) as usize;
            let damage = ((w >> 15) & 0xFF) as i32;
            if id < f.attack_colls.len() {
                let coll = f.attack_colls[id];
                f.attack_colls[id].damage =
                    f.stale
                        .staled_damage(damage, coll.motion_attack_id, coll.motion_count);
            }
        }
        op::SET_ATTACK_COLL_SIZE => {
            let id = ((w >> 23) & 7) as usize;
            if let Some(coll) = f.attack_colls.get_mut(id) {
                coll.size = ((w >> 7) & 0xFFFF) as f32 * 0.5;
            }
        }
        op::SET_ATTACK_COLL_SOUND_LEVEL => {
            let id = ((w >> 23) & 7) as usize;
            if let Some(coll) = f.attack_colls.get_mut(id) {
                coll.fgm_level = ((w >> 20) & 7) as u8;
            }
        }
        op::REFRESH_ATTACK_COLL_ID => {
            // `ftParamRefreshAttackCollID`.
            if let Some(coll) = f.attack_colls.get_mut(value as usize) {
                coll.state = AttackState::New;
                coll.clear_records();
            }
        }
        op::CLEAR_ATTACK_COLL_ID => {
            if let Some(coll) = f.attack_colls.get_mut(value as usize) {
                coll.state = AttackState::Off;
            }
        }
        op::CLEAR_ATTACK_COLL_ALL => crate::combat::clear_attack_colls(f),
        // The sound commands. `is_muted` gates them all but
        // `StopLoopSFX` (the Characters menu's fighter).
        op::PLAY_FGM_STORE_INFO
        | op::PLAY_FGM
        | op::PLAY_LOOP_SFX_STORE_INFO
        | op::PLAY_VOICE_STORE_INFO
        | op::PLAY_LOOP_VOICE_STORE_INFO
        | op::PLAY_SMASH_VOICE
            if f.is_muted => {}
        // `nFTMotionEventPlayFGMStoreInfo`.
        op::PLAY_FGM_STORE_INFO => crate::fighter_sound::play_fgm_store_info(f, value as u16),
        // `nFTMotionEventPlayFGM`: the handle is dropped.
        op::PLAY_FGM => {
            crate::sound::play_fgm(value as u16);
        }
        op::PLAY_LOOP_SFX_STORE_INFO => crate::fighter_sound::play_loop_sfx(f, value as u16),
        op::STOP_LOOP_SFX => crate::fighter_sound::stop_loop_sfx(f),
        // `nFTMotionEventPlayVoiceStoreInfo` and
        // `nFTMotionEventPlayLoopVoiceStoreInfo` (into the loop slot, so a
        // status change stops it): `attr->is_have_voice` gates them.
        op::PLAY_VOICE_STORE_INFO => {
            if has_voice(f) {
                crate::fighter_sound::play_voice(f, value as u16);
            }
        }
        op::PLAY_LOOP_VOICE_STORE_INFO => {
            if has_voice(f) {
                crate::fighter_sound::play_loop_sfx(f, value as u16);
            }
        }
        // `nFTMotionEventPlaySmashVoice`: one of `attr->smash_sfx[3]` at
        // random. The draw comes first and happens whether or not a sound
        // plays, as the original's does (RE-468: Mario's up smash in How to
        // Play).
        op::PLAY_SMASH_VOICE => {
            let r = crate::rng::rand_int_range(3) as usize;
            if let Some(a) = combat_attrs(f.kind) {
                crate::fighter_sound::play_voice(f, a.smash_sfx[r]);
            }
        }

        op::SET_FLAG0..=op::SET_FLAG3 => {
            f.motion_script.flags[(opcode - op::SET_FLAG0) as usize] = value;
        }
        // `nFTMotionEventSetSlopeContour`: the feet (and body) the map step
        // fits to the floor. TopN's tilt goes back to 0 unless `FULL` stays
        // on.
        op::SET_SLOPE_CONTOUR => {
            let old = f.slope_contour;
            f.slope_contour = (value & 7) as u8;
            if old & f.slope_contour & crate::slope_contour::FLAG_FULL == 0 {
                f.topn_rotate_x = 0.0;
            }
        }
        // `nFTMotionEventHideItem`: `is_item_show = value`.
        op::HIDE_ITEM => f.is_item_show = value != 0,
        // `nFTMotionEventMakeRumble` (`length : 13`, `rumble_id : 13`) and
        // `StopRumble` (`value`, the id), skipped for a Demo fighter
        // (ftmain.c:671-690). Make goes through `ftParamMakeRumble`'s Man
        // gate; Stop has no gate past Demo.
        op::MAKE_RUMBLE => {
            if !f.is_demo {
                let id = u8::try_from(w & 0x1FFF).unwrap_or(u8::MAX);
                crate::rumble::make(f, id, ((w >> 13) & 0x1FFF) as i32);
            }
        }
        op::STOP_RUMBLE => crate::rumble::stop(f, value),
        // `nFTMotionEventSetAfterImage`: `is_itemswing : 8`, `drawstatus : 18`
        // stored into the `s8`.
        op::SET_AFTER_IMAGE => {
            f.afterimage.is_itemswing = (w >> 18) & 0xFF != 0;
            f.afterimage.drawstatus = sign(w & 0x3FFFF, 18) as i8;
        }
        // `ftmain.c:400-418`: `ga` alone, not `mpCommonSetFighterAir`.
        op::SET_AIR_JUMP_ADD => {
            f.set_ga_air();
            f.physics.vel_air.z = 0.0;
            f.pos.z = 0.0;
            f.physics.jumps_used = f.physics.jumps_used.saturating_add(1);
        }
        op::SET_AIR_JUMP_MAX => {
            f.set_ga_air();
            f.physics.vel_air.z = 0.0;
            f.pos.z = 0.0;
            f.physics.jumps_used = f.attributes.jumps_max;
        }
        op::SET_HIT_STATUS_PART_ALL => {
            crate::hurtbox::set_hit_status_part_all(f, HitStatus::from_raw(value));
        }
        op::SET_HIT_STATUS_PART_ID => {
            let joint = sign((w >> 19) & 0x7F, 7);
            let status = HitStatus::from_raw(w & 0x7FFFF);
            crate::hurtbox::set_hit_status_part_id(f, joint, status);
        }
        op::SET_HIT_STATUS_ALL => {
            crate::hurtbox::set_hit_status_all(f, HitStatus::from_raw(value));
        }
        op::RESET_DAMAGE_COLL_PART_ALL => crate::hurtbox::reset_damage_colls(f),
        op::SET_DAMAGE_COLL_PART_ID => {
            let joint = sign((w >> 19) & 0x7F, 7);
            let (w2, w3, w4) = (word(1), word(2), word(3));
            let offset = Vec3::new(
                sign(w2 >> 16, 16) as f32,
                sign(w2 & 0xFFFF, 16) as f32,
                sign(w3 >> 16, 16) as f32,
            );
            let size = Vec3::new(
                sign(w3 & 0xFFFF, 16) as f32,
                sign(w4 >> 16, 16) as f32,
                sign(w4 & 0xFFFF, 16) as f32,
            );
            crate::hurtbox::modify_damage_coll(f, joint, offset, size);
        }
        op::LOOP_BEGIN => {
            let t = thread_mut(f, pass, thread);
            if t.script_id + 2 <= STACK_MAX {
                t.p_goto[t.script_id] = next;
                t.loop_count[t.script_id] = value as i32;
                t.script_id += 2;
            }
        }
        op::LOOP_END => {
            let t = thread_mut(f, pass, thread);
            if t.script_id >= 2 {
                let slot = t.script_id - 2;
                t.loop_count[slot] -= 1;
                if t.loop_count[slot] != 0 {
                    t.pc = t.p_goto[slot];
                    return;
                }
                t.script_id -= 2;
            }
        }
        op::SUBROUTINE | op::SET_DAMAGE_THROWN => {
            let target = if opcode == op::SET_DAMAGE_THROWN {
                f.thrown
                    .owner
                    .and_then(|owner| {
                        let table = word(1);
                        if table == NO_SCRIPT || f.thrown.script_id >= 2 {
                            return None;
                        }
                        let (data, table_base) = if table & COMMON_BIT != 0 {
                            (&COMMON_MOVESET.get()[..], COMMON_BIT)
                        } else {
                            (fighter_scripts(f.kind)?.words, 0)
                        };
                        data.get(
                            (table - table_base) as usize
                                + usize::from(f.thrown.script_id) * 27
                                + owner.kind as usize,
                        )
                        .copied()
                    })
                    .unwrap_or(NO_SCRIPT)
            } else {
                target(word(1))
            };
            let t = thread_mut(f, pass, thread);
            if target == NO_SCRIPT || t.script_id >= STACK_MAX {
                // No subroutine (or no throwing fighter).
                t.pc = next;
                return;
            }
            t.p_goto[t.script_id] = next;
            t.script_id += 1;
            t.pc = target;
            return;
        }
        op::RETURN => {
            let t = thread_mut(f, pass, thread);
            if t.script_id == 0 {
                t.pc = NO_SCRIPT;
                return;
            }
            t.script_id -= 1;
            t.pc = t.p_goto[t.script_id];
            return;
        }
        op::GOTO => {
            thread_mut(f, pass, thread).pc = target(word(1));
            return;
        }
        op::PAUSE_SCRIPT => thread_mut(f, pass, thread).wait = f32::MAX,
        // `fp->is_effect_skip` (Mushroom Kingdom's pipes) skips the event.
        op::EFFECT | op::EFFECT_ITEM_HOLD if f.dokan.is_effect_skip => {}
        op::EFFECT | op::EFFECT_ITEM_HOLD => {
            let (w2, w3, w4) = (word(1), word(2), word(3));
            let joint = crate::fteffect::joint_id(f.kind, sign((w >> 19) & 0x7F, 7) as i8);
            crate::fteffect::request(
                f,
                crate::fteffect::EffectRequest {
                    kind: ((w >> 10) & 0x1FF) as u16,
                    joint,
                    offset: Some(Vec3::new(
                        sign(w2 >> 16, 16) as f32,
                        sign(w2 & 0xFFFF, 16) as f32,
                        sign(w3 >> 16, 16) as f32,
                    )),
                    scatter: Some(Vec3::new(
                        sign(w3 & 0xFFFF, 16) as f32,
                        sign(w4 >> 16, 16) as f32,
                        sign(w4 & 0xFFFF, 16) as f32,
                    )),
                    lr: f.facing.sign() as i8,
                    is_scale_pos: opcode == op::EFFECT_ITEM_HOLD,
                    flag: (w & 0x3FF) as u16,
                },
            );
        }
        op::SET_COL_ANIM => {
            // `ftMotionCommandSetColAnim(id, length)`: 8-bit id, 18-bit length.
            let id = crate::colanim::ColAnimId(((w >> 18) & 0xFF) as u8);
            crate::colanim::check_set(f, id, (w & 0x3_FFFF) as i32);
        }
        op::RESET_COL_ANIM => crate::colanim::reset_stat_update(f),
        op::SET_MODEL_PART_ID => {
            // `ftMotionCommandSetModelPartID(jid, mid)`: a 7-bit joint and a
            // 19-bit part, both signed (RE-425).
            let joint = sign((w >> 19) & 0x7F, 7);
            let part = sign(w & 0x7_FFFF, 19);
            if let Some(joint) = crate::modelpart::motion_joint(f, joint) {
                f.model_parts.set(joint, part as i8);
            }
        }
        op::RESET_MODEL_PART_ALL => f.model_parts.reset_all(),
        op::HIDE_MODEL_PART_ALL => f.model_parts.hide_all(),
        op::SET_TEXTURE_PART_ID => {
            // `ftMotionCommandSetTexturePartID`: a 6-bit part and a 20-bit
            // texture id (RE-426).
            let (part, id) = texture_part_event(w);
            f.model_parts.set_texture(part, id);
        }
        op::SET_PARALLEL_SCRIPT => {
            let target = target(word(1));
            if thread == 0 && f.motion_script.threads[1].pc == NO_SCRIPT && target != NO_SCRIPT {
                f.motion_script.threads[1] = ScriptThread {
                    pc: target,
                    wait: speed - anim_frame,
                    ..ScriptThread::default()
                };
                f.motion_script.effect_threads[1] = f.motion_script.threads[1];
            }
        }
        _ => {}
    }
    thread_mut(f, pass, thread).pc = next;
}

/// `FTMotionEventSetTexturePartID`'s `(texturepart_id, frame)`.
fn texture_part_event(w: u32) -> (usize, i8) {
    (((w >> 20) & 0x3F) as usize, (w & 0xF_FFFF) as i8)
}

/// Every `SetModelPartID` a playable fighter's scripts can reach, as
/// `(joint, part)` with `ftParamGetJointID`'s -2 resolved, walked from each
/// motion's script through its gotos, subroutines and parallel scripts. The
/// asset pipeline packs the parts these name (RE-425).
pub fn model_part_events(kind: FighterKind) -> alloc::collections::BTreeSet<(i32, i32)> {
    part_events(kind, op::SET_MODEL_PART_ID)
}

/// Every `SetTexturePartID` a playable fighter's scripts can reach, as
/// `(texturepart_id, texture id)`, from the battle motions and the demo
/// statuses' scripts (RE-426). The asset pipeline packs the textures these
/// name.
pub fn texture_part_events(kind: FighterKind) -> alloc::collections::BTreeSet<(i32, i32)> {
    part_events(kind, op::SET_TEXTURE_PART_ID)
}

fn part_events(kind: FighterKind, wanted: u32) -> alloc::collections::BTreeSet<(i32, i32)> {
    let mut out = alloc::collections::BTreeSet::new();
    let Some(table) = fighter_scripts(kind) else {
        return out;
    };
    let item_joint = combat_attrs(kind).map_or(-2, |a| i32::from(a.joint_itemlight_id));
    let mut todo: alloc::vec::Vec<u32> = table
        .motions
        .iter()
        .map(|m| m.script)
        .filter(|&s| s != NO_SCRIPT)
        .collect();
    // The demo statuses' scripts (`scsubsysdata*.c`) live in their own
    // word blob, marked with `DEMO_BIT`.
    if let Some(demo) = demo_scripts(kind) {
        todo.extend(
            demo.rows
                .iter()
                .filter(|&&s| s != NO_SCRIPT)
                .map(|&s| s | DEMO_BIT),
        );
    }
    let mut seen = alloc::collections::BTreeSet::new();
    while let Some(start) = todo.pop() {
        let mut pc = start;
        loop {
            if !seen.insert(pc) {
                break;
            }
            let (words, base) = if pc & DEMO_BIT != 0 {
                (demo_scripts(kind).map_or(&[][..], |d| d.words), DEMO_BIT)
            } else if pc & COMMON_BIT != 0 {
                (&COMMON_MOVESET.get()[..], COMMON_BIT)
            } else {
                (table.words, 0)
            };
            let Some(&w) = words.get((pc - base) as usize) else {
                break;
            };
            let opcode = w >> 26;
            let target = words.get((pc - base) as usize + 1).copied();
            match opcode {
                op::END | op::RETURN => break,
                op::GOTO => {
                    todo.extend(
                        target
                            .filter(|&t| t != NO_SCRIPT)
                            .map(|t| t | (pc & DEMO_BIT)),
                    );
                    break;
                }
                op::SUBROUTINE | op::SET_PARALLEL_SCRIPT => {
                    todo.extend(
                        target
                            .filter(|&t| t != NO_SCRIPT)
                            .map(|t| t | (pc & DEMO_BIT)),
                    );
                }
                op::SET_MODEL_PART_ID if wanted == op::SET_MODEL_PART_ID => {
                    let joint = sign((w >> 19) & 0x7F, 7);
                    let joint = if joint == -2 { item_joint } else { joint };
                    out.insert((joint, sign(w & 0x7_FFFF, 19)));
                }
                op::SET_TEXTURE_PART_ID if wanted == op::SET_TEXTURE_PART_ID => {
                    let (part, id) = texture_part_event(w);
                    out.insert((part as i32, i32::from(id)));
                }
                _ => {}
            }
            pc += command_words(opcode);
        }
    }
    out
}

/// A `MakeAttackColl` command's fields as `(attack id, joint id, hitbox)`,
/// before `ftParamGetJointID` and staling: the damage is the script's.
pub fn decode_attack_coll(w: [u32; 5]) -> (usize, i8, crate::attack::Hitbox) {
    let hitbox = crate::attack::Hitbox {
        damage: ((w[0] >> 5) & 0xFF) as i32,
        offset: Vec3::new(
            sign(w[1] & 0xFFFF, 16) as f32,
            sign(w[2] >> 16, 16) as f32,
            sign(w[2] & 0xFFFF, 16) as f32,
        ),
        radius: (w[1] >> 16) as f32 * 0.5,
        angle: sign(w[3] >> 22, 10),
        kb_scale: ((w[3] >> 12) & 0x3FF) as i32,
        kb_weight: ((w[3] >> 2) & 0x3FF) as i32,
        kb_base: ((w[4] >> 7) & 0x3FF) as i32,
        element: Element::from_raw(w[0] & 0xF),
        shield_damage: sign(w[4] >> 24, 8),
    };
    (
        ((w[0] >> 23) & 7) as usize,
        sign((w[0] >> 13) & 0x7F, 7) as i8,
        hitbox,
    )
}

/// Up to this many `MakeAttackColl` commands are read from one script.
pub const SCRIPT_ATTACK_COLLS_MAX: usize = 4;

/// A `MakeAttackColl` command's `is_hit_ground_air` bits as
/// `(is_hit_air, is_hit_ground)` (`ftmain.c:244-245`).
pub const fn attack_coll_reach(w3: u32) -> (bool, bool) {
    (w3 & 1 != 0, w3 & 2 != 0)
}

/// [`script_attack_colls`]' boxes: `(attack id, joint, hitbox,
/// (is_hit_air, is_hit_ground))`.
pub type ScriptAttackColls =
    [(usize, i8, crate::attack::Hitbox, (bool, bool)); SCRIPT_ATTACK_COLLS_MAX];

/// The `MakeAttackColl` commands the status's motion script makes, in
/// script order, by [`decode_attack_coll`], each with its
/// [`attack_coll_reach`]: the script is read once straight through, into
/// subroutines and gotos, to its `End` (loops run once). Only for scripts
/// whose boxes the port tests outside the attack-collision update, such as
/// the catch boxes.
pub fn script_attack_colls(kind: FighterKind, status: AnyStatus) -> (ScriptAttackColls, usize) {
    let mut out = [(0, 0, crate::attack::Hitbox::NONE, (false, false)); SCRIPT_ATTACK_COLLS_MAX];
    let mut n = 0;
    let (Some(desc), Some(table)) = (motion_desc(kind, status), fighter_scripts(kind)) else {
        return (out, n);
    };
    let mut pc = desc.script;
    let mut stack = [0u32; STACK_MAX];
    let mut depth = 0;
    for _ in 0..4096 {
        if pc == NO_SCRIPT {
            break;
        }
        let (words, base) = if pc & COMMON_BIT != 0 {
            (&COMMON_MOVESET.get()[..], COMMON_BIT)
        } else {
            (table.words, 0)
        };
        let at = (pc - base) as usize;
        let Some(&w) = words.get(at) else {
            break;
        };
        let opcode = w >> 26;
        let word = |i: usize| words.get(at + i).copied().unwrap_or(0);
        let next = pc + command_words(opcode);
        match opcode {
            op::END => break,
            op::MAKE_ATTACK_COLL | op::MAKE_ATTACK_COLL_SCALED => {
                if n < SCRIPT_ATTACK_COLLS_MAX {
                    let (id, joint, hitbox) =
                        decode_attack_coll([w, word(1), word(2), word(3), word(4)]);
                    out[n] = (id, joint, hitbox, attack_coll_reach(word(3)));
                    n += 1;
                }
            }
            op::SUBROUTINE if depth < STACK_MAX => {
                stack[depth] = next;
                depth += 1;
                pc = word(1);
                continue;
            }
            op::RETURN => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                pc = stack[depth];
                continue;
            }
            op::GOTO => {
                // A goto back into the script would read it again.
                if word(1) <= pc {
                    break;
                }
                pc = word(1);
                continue;
            }
            _ => {}
        }
        pc = next;
    }
    (out, n)
}

/// `nFTMotionEventMakeAttackColl`: a new slot, or a slot whose group
/// changes, starts a fresh hit record unless another live slot of the same
/// group already has one, which it copies.
fn make_attack_coll(f: &mut Fighter, w: [u32; 5], opcode: u32) {
    let id = ((w[0] >> 23) & 7) as usize;
    if id >= f.attack_colls.len() {
        return;
    }
    let group = ((w[0] >> 20) & 7) as u8;
    let current = f.attack_colls[id];
    if current.state == AttackState::Off || current.group != group {
        let shared = f
            .attack_colls
            .iter()
            .enumerate()
            .find(|(i, c)| *i != id && c.state != AttackState::Off && c.group == group)
            .map(|(_, c)| c.records);
        let coll = &mut f.attack_colls[id];
        coll.group = group;
        coll.state = AttackState::New;
        match shared {
            Some(records) => coll.records = records,
            None => coll.clear_records(),
        }
    }
    // `ftParamGetJointID`: `-2` is the light-item joint, which the common
    // item-swing scripts (sword, bat, fan, star rod) attack from.
    let joint = i32::from(crate::fteffect::joint_id(
        f.kind,
        sign((w[0] >> 13) & 0x7F, 7) as i8,
    ));
    let raw_damage = ((w[0] >> 5) & 0xFF) as i32;
    let (attack_id, count) = (f.motion.attack_id, f.motion.count);
    let damage = f.stale.staled_damage(raw_damage, attack_id, count);
    let coll = &mut f.attack_colls[id];
    coll.joint = joint.max(0) as u8;
    coll.damage = damage;
    coll.can_rebound = (w[0] >> 4) & 1 != 0;
    coll.element = Element::from_raw(w[0] & 0xF);
    coll.size = (w[1] >> 16) as f32 * 0.5;
    coll.offset = Vec3::new(
        sign(w[1] & 0xFFFF, 16) as f32,
        sign(w[2] >> 16, 16) as f32,
        sign(w[2] & 0xFFFF, 16) as f32,
    );
    coll.angle = sign(w[3] >> 22, 10);
    coll.kb_scale = ((w[3] >> 12) & 0x3FF) as i32;
    coll.kb_weight = ((w[3] >> 2) & 0x3FF) as i32;
    (coll.is_hit_air, coll.is_hit_ground) = attack_coll_reach(w[3]);
    coll.shield_damage = sign(w[4] >> 24, 8);
    coll.fgm_level = ((w[4] >> 21) & 7) as u8;
    coll.fgm_kind = ((w[4] >> 17) & 0xF) as u8;

    coll.kb_base = ((w[4] >> 7) & 0x3FF) as i32;
    coll.is_scale_pos = opcode == op::MAKE_ATTACK_COLL_SCALED;
    coll.motion_attack_id = attack_id;
    coll.motion_count = count;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::status::{self, Status, StatusTiming};

    fn fighter(kind: FighterKind) -> Fighter {
        let mut f = Fighter::new(kind, 0, 3);
        f.situation = crate::fighter::Situation::Ground;
        f
    }

    /// `nFTMotionEventSetAirJumpAdd` / `...Max` (`ftmain.c:400-418`) write
    /// `ga` themselves rather than call `mpCommonSetFighterAir`: from the
    /// ground, Add spends exactly one jump (0 -> 1), Max spends them all,
    /// and both zero TopN's depth.
    #[test]
    fn the_air_jump_events_count_from_the_ground_jump() {
        static ADD: [u32; 1] = [op::SET_AIR_JUMP_ADD << 26];
        static MAX: [u32; 1] = [op::SET_AIR_JUMP_MAX << 26];
        for (words, opcode) in [(&ADD, op::SET_AIR_JUMP_ADD), (&MAX, op::SET_AIR_JUMP_MAX)] {
            let mut f = fighter(FighterKind::Fox);
            f.physics.jumps_used = 0;
            f.pos.z = 8.0;
            execute(
                &mut f,
                Pass::All,
                0,
                words,
                0,
                0,
                words[0],
                opcode,
                0.0,
                1.0,
            );
            assert_eq!(f.situation, crate::fighter::Situation::Air);
            assert_eq!(f.pos.z, 0.0);
            let want = if opcode == op::SET_AIR_JUMP_ADD {
                1
            } else {
                f.attributes.jumps_max
            };
            assert_eq!(f.physics.jumps_used, want, "opcode {opcode}");
        }
    }

    fn live(f: &Fighter) -> usize {
        f.attack_colls
            .iter()
            .filter(|c| c.state != AttackState::Off)
            .count()
    }

    /// `ftdata.c:3354`: Link's entry is the one with both lead joints, so
    /// its clip leads with `TransN`, then `XRotN`; Mario's has `TransN`
    /// alone. Kirby's quick cliff escape has both too.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn link_entry_leads_with_transn_then_xrotn() {
        use crate::status::{LinkStatus, MarioStatus};
        let both = |k, s| leads_with_xrotn(k, s) && uses_transn(k, s);
        for s in [LinkStatus::AppearR, LinkStatus::AppearL] {
            assert!(both(FighterKind::Link, AnyStatus::Link(s)));
        }
        let mario = AnyStatus::Mario(MarioStatus::AppearR);
        assert!(uses_transn(FighterKind::Mario, mario));
        assert!(!leads_with_xrotn(FighterKind::Mario, mario));
        for s in [Status::CliffEscapeQuick1, Status::CliffEscapeQuick2] {
            assert!(both(FighterKind::Kirby, AnyStatus::Common(s)));
            assert!(both(FighterKind::Purin, AnyStatus::Common(s)));
            assert!(!both(FighterKind::Mario, AnyStatus::Common(s)));
        }
    }

    /// `dMarioMainMotion_Jab1`: `WaitAsync(2)`, two boxes, `Wait(2)`,
    /// `ClearAttackCollAll`.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn mario_jab_boxes_follow_the_script() {
        let mut f = fighter(FighterKind::Mario);
        status::set_status(&mut f, Status::Attack11, 0.0, StatusTiming::frames(18.0));
        let mut active = [false; 8];
        assert_eq!(live(&f), 0);
        for slot in active.iter_mut() {
            f.status.anim_frame += 1.0;
            advance(&mut f);
            *slot = live(&f) > 0;
        }
        assert_eq!(
            active,
            [false, true, true, false, false, false, false, false]
        );
    }

    /// `fp->pkind == nFTPlayerKindDemo`: the jab's `MakeAttackColl`s are
    /// read and skipped.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_demo_fighter_makes_no_attack_collision() {
        let mut f = fighter(FighterKind::Mario);
        f.is_demo = true;
        status::set_status(&mut f, Status::Attack11, 0.0, StatusTiming::frames(18.0));
        for _ in 0..8 {
            f.status.anim_frame += 1.0;
            advance(&mut f);
            assert_eq!(live(&f), 0);
        }
    }

    /// `fp->is_muted` skips `PlaySmashVoice` whole, its random draw too.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_muted_fighter_skips_the_smash_voice_draw() {
        let draws = |muted: bool| {
            let mut f = fighter(FighterKind::Mario);
            f.is_muted = muted;
            crate::rng::set_seed(1);
            status::set_status(&mut f, Status::AttackHi4, 0.0, StatusTiming::frames(40.0));
            for _ in 0..40 {
                f.status.anim_frame += 1.0;
                advance(&mut f);
            }
            crate::rng::seed()
        };
        assert_ne!(draws(false), 1);
        assert_eq!(draws(true), 1);
    }

    #[test]
    fn every_motion_script_runs_to_a_wait_or_an_end() {
        for kind in [
            FighterKind::Mario,
            FighterKind::Fox,
            FighterKind::Donkey,
            FighterKind::Samus,
            FighterKind::Luigi,
            FighterKind::Link,
            FighterKind::Yoshi,
            FighterKind::Captain,
            FighterKind::Kirby,
            FighterKind::Pikachu,
            FighterKind::Purin,
            FighterKind::Ness,
        ] {
            let table = fighter_scripts(kind).unwrap();
            for desc in table.motions {
                let mut f = fighter(kind);
                f.motion_script.threads[0] = ScriptThread {
                    pc: desc.script,
                    wait: 0.0,
                    ..ScriptThread::default()
                };
                for _ in 0..300 {
                    f.status.anim_frame += 1.0;
                    advance(&mut f);
                }
            }
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn roll_is_intangible_from_frame_4_to_20() {
        let mut f = fighter(FighterKind::Mario);
        status::set_status(&mut f, Status::EscapeF, 0.0, StatusTiming::unknown());
        let mut intangible = [false; 22];
        for (frame, slot) in intangible.iter_mut().enumerate() {
            if frame > 0 {
                f.status.anim_frame += 1.0;
                advance(&mut f);
            }
            *slot = f.hitstatus == HitStatus::Intangible;
        }
        assert!(!intangible[3] && intangible[4] && intangible[19] && !intangible[20]);
    }

    /// `(opcode, words)` a pass steps over, from the decomp's switch:
    /// `ftMotionEventAdvance` by `FTMotionEventDefault` (1),
    /// `FTMotionEventDouble`/`SetAttackOffset` (2), `MakeEffect` (4),
    /// `SetDamageCollPartID` (4) or `MakeAttack` (5).
    fn assert_skip_set(pass: Pass, is_events_forward: bool, want: &[(u32, u32)]) {
        for opcode in 0..=op::SET_AFTER_IMAGE {
            let expected = want.iter().find(|&&(o, _)| o == opcode);
            assert_eq!(
                skips(pass, opcode, is_events_forward),
                expected.is_some(),
                "{pass:?} (is_events_forward {is_events_forward}) opcode {opcode}"
            );
            if let Some(&(_, words)) = expected {
                assert_eq!(
                    command_words(opcode),
                    words,
                    "{pass:?} opcode {opcode} size"
                );
            }
        }
    }

    /// `ftMainUpdateMotionEventsAll` (`ftmain.c:735-738`): only
    /// `Effect`/`EffectItemHold`, by `FTMotionEventMakeEffect`, and only
    /// while `is_events_forward`.
    #[test]
    fn the_all_pass_skips_only_effects_inside_the_frame_passes() {
        assert_skip_set(Pass::All, false, &[]);
        assert_skip_set(Pass::All, true, &[(38, 4), (39, 4)]);
    }

    /// `ftMainUpdateMotionEventsForward` (`ftmain.c:793-838`), opcodes by
    /// `FTMotionEvent` index (`ftdef.h:929`). `SetFlag3` (24) and
    /// everything else go to `ftMainParseMotionEvent`.
    #[test]
    fn the_forward_pass_skips_the_decomp_set() {
        let want = [
            (3, 5),  // MakeAttackColl
            (4, 5),  // MakeAttackCollScaled
            (5, 1),  // ClearAttackCollID
            (6, 1),  // ClearAttackCollAll
            (7, 2),  // SetAttackCollOffset
            (8, 1),  // SetAttackCollDamage
            (9, 1),  // SetAttackCollSize
            (10, 1), // SetAttackCollSoundLevel
            (11, 1), // RefreshAttackCollID
            (14, 1), // PlayFGM
            (15, 1), // PlayLoopSFXStoreInfo
            (16, 1), // StopLoopSFX
            (17, 1), // PlayVoiceStoreInfo
            (18, 1), // PlayLoopVoiceStoreInfo
            (19, 1), // PlayFGMStoreInfo
            (20, 1), // PlaySmashVoice
            (21, 1), // SetFlag0
            (22, 1), // SetFlag1
            (23, 1), // SetFlag2
            (25, 1), // SetAirJumpAdd
            (26, 1), // SetAirJumpMax
            (38, 4), // Effect
            (39, 4), // EffectItemHold
            (44, 1), // SetColAnim
            (45, 1), // ResetColAnim
            (49, 1), // MakeRumble
            (50, 1), // StopRumble
            (51, 1), // SetAfterImage
        ];
        assert_skip_set(Pass::Forward, false, &want);
        assert_skip_set(Pass::Forward, true, &want);
    }

    /// `ftMainUpdateMotionEventsForwardEffect` (`ftmain.c:890-925`): the
    /// parser runs End, the waits, SetDamageThrown, the loop, subroutine,
    /// return, goto, pause and effect commands; the rest are stepped over.
    #[test]
    fn the_forward_effect_pass_skips_the_decomp_set() {
        let parsed = [0, 1, 2, 13, 32, 33, 34, 35, 36, 37, 38, 39];
        let want: Vec<(u32, u32)> = (0..=op::SET_AFTER_IMAGE)
            .filter(|o| !parsed.contains(o))
            .map(|o| {
                let words = match o {
                    3 | 4 => 5,       // FTMotionEventMakeAttack
                    7 | 12 | 46 => 2, // FTMotionEventDouble
                    31 => 4,          // FTMotionEventSetDamageCollPartID
                    _ => 1,           // FTMotionEventDefault
                };
                (o, words)
            })
            .collect();
        assert_skip_set(Pass::ForwardEffect, false, &want);
        assert_skip_set(Pass::ForwardEffect, true, &want);
    }

    /// `dLinkMainMotion_Jab1`: `SetSlopeContour`, `WaitAsync(5)`,
    /// `SetAfterImage(0, 0)`, ... A jab entered at frame 7 fast-forwards
    /// past the after-image event, which `ftMainUpdateMotionEventsForward`
    /// skips (`ftmain.c:817`): the trail stays off from `ftMainSetStatus`
    /// (`drawstatus = -1`, `ftmain.c:4538`). Entered at frame 0 and played
    /// to frame 7, the event runs.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_status_entered_part_way_skips_its_after_image_event() {
        let status = AnyStatus::Common(Status::Attack11);
        let start_pc = motion_desc(FighterKind::Link, status).unwrap().script;
        let mut played = fighter(FighterKind::Link);
        status::set_status(
            &mut played,
            Status::Attack11,
            0.0,
            StatusTiming::frames(30.0),
        );
        assert_eq!(played.afterimage.drawstatus, -1);
        for _ in 0..7 {
            played.status.anim_frame += 1.0;
            advance(&mut played);
        }
        assert_eq!(played.afterimage.drawstatus, 0);

        let mut forward = fighter(FighterKind::Link);
        status::set_status(
            &mut forward,
            Status::Attack11,
            7.0,
            StatusTiming::frames(30.0),
        );
        // The fast-forward got past the event (word 2 of the script).
        assert!(forward.motion_script.threads[0].pc > start_pc + 2);
        assert_eq!(forward.afterimage.drawstatus, -1);
    }
}
