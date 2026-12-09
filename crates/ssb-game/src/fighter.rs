//! Fighter identity and per-fighter state.
//!
//! The roster ordering is `enum FTKind` from `src/ft/ftdef.h`. Preserving the
//! exact ordinals matters: extracted asset tables are indexed by fighter kind,
//! so renumbering would silently mis-associate every character's data.

use ssb_engine::input::{ControllerState, N64Buttons};
use ssb_engine::math::{Vec2, Vec3};

use crate::collision::{self, Segment};
use crate::ground::{self, BodyColl, Standing};
use crate::physics::{PhysicsAttributes, PhysicsState, RootMotion};

/// Fighter identity, matching `FTKind` ordinals exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u8)]
pub enum FighterKind {
    // Playable roster, ordinals 0..=11.
    Mario = 0,
    Fox = 1,
    Donkey = 2,
    Samus = 3,
    Luigi = 4,
    Link = 5,
    Yoshi = 6,
    Captain = 7,
    Kirby = 8,
    Pikachu = 9,
    /// Jigglypuff. The original uses its Japanese name, Purin.
    Purin = 10,
    Ness = 11,

    /// Master Hand.
    Boss = 12,
    /// Metal Mario.
    MetalMario = 13,

    // The Fighting Polygon Team, ordinals 14..=25.
    PolyMario = 14,
    PolyFox = 15,
    PolyDonkey = 16,
    PolySamus = 17,
    PolyLuigi = 18,
    PolyLink = 19,
    PolyYoshi = 20,
    PolyCaptain = 21,
    PolyKirby = 22,
    PolyPikachu = 23,
    PolyPurin = 24,
    PolyNess = 25,

    /// Giant Donkey Kong.
    GiantDonkey = 26,
}

impl FighterKind {
    /// The playable `FTKind` with this ordinal, for a generated table
    /// ([`crate::d_arrays`]); an entry outside the roster fails the build.
    pub(crate) const fn playable_ordinal(ordinal: i32) -> FighterKind {
        assert!(ordinal >= 0 && ordinal < 12, "not a playable FTKind");
        FighterKind::PLAYABLE[ordinal as usize]
    }

    /// `FTKind` from an original stage or team table.
    pub fn from_ordinal(value: u8) -> Option<Self> {
        if value < 12 {
            return Self::PLAYABLE.get(value as usize).copied();
        }
        use FighterKind::*;
        [
            Boss,
            MetalMario,
            PolyMario,
            PolyFox,
            PolyDonkey,
            PolySamus,
            PolyLuigi,
            PolyLink,
            PolyYoshi,
            PolyCaptain,
            PolyKirby,
            PolyPikachu,
            PolyPurin,
            PolyNess,
            GiantDonkey,
        ]
        .get(value as usize - 12)
        .copied()
    }
    /// The 12 selectable characters, in select-screen order.
    pub const PLAYABLE: &'static [FighterKind] = &[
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
    ];

    /// Characters locked until unlocked through 1P mode.
    pub const UNLOCKABLE: &'static [FighterKind] = &[
        FighterKind::Luigi,
        FighterKind::Captain,
        FighterKind::Ness,
        FighterKind::Purin,
    ];

    pub fn is_playable(self) -> bool {
        (self as u8) <= (FighterKind::Ness as u8)
    }

    pub fn is_polygon(self) -> bool {
        (FighterKind::PolyMario as u8..=FighterKind::PolyNess as u8).contains(&(self as u8))
    }

    /// The character a polygon fighter is modelled on, if any.
    ///
    /// The polygon team reuses the base characters' movesets, so their logic
    /// dispatches through the original.
    pub fn polygon_base(self) -> Option<FighterKind> {
        if !self.is_polygon() {
            return None;
        }
        FighterKind::PLAYABLE
            .get((self as u8 - FighterKind::PolyMario as u8) as usize)
            .copied()
    }

    /// The fighter whose special statuses this kind runs
    /// (`dFTMainSpecialStatusDescs`): Metal Mario and Polygon Mario run
    /// Mario's, Giant Donkey Kong Donkey Kong's, each Polygon its model's.
    /// The source's per-character branches of the common statuses list the
    /// same groups (`case nFTKindMario: case nFTKindMMario: case
    /// nFTKindNMario:`); where a branch leaves a variant out, the call site
    /// says so.
    pub fn character(self) -> FighterKind {
        match self {
            FighterKind::MetalMario => FighterKind::Mario,
            FighterKind::GiantDonkey => FighterKind::Donkey,
            k => k.polygon_base().unwrap_or(k),
        }
    }

    /// `FTAttributes::is_have_specialn` and its five siblings, and
    /// `is_have_catch`: every fighter but the Polygons (`2xx_N*Main.c`).
    pub fn has_specials(self) -> bool {
        !self.is_polygon()
    }

    pub fn name(self) -> &'static str {
        match self {
            FighterKind::Mario => "Mario",
            FighterKind::Fox => "Fox",
            FighterKind::Donkey => "Donkey Kong",
            FighterKind::Samus => "Samus",
            FighterKind::Luigi => "Luigi",
            FighterKind::Link => "Link",
            FighterKind::Yoshi => "Yoshi",
            FighterKind::Captain => "Captain Falcon",
            FighterKind::Kirby => "Kirby",
            FighterKind::Pikachu => "Pikachu",
            FighterKind::Purin => "Jigglypuff",
            FighterKind::Ness => "Ness",
            FighterKind::Boss => "Master Hand",
            FighterKind::MetalMario => "Metal Mario",
            FighterKind::GiantDonkey => "Giant Donkey Kong",
            FighterKind::PolyMario => "Polygon Mario",
            FighterKind::PolyFox => "Polygon Fox",
            FighterKind::PolyDonkey => "Polygon Donkey Kong",
            FighterKind::PolySamus => "Polygon Samus",
            FighterKind::PolyLuigi => "Polygon Luigi",
            FighterKind::PolyLink => "Polygon Link",
            FighterKind::PolyYoshi => "Polygon Yoshi",
            FighterKind::PolyCaptain => "Polygon Captain Falcon",
            FighterKind::PolyKirby => "Polygon Kirby",
            FighterKind::PolyPikachu => "Polygon Pikachu",
            FighterKind::PolyPurin => "Polygon Jigglypuff",
            FighterKind::PolyNess => "Polygon Ness",
        }
    }
}

/// Which way a fighter faces. Stored as a float multiplier because the
/// original uses `lr` as a direct sign on X velocities and offsets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Facing {
    Left,
    #[default]
    Right,
}

impl Facing {
    /// `desc.lr = (desc.pos.x >= 0.0F) ? -1 : +1`: a fighter starting at
    /// `x` faces the stage's centre (`sc1PTrainingModeFuncStart`; also the
    /// 1P game, bonus, demo and How to Play starts). VS faces the nearest
    /// opponent instead (`scVSBattleGetStartPlayerLR`).
    pub fn at_spawn_x(x: f32) -> Facing {
        if x >= 0.0 {
            Facing::Left
        } else {
            Facing::Right
        }
    }

    pub fn sign(self) -> f32 {
        match self {
            Facing::Left => -1.0,
            Facing::Right => 1.0,
        }
    }

    pub fn flipped(self) -> Facing {
        match self {
            Facing::Left => Facing::Right,
            Facing::Right => Facing::Left,
        }
    }
}

/// A sampled fighter joint in match coordinates. The three columns carry the
/// joint's rotation and scale; `origin` is its world position. The runtime
/// builds this from the current skeleton, while gameplay remains pack-free.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JointTransform {
    pub axes: [Vec3; 3],
    pub origin: Vec3,
}

impl JointTransform {
    pub fn point(self, offset: Vec3) -> Vec3 {
        self.origin + self.axes[0] * offset.x + self.axes[1] * offset.y + self.axes[2] * offset.z
    }
}

pub const FIGHTER_JOINTS: usize = 40;

/// [`Fighter::joint_parents`]' "no parent".
pub const NO_JOINT: u8 = u8::MAX;

/// Every joint under TopN until the runtime supplies the skeleton's tree.
const DEFAULT_JOINT_PARENTS: [u8; FIGHTER_JOINTS] = {
    let mut parents = [0; FIGHTER_JOINTS];
    parents[0] = NO_JOINT;
    parents
};

/// `FTCOMMON_DAMAGE_SMASH_DI_*` (US).
pub const SMASH_DI_RANGE_MIN: i32 = 53;
pub const SMASH_DI_BUFFER_TICS_MAX: u8 = 4;
pub const SMASH_DI_RANGE_MUL: f32 = 2.1;

/// The percent `ftParamUpdateDamage` never lets a fighter exceed.
pub const DAMAGE_PERCENT_MAX: i32 = 999;

/// Whether a fighter is standing on something.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Situation {
    Ground,
    #[default]
    Air,
}

/// One sample of the sword trail (`FTAfterImage`): the blade's origin,
/// truncated to `s16`, and its direction.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct AfterImageDesc {
    pub translate: [i16; 3],
    pub vec: Vec3,
}

/// `FTStruct::afterimage` (`FTAfterImageInfo`): `nFTMotionEventSetAfterImage`
/// turns it on; every status change without `FTSTATUS_PRESERVE_AFTERIMAGE`
/// (none sets it) turns it off; `ftMainProcParams` samples three
/// descriptors round-robin while it is on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AfterImage {
    pub is_itemswing: bool,
    /// `-1` off; counts samples up to 3.
    pub drawstatus: i8,
    pub desc_id: u8,
    pub desc: [AfterImageDesc; 3],
}

impl Default for AfterImage {
    fn default() -> Self {
        Self {
            is_itemswing: false,
            drawstatus: -1,
            desc_id: 0,
            desc: [AfterImageDesc::default(); 3],
        }
    }
}

/// `dFTDisplayMainShufflePositions[electric][i]`: the hit shake's model
/// offset, non-electric then electric.
pub fn shuffle_position(electric: bool, i: usize) -> Vec2 {
    let [x, y] = crate::d_arrays::FT_DISPLAY_MAIN_SHUFFLE_POSITIONS[usize::from(electric)][i];
    Vec2::new(x, y)
}

/// `FTCOMMON_DAMAGE_SHUFFLE_MUL`.
const SHUFFLE_MUL: f32 = 1.3;

/// `FTStruct::shuffle_*`: the model shake a hit starts with its hitlag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Shuffle {
    /// `shuffle_tics`.
    pub tics: u16,
    /// `shuffle_frame_index`.
    pub frame_index: u8,
    /// `shuffle_index_max`.
    pub index_max: u8,
    /// `is_shuffle_electric`.
    pub is_electric: bool,
}

impl Shuffle {
    /// `ftParamSetDamageShuffle` (ftparam.c:234).
    pub fn set(
        &mut self,
        is_electric: bool,
        damage: i32,
        status: crate::status::AnyStatus,
        hitlag_mul: f32,
    ) {
        let lag = i32::from(crate::combat::hitlag_frames(damage, status, hitlag_mul));
        self.tics = (lag as f32 * SHUFFLE_MUL) as i32 as u16;
        self.frame_index = 0;
        self.is_electric = is_electric;
        self.index_max =
            crate::d_arrays::FT_PARAM_SHUFFLE_FRAME_INDEX_MAX[usize::from(is_electric)];
    }

    /// ftmain.c:1478.
    pub fn tick(&mut self) {
        if self.tics != 0 {
            self.tics -= 1;
            self.frame_index += 1;
            if self.frame_index == self.index_max {
                self.frame_index = 0;
            }
        }
    }

    /// The world `(x, y)` translation the display pushes before the
    /// fighter's joints (ftdisplaymain.c:1205), or `None` with no shake.
    pub fn offset(&self) -> Option<Vec2> {
        (self.tics != 0).then(|| shuffle_position(self.is_electric, usize::from(self.frame_index)))
    }
}

/// Per-fighter runtime state.
///
/// A pared-down `FTStruct`. The original is ~0x18 KB per fighter and carries
/// every subsystem's working data; this grows as subsystems are ported.
#[derive(Debug, Clone, PartialEq)]
pub struct Fighter {
    pub kind: FighterKind,
    /// Player slot, 0..=3.
    pub port: u8,
    /// `FTStruct::team` ([`crate::team`]): the port unless a team battle or
    /// Training sets it.
    pub team: u8,
    pub pos: Vec3,
    pub facing: Facing,
    pub situation: Situation,
    pub physics: PhysicsState,
    pub attributes: PhysicsAttributes,
    /// Damage percentage. The original stores this as an integer.
    pub damage: u16,
    /// `SCBattlePlayer.combo_damage_foe` / `combo_count_foe`.
    pub combo_damage_foe: u32,
    pub combo_count_foe: u32,
    /// `FTStruct::is_hitstun`: raised with a damage status
    /// (`ftcommondamage.c:154`, `:641`), dropped by `ftMainSetStatus` and by
    /// the damage statuses' `proc_interrupt` once their hitstun runs out.
    /// While it is down, `ftMainProcUpdateInterrupt` ends the foe combo.
    pub is_hitstun: bool,
    pub stocks: i8,
    /// Frames of hitlag remaining; the fighter is frozen while nonzero.
    pub hitlag: u16,
    /// Frames of hitstun remaining.
    pub hitstun: u16,
    /// Frames of hit-invincibility remaining — `ftParamSetTimedHitStatusInvincible`,
    /// set after a rebirth. A hit landing while this is nonzero is a no-op
    /// (`crate::attack`'s `apply_hit_from`/`apply_shield_hit` both check it).
    pub invincible_frames: u16,
    /// Source display gate (`FTStruct::is_invisible`). This is intentionally
    /// distinct from invincibility: `ftShadowProcDisplay` hides only the
    /// former.
    pub is_invisible: bool,
    pub interface: crate::player_interface::FighterInterface,
    /// Source shadow-specific display gate (`FTStruct::is_shadow_hide`).
    /// Common lifecycle transitions maintain it; capture/other visual systems
    /// can also set it without acquiring renderer knowledge.
    pub is_shadow_hidden: bool,
    /// The battle entry's spawn point and end facing (`crate::appear`).
    pub entry: crate::appear::Entry,
    pub input: ControllerState,
    pub prev_input: ControllerState,
    /// Collision offsets — `MPObjectColl`.
    pub coll: BodyColl,
    /// `FTAttributes.cliffcatch_coll`: facing-scaled hand reach.
    pub cliff_reach: ssb_engine::math::Vec2,
    pub map_contacts: crate::map::Contacts,
    pub map_contacts_prev: crate::map::Contacts,
    /// Each other fighter's held `(floor line, facing)`, supplied by the
    /// match before ticking: `mpCommonRunFighterSpecialCollisions` skips a
    /// cliff another fighter holds facing the same way.
    pub occupied_cliffs: [Option<(u16, Facing)>; 3],
    /// The floor being stood on, or `None` while airborne.
    pub floor: Option<Standing>,
    /// A drop-through platform being fallen past — `ignore_line_id`.
    pub ignore_line: Option<u16>,
    /// How long the statuses that end on their own animation last. Read from
    /// the animation files rather than `FTAttributes`, so it travels beside
    /// `attributes` rather than inside it.
    pub anim: crate::status::AnimLengths,
    /// Which status the fighter is in, and its working state.
    pub status: crate::status::StatusState,
    /// The derived stick state the status machine reads — tap counters and
    /// all. Kept beside `input` rather than inside it because `ControllerState`
    /// is the raw pad and this is what `ftMainProcUpdateInterrupt` makes of it.
    pub stick: crate::status::StickState,
    /// Shield health/decay/release-lag state — `crate::status::GuardState`.
    pub guard: crate::status::GuardState,
    pub items: crate::item::FighterItems,
    pub item_throw: crate::item_throw::ThrowState,
    pub item_use: crate::item_use::State,
    /// Ledge-hang working state — `crate::status::CliffState`.
    pub cliff: crate::status::CliffState,
    /// Frames before this fighter can grab a ledge again —
    /// `FTStruct::cliffcatch_wait`, set after letting go or falling from one.
    pub cliffcatch_wait: u16,
    /// Jab-combo follow-up window — `crate::status::Attack1State`.
    pub attack1: crate::status::Attack1State,
    /// Shared "helpless fall" working state, used by `Status::FallSpecial`
    /// — `crate::status::FallSpecialState`.
    pub fall_special: crate::status::FallSpecialState,
    /// Per-use flags from Mario's Super Jump Punch motion script.
    pub mario_special_hi: crate::status::MarioSpecialHiState,
    /// Per-use flags from Mario's Tornado motion script.
    pub mario_special_lw: crate::status::MarioSpecialLwState,
    /// Per-use flags from Mario's Fireball motion script.
    pub mario_special_n: crate::status::MarioSpecialNState,
    /// One-shot Blaster motion-event state.
    pub fox_special_n: crate::status::FoxSpecialNState,
    /// Fire Fox startup, charge, and travel counters.
    pub fox_special_hi: crate::status::FoxSpecialHiState,
    pub fox_special_lw: crate::status::FoxSpecialLwState,
    pub donkey_special_n: crate::status::DonkeySpecialNState,
    pub donkey_special_lw: crate::status::DonkeySpecialLwState,
    /// Charge level, recoil and special-move flags — `crate::samus`.
    pub samus: crate::samus::SamusState,
    /// Boomerang ownership, Spin Attack weapon and rapid-jab state —
    /// `crate::link`.
    pub link: crate::link::LinkState,
    /// Egg Throw and aerial-jump state — `crate::yoshi`.
    pub yoshi: crate::yoshi::YoshiState,
    /// Falcon Punch, Kick and Dive state.
    pub captain: crate::captain::CaptainState,
    /// Kirby's copy, rapid jab, Stone and Inhale state — `crate::kirby`.
    pub kirby: crate::kirby::KirbyState,
    pub pikachu: crate::pikachu::PikachuState,
    pub purin: crate::purin::PurinState,
    pub ness: crate::ness::NessState,
    /// Master Hand's passive and status variables ([`crate::boss`]).
    pub boss: crate::boss::BossState,
    /// This fighter's side of an Inhale — `crate::capture_kirby`.
    pub kirby_capture: crate::capture_kirby::CaptureKirbyState,
    pub thrown: crate::thrown::ThrownState,
    /// This fighter's side of an Egg Lay — `crate::capture_yoshi`.
    pub egg: crate::capture_yoshi::CaptureYoshiState,
    /// `FTStruct::knockback_resist_status`: knockback a hit loses before it
    /// applies. `set_any_status` clears it; Yoshi's aerial jump sets it.
    pub knockback_resist: f32,
    /// `FTStruct::is_special_interrupt`: whether a returning Boomerang may
    /// put this fighter into its catch status. `set_any_status` clears it;
    /// Wait, the slow walks, Squat, KneeBend, the jumps, the falls and Link's
    /// empty-handed Boomerang statuses set it again.
    pub is_special_interrupt: bool,
    /// Grab, capture and throw link to another fighter — `crate::grab`.
    pub grab: crate::grab::GrabState,
    /// `motion_attack_id` / `motion_count` ([`crate::stale`]).
    pub motion: crate::stale::MotionId,
    pub stats: crate::spgame::live::Stats,
    /// This player's `stale_info` queue ([`crate::stale`]).
    pub stale: crate::stale::StaleQueue,
    /// `FTStruct::handicap`, an index into `dFTCommonDataHandicapTable`.
    pub handicap: u8,
    /// `FTStruct::costume` ([`crate::costume`]); display only.
    pub costume: u8,
    /// `FTStruct::shade` (`ftManagerMakeFighter`: `desc->shade`): 0, or
    /// the 1-based `FTAttributes::shade_color` entry the fighter is fogged
    /// with ([`crate::shade`]); display only.
    pub shade: u8,
    /// One weapon creation requested by this fighter's current status. The
    /// match-owned weapon pool consumes it after fighter callbacks finish.
    pub weapon_spawn: Option<crate::weapon::WeaponSpawn>,
    /// The parent `coll_data` (`p_translate`, `map_coll`) at the moment
    /// [`Self::queue_weapon_spawn`] queued [`Self::weapon_spawn`]: the
    /// fighter's own state when the original's maker runs, before this
    /// frame's physics moves it (`WEAPON_FLAG_COLLPROJECT`).
    pub weapon_spawn_parent: crate::weapon::SpawnParent,
    /// How the host re-places [`Self::weapon_spawn`] from the pose its
    /// maker's process reads ([`crate::spawn_pose`]); `None` once placed.
    pub weapon_spawn_pose: Option<crate::spawn_pose::SpawnPose>,
    /// Inside `ftMainProcPhysicsMap` up to `proc_slope`: a status set here
    /// runs the old `proc_accessory` there ([`crate::spawn_pose::on_set`]).
    pub physics_pass: bool,
    /// Inside [`Self::physics_pass`] before the move (`proc_physics`,
    /// `ftmain.c:1763`): TopN is still where the frame's physics found it.
    /// The velocity add (`ftmain.c:1792`) ends it.
    pub physics_before_move: bool,
    /// A status set before the move (`proc_update`, `proc_interrupt`,
    /// `proc_physics`) ran the old `proc_accessory`
    /// ([`crate::spawn_pose::on_set`]): [`Self::weapon_spawn_parent`] is
    /// the parent at that make, for a
    /// [`crate::weapon::WeaponKind::made_in_accessory`] weapon too.
    pub weapon_spawn_parent_noted: bool,
    /// Current posed joints, indexed as `FTStruct::joints` (four runtime
    /// joints precede the packed model nodes).
    pub joint_transforms: [Option<JointTransform>; FIGHTER_JOINTS],
    /// `damage_coll_size`: the hurtboxes' extent, set once on the spawn
    /// pose ([`crate::computer::behave::damage_detect_size`]). `None` until then.
    pub damage_coll_size: Option<ssb_engine::math::Vec2>,
    /// `fp->joints[4]->rotate.vec.f.x` as the skeleton held it when
    /// [`Self::joint_transforms`] were posed: the raw Euler value, unwrapped,
    /// that `ftCommonDownBounceCheckUpOrDown` reads. `None` without a
    /// skeleton.
    pub joint4_rotate_x: Option<f32>,
    /// `FTParts::transform_update_mode == 1` per joint (bit `j` is
    /// `fp->joints[j]`): the parts a collision query has read since their
    /// last reset. `gmCollisionGetFighterPartsWorldPosition` and its kin
    /// mark the joint and every ancestor; `ftMainPlayAnim` clears all,
    /// `ftParamsUpdateFighterPartsTransformAll` one. The display draws a
    /// marked part from its collision local (RE-509). A `Cell` because the
    /// queries read the fighter by shared reference.
    pub queried_joints: core::cell::Cell<u64>,
    /// `FTParts::unk_dobjtrans_0x5` per joint (bit `j` is
    /// `fp->joints[j]`): `func_ovl2_800EDBA4` built the part's world
    /// matrix (`mtx_translate`) since the last reset. It marks the chain
    /// as [`Self::queried_joints`] does; `ftMainPlayAnim` clears every
    /// part's, `ftParamsUpdateFighterPartsTransformAll(joint)` the joint's
    /// and its descendants' (RE-512).
    pub world_joints: core::cell::Cell<u64>,
    /// Each joint's parent joint (`DObj::parent`), [`NO_JOINT`] for TopN
    /// and joints absent from the model. Set by the runtime from the
    /// skeleton; without one every joint hangs from TopN.
    pub joint_parents: [u8; FIGHTER_JOINTS],
    /// `FTStruct::is_use_animlocks`, which the runtime copies from the
    /// figatree it installed: the collision queries' flagged path.
    pub is_use_animlocks: bool,
    /// `FTStruct::slope_contour` (`FTSLOPECONTOUR_FLAG_*`), set by the
    /// motion scripts and cleared by a status change.
    pub slope_contour: u8,
    /// `FTStruct::afterimage`: the sword trail's sampling state.
    pub afterimage: AfterImage,
    /// `FTStruct::is_effect_attach`: a maker gave one of its effect
    /// structs this fighter (`ep->fighter_gobj`). `ftMainSetStatus` stops
    /// them unless the switch preserves effects
    /// ([`crate::fteffect::on_set_status`]).
    pub is_effect_attach: bool,
    /// Whether `efManagerMakeEffectForce` had a struct for this fighter as
    /// its current process (`ftMainProcUpdateInterrupt` or
    /// `ftMainProcPhysicsMap`) started: the match loop's snapshot of the
    /// effect pool ([`crate::effect::HitEffectSink::effect_room`]), which
    /// the queued makers cannot ask the same frame. Read by the egg's
    /// `ftCommonYoshiEggMakeEffect` ([`crate::capture_yoshi::update_egg`]);
    /// `true` where no match loop runs the fighter.
    pub effect_room: bool,
    /// `proc_lagstart == ftParamProcPauseEffect` and `proc_lagend ==
    /// ftParamProcResumeEffect`: the status holds its attached effects
    /// through hitlag. Every status change clears both.
    pub lag_pauses_effects: bool,
    /// `FTStruct::is_item_show`: `nFTMotionEventHideItem`, back to TRUE on
    /// every status change; a held item draws only while it is set
    /// (`itDisplayCheckItemVisible`).
    pub is_item_show: bool,
    /// `ftCommonCatchPullProcCatch` calls `proc_slope` in the catch
    /// search; the match loop, which holds the map, runs it after the
    /// search ([`Fighter::run_pending_slope_contour`]).
    pub slope_pending: bool,
    /// TopN's `rotate.x`: the `FULL` slope tilt `proc_slope` sets
    /// (`syUtilsArcTan2(floor_angle) * lr`); a motion event and every
    /// status change put it back to 0.
    pub topn_rotate_x: f32,
    /// TopN's `rotate.z`: the floor's roll Kirby's Stone and the grounded
    /// Falcon Kick write (`-syUtilsArcTan2(floor_angle.x, floor_angle.y)`);
    /// every status change puts it back to 0 (`ftMainSetStatus`).
    pub topn_rotate_z: f32,
    /// The writes a status makes to the model's joint 4 and to TransN,
    /// which the runtime puts on the skeleton's poses
    /// ([`crate::model_pitch`]).
    pub pose_writes: crate::model_pitch::PoseWrites,
    /// TopN's collision local as the first query since its last reset
    /// built it (`transform_update_mode = 1` keeps that matrix): a query
    /// before the map step leaves `proc_slope` walking from the position
    /// TopN had then.
    pub topn_query_local: core::cell::Cell<Option<crate::slope_contour::PartMtx>>,
    /// The running motion scripts and their flags ([`crate::motion`]).
    pub motion_script: crate::motion::MotionState,
    /// `FTStruct::attack_colls`, made by the motion scripts.
    pub attack_colls: [crate::combat::AttackColl; 4],
    /// `FTStruct::hitstatus` (`ftParamSetHitStatusAll`).
    pub hitstatus: crate::combat::HitStatus,
    /// `FTStruct::damage_colls`' live state ([`crate::hurtbox`]).
    pub damage_colls: crate::hurtbox::DamageColls,
    /// `FTStruct::intangible_tics`.
    pub intangible_frames: u16,
    /// `FTStruct::star_invincible_tics`; `star_hitstatus` is invincible
    /// while it runs (`ftParamSetStarHitStatusInvincible`).
    pub star_invincible_frames: u16,
    /// `FTStruct::damage_heal`: percent still to heal, one per frame.
    pub damage_heal: i32,
    /// `FTStruct::knockback_resist_passive`.
    pub knockback_resist_passive: f32,
    /// `FTStruct::damage_knockback_stack`: the knockback of the last damage
    /// status, which a hit during its hitlag must beat by 30 to replace it.
    pub damage_knockback_stack: f32,
    /// `FTStruct::is_knockback_paused`: in the hitlag of a damage hit.
    pub is_knockback_paused: bool,
    /// This frame's hit bookkeeping ([`crate::combat::FrameHits`]).
    pub hits: crate::combat::FrameHits,
    /// `attr->jostle_width` and `attr->jostle_x`: the body's half-width and
    /// its forward offset for [`jostle`].
    pub jostle_width: f32,
    pub jostle_x: f32,
    /// `attr->attack1_followup_frames`: the jab window
    /// `ftCommonAttack11SetStatus` opens (`ftcommonattack1.c:147`). The scene
    /// loader copies it from the pack's `FighterDesc`; without a pack it is
    /// `FTCOMMON_ATTACK1_FOLLOWUP_FRAMES_DEFAULT`.
    pub attack1_followup_frames: f32,
    /// The sign of TopN's yaw, which `ftMainSetStatus` sets from `lr`
    /// (`rotate.y = lr * 90°`). A status that turns the fighter partway
    /// (a roll) keeps moving the way the model faces until the next status
    /// (`ftPhysicsApplyGroundVelTransN`'s `lr * rotate.y < 0` case).
    pub topn_lr: f32,
    /// Taps and releases gathered while in hitlag
    /// (`ftMainProcUpdateInterrupt` ORs them together until it ends).
    pub tap_carry: N64Buttons,
    pub release_carry: N64Buttons,
    /// `FTStruct::tics_since_last_z`: frames since Z was tapped (teching).
    pub tics_since_last_z: u32,
    /// `FTStruct::damage_mul`: 0.5 while knocked down.
    pub damage_mul: f32,
    /// The status an electric hit enters after `DamageE1`/`E2`
    /// (`status_vars.common.damage.status_id`).
    pub damage_e_status: Option<crate::status::AnyStatus>,
    /// Knockdown, clank and roll counters ([`crate::reaction`]).
    pub reaction: crate::reaction::ReactionState,
    /// `proc_lagupdate == ftCommonDamageCommonProcLagUpdate`: set by a
    /// damage status, cleared by the next status.
    pub is_smash_di: bool,
    /// The hit shake (`shuffle_*`): set with hitlag, drawn as an offset.
    pub shuffle: Shuffle,
    /// This tick's runtime-sampled TransN motion. It is data, not a renderer
    /// handle, so host gameplay tests can provide it directly and `ssb-game`
    /// remains runtime-independent.
    pub root_motion: RootMotion,
    /// Current authored TransN translation, sampled by the animation runtime.
    pub transn: Vec3,
    pub cliff_air_mask: u32,
    /// Stage hazard timers, wind and captor state ([`crate::hazard`]).
    pub hazard: crate::hazard::HazardState,
    /// Mushroom Kingdom's pipes ([`crate::dokan`]).
    pub dokan: crate::dokan::DokanState,
    /// Blast-zone deaths and the rebirth halo ([`crate::dead`]).
    pub dead: crate::dead::DeadState,
    /// `FTStruct::colanim`: the colour the fighter is fogged towards and
    /// its light ([`crate::colanim`]).
    pub colanim: crate::colanim::ColAnim,
    /// `ifScreenFlashSetColAnimID` from a strong hit
    /// (`ftCommonDamageCheckMakeScreenFlash`), for the match's screen flash
    /// ([`crate::ko::KoEffects::observe`]).
    pub screen_flash: Option<crate::colanim::ColAnimId>,
    /// `FTStruct::damage_player`: the player whose attack hit this fighter
    /// last, credited with a KO. `None` for -1 and for
    /// `GMCOMMON_PLAYERS_MAX` (the stage, or the fighter's own weapon).
    pub damage_player: Option<u8>,
    /// `FTStruct::damage_player_num`: the attacker
    /// `ftCommonDamageInitDamageVars` credits; `None` for the source's 0
    /// (the stage, the fighter's own weapon, scripted releases).
    pub damage_player_num: Option<u8>,
    /// `FTStruct::attack_count`: hits this fighter's attacks dealt
    /// (`ftCommonDamageInitDamageVars` on the victim).
    pub attack_count: u16,
    /// `FTStruct::attack_knockback`: the knockback of the last of them.
    pub attack_knockback: f32,
    /// Credits for `attack_count`/`attack_knockback` this fighter's damage
    /// statuses owe their attackers, as (port, knockback), applied by
    /// [`crate::combat::flush_attack_credits`].
    pub(crate) attack_credits: [Option<(u8, f32)>; 4],
    /// `FTStruct::damage_joint_id`: the struck hurtbox's `joint_id`
    /// (`hitlog->damage_coll->joint_id`), 0 after a stage hit; set only by
    /// the hit that wins a frame (`ftMainProcessHitCollisionStatsMain`).
    /// The boss defeat zoom centres on it (`sc1PGameBossSetCameraZoom`).
    pub damage_joint_id: u8,
    /// Effects queued for the match to make ([`crate::fteffect`]).
    pub effects: crate::fteffect::EffectQueue,
    /// `effect_joint_array_id`: which of `effect_joint_ids` the next
    /// flame, spark or shock uses.
    pub effect_joint_array_id: u8,
    /// `FTStruct::modelpart_status` ([`crate::modelpart`], RE-425).
    pub model_parts: crate::modelpart::ModelParts,
    /// `p_sfx`, `p_voice` and `p_loop_sfx` ([`crate::fighter_sound`]).
    pub sound: crate::fighter_sound::FighterSound,
    /// `FTStruct::public_knockback`: the knockback the crowd reacts to
    /// ([`crate::public`]).
    pub public_knockback: f32,
    /// `fp->pkind == nFTPlayerKindDemo`: a select, results or movie
    /// fighter ([`crate::demo_fighter`]). Its motion scripts make no
    /// attack collisions, set no attack damage and make no quake.
    pub is_demo: bool,
    /// `FTStruct::is_muted`: the motion scripts' sounds are read and
    /// dropped (all but `StopLoopSFX`). Only `mnCharactersMakeFighter` sets
    /// it.
    pub is_muted: bool,
    /// `fp->pkind == nFTPlayerKindMan`: a pad's fighter, the only kind
    /// `ftParamMakeRumble` rumbles. The match sets it where it makes the
    /// fighter ([`crate::rumble`]).
    pub is_man: bool,
    /// The fighter's calls into the Rumble Pak queues, which the match
    /// applies in order ([`crate::rumble::Cmds`]).
    pub rumble: crate::rumble::Cmds,
}

impl Fighter {
    pub fn new(kind: FighterKind, port: u8, stocks: i8) -> Self {
        Fighter {
            kind,
            port,
            team: port,
            pos: Vec3::ZERO,
            facing: Facing::Right,
            situation: Situation::Air,
            physics: PhysicsState::default(),
            attributes: PhysicsAttributes::default(),
            damage: 0,
            combo_damage_foe: 0,
            combo_count_foe: 0,
            is_hitstun: false,
            stocks,
            hitlag: 0,
            hitstun: 0,
            invincible_frames: 0,
            is_invisible: false,
            interface: crate::player_interface::FighterInterface::default(),
            is_shadow_hidden: false,
            entry: crate::appear::Entry::default(),
            input: ControllerState::default(),
            prev_input: ControllerState::default(),
            coll: BodyColl::default(),
            cliff_reach: ssb_engine::math::Vec2::ZERO,
            map_contacts: crate::map::Contacts::default(),
            map_contacts_prev: crate::map::Contacts::default(),
            occupied_cliffs: [None; 3],
            floor: None,
            ignore_line: None,
            anim: crate::status::AnimLengths::default(),
            status: crate::status::StatusState::default(),
            stick: crate::status::StickState::new(),
            guard: crate::status::GuardState::default(),
            items: crate::item::FighterItems::default(),
            item_throw: crate::item_throw::ThrowState::default(),
            item_use: crate::item_use::State::default(),
            cliff: crate::status::CliffState::default(),
            cliffcatch_wait: 0,
            attack1: crate::status::Attack1State::default(),
            fall_special: crate::status::FallSpecialState::default(),
            mario_special_hi: crate::status::MarioSpecialHiState::default(),
            mario_special_lw: crate::status::MarioSpecialLwState::default(),
            mario_special_n: crate::status::MarioSpecialNState::default(),
            fox_special_n: crate::status::FoxSpecialNState::default(),
            fox_special_hi: crate::status::FoxSpecialHiState::default(),
            fox_special_lw: crate::status::FoxSpecialLwState::default(),
            donkey_special_n: crate::status::DonkeySpecialNState::default(),
            donkey_special_lw: crate::status::DonkeySpecialLwState::default(),
            samus: crate::samus::SamusState::default(),
            link: crate::link::LinkState::default(),
            yoshi: crate::yoshi::YoshiState::default(),
            captain: crate::captain::CaptainState::default(),
            kirby: crate::kirby::KirbyState::default(),
            pikachu: crate::pikachu::PikachuState::default(),
            purin: crate::purin::PurinState::default(),
            ness: crate::ness::NessState::default(),
            boss: crate::boss::BossState::default(),
            kirby_capture: crate::capture_kirby::CaptureKirbyState::default(),
            thrown: crate::thrown::ThrownState::default(),
            egg: crate::capture_yoshi::CaptureYoshiState::default(),
            knockback_resist: 0.0,
            is_special_interrupt: false,
            grab: crate::grab::GrabState::default(),
            motion: crate::stale::MotionId::default(),
            stats: crate::spgame::live::Stats::default(),
            stale: crate::stale::StaleQueue::default(),
            handicap: crate::stale::HANDICAP_DEFAULT,
            costume: 0,
            shade: 0,
            weapon_spawn: None,
            weapon_spawn_parent: crate::weapon::SpawnParent::default(),
            weapon_spawn_pose: None,
            physics_pass: false,
            physics_before_move: false,
            weapon_spawn_parent_noted: false,
            joint_transforms: [None; FIGHTER_JOINTS],
            damage_coll_size: None,
            joint4_rotate_x: None,
            queried_joints: core::cell::Cell::new(0),
            world_joints: core::cell::Cell::new(0),
            joint_parents: DEFAULT_JOINT_PARENTS,
            is_use_animlocks: false,
            slope_contour: 0,
            afterimage: AfterImage::default(),
            is_effect_attach: false,
            effect_room: true,
            lag_pauses_effects: false,
            is_item_show: true,
            slope_pending: false,
            topn_rotate_x: 0.0,
            topn_rotate_z: 0.0,
            pose_writes: crate::model_pitch::PoseWrites::NONE,
            topn_query_local: core::cell::Cell::new(None),
            root_motion: RootMotion::default(),
            transn: Vec3::ZERO,
            cliff_air_mask: match kind {
                FighterKind::Mario
                | FighterKind::Luigi
                | FighterKind::Samus
                | FighterKind::Ness => 2,
                _ => 0,
            },
            motion_script: crate::motion::MotionState::default(),
            attack_colls: [crate::combat::AttackColl::default(); 4],
            hitstatus: crate::combat::HitStatus::Normal,
            damage_colls: crate::hurtbox::DamageColls::default(),
            intangible_frames: 0,
            star_invincible_frames: 0,
            damage_heal: 0,
            // `ftManagerInitFighter`: Metal Mario resists 30 knockback
            // and Giant Donkey Kong 48, whatever their status.
            knockback_resist_passive: match kind {
                FighterKind::MetalMario => 30.0,
                FighterKind::GiantDonkey => 48.0,
                _ => 0.0,
            },
            damage_knockback_stack: 0.0,
            sound: crate::fighter_sound::FighterSound::default(),
            public_knockback: 0.0,
            is_demo: false,
            is_muted: false,
            is_man: false,
            rumble: crate::rumble::Cmds::default(),

            is_knockback_paused: false,
            hits: crate::combat::FrameHits::default(),
            jostle_width: 0.0,
            jostle_x: 0.0,
            attack1_followup_frames: crate::status::ATTACK1_FOLLOWUP_FRAMES_DEFAULT,
            topn_lr: 1.0,
            tap_carry: N64Buttons(0),
            release_carry: N64Buttons(0),
            // `ftManagerInitFighter` (`ftmanager.c:459`), at entry and rebirth.
            tics_since_last_z: 0,
            damage_mul: 1.0,
            damage_e_status: None,
            reaction: crate::reaction::ReactionState::default(),
            is_smash_di: false,
            shuffle: Shuffle::default(),
            hazard: crate::hazard::HazardState::default(),
            dokan: crate::dokan::DokanState::default(),
            dead: crate::dead::DeadState::default(),
            colanim: crate::colanim::ColAnim::default(),
            screen_flash: None,
            damage_player: None,
            damage_player_num: None,
            attack_count: 0,
            attack_knockback: 0.0,
            attack_credits: [None; 4],
            damage_joint_id: 0,
            effects: crate::fteffect::EffectQueue::default(),
            effect_joint_array_id: 0,
            model_parts: crate::modelpart::ModelParts::new(kind),
        }
    }

    pub fn is_grounded(&self) -> bool {
        self.situation == Situation::Ground
    }

    /// `ftParamUpdateDamage` @ 0x800EA248: adds to the percent, which the
    /// original caps at 999.
    pub fn add_damage(&mut self, damage: i32) {
        self.stats
            .emit(crate::spgame::live::Event::Damage(damage.max(0) as u32));
        let total = i32::from(self.damage) + damage.max(0);
        self.damage = total.min(DAMAGE_PERCENT_MAX) as u16;
    }

    /// `ftParamUpdatePlayerBattleStats`: every accepted hit from another
    /// player counts, including a zero-damage hit. World/self hits do not.
    pub fn record_combo_damage(&mut self, player: Option<u8>, damage: i32) {
        if player.is_some_and(|p| p < 4 && p != self.port) {
            self.stats.emit(crate::spgame::live::Event::Credit {
                player: player.unwrap(),
                damage: damage.max(0) as u32,
            });
            self.combo_damage_foe += damage.max(0) as u32;
            self.combo_count_foe += 1;
        }
    }

    /// Whether the fighter is frozen by hitlag.
    ///
    /// Hitlag freezes *both* fighters in an exchange for the same number of
    /// frames, which is what gives Smash's hits their weight. A frozen fighter
    /// still reads input (for directional influence) but does not move.
    pub fn is_in_hitlag(&self) -> bool {
        self.hitlag > 0
    }

    /// Advances the per-frame timers. Returns whether hitlag ended this frame.
    ///
    /// Hitstun only counts down here; the damage velocity is independent of
    /// it and decays in [`crate::physics::update_damage_velocity`], so a
    /// strong hit keeps carrying the fighter after hitstun ends, as in
    /// `ftMainProcPhysicsMap`.
    pub fn tick_timers(&mut self) -> bool {
        let mut lag_ended = false;
        if self.hitlag > 0 {
            self.hitlag -= 1;
            if self.hitlag == 0 {
                self.is_knockback_paused = false;
                lag_ended = true;
                // `proc_lagend`, which walks the effects only while one is
                // attached.
                if self.lag_pauses_effects && self.is_effect_attach {
                    self.effects
                        .push(crate::fteffect::FighterEffect::Pause(false));
                }
            }
        }
        // `intangible_tics`/`invincible_tics` run down in hitlag too. When
        // the last one runs out, `ftMainProcUpdateInterrupt` ends a running
        // `NoDamage` flicker after the frame's colour animation update
        // ([`crate::colanim::run_update_interrupt`]).
        if self.intangible_frames > 0 {
            self.intangible_frames -= 1;
            if self.intangible_frames == 0 {
                self.colanim.is_nodamage_expired = true;
            }
        }
        if self.invincible_frames > 0 {
            self.invincible_frames -= 1;
            if self.invincible_frames == 0 && self.intangible_frames == 0 {
                self.colanim.is_nodamage_expired = true;
            }
        }
        // The Star's timer and the heal follow. Their colour animations
        // (`colanim_id` 0x4A and 9) end in the same deferred check. The
        // Star's warning frame only restores the stage music
        // (`ftParamTryUpdateItemMusic`).
        if self.star_invincible_frames > 0 {
            self.star_invincible_frames -= 1;
            if self.star_invincible_frames == 0 {
                self.colanim.is_star_expired = true;
            } else if self.star_invincible_frames == crate::music::ITSTAR_WARN_BEGIN_FRAME {
                crate::music::request_update();
            }
        }
        if self.damage_heal != 0 {
            self.damage_heal -= 1;
            if self.damage != 0 {
                self.damage -= 1;
                crate::sound::play_fgm(crate::sound::id::nSYAudioFGMPlayerHeal);
            }

            if self.damage == 0 {
                self.damage_heal = 0;
            }
            if self.damage_heal == 0 {
                self.colanim.is_heal_expired = true;
            }
        }
        // ftmain.c:1478, every frame, hitlag or not.
        self.shuffle.tick();
        if self.hitlag > 0 {
            return false;
        }
        if self.hitstun > 0 {
            self.hitstun -= 1;
            // `ftCommonDamageDecHitStunSetPublic`: the damage statuses hand
            // the hit's crowd knockback over when hitstun ends.
            if self.hitstun == 0 {
                if let crate::status::AnyStatus::Common(s) = self.status.status {
                    if crate::reaction::is_damage_common(s) || crate::reaction::is_damage_air(s) {
                        self.public_knockback = self.reaction.public_knockback;
                    }
                }
            }
        }
        lag_ended
    }

    /// Applies this frame's velocity to position, respecting hitlag.
    pub fn integrate(&mut self) {
        if self.is_in_hitlag() {
            return;
        }
        self.pos = crate::physics::integrated_position(self.pos, &self.physics, self.is_grounded());
    }

    /// `if (fp->ga == nMPKineticsGround) mpCommonSetFighterAir(fp)`: the
    /// guarded form most setters and every `...SwitchStatusAir` use. Leaving
    /// the ground spends the ground jump ([`Fighter::set_fighter_air`]); a
    /// fighter already airborne is untouched.
    pub fn become_airborne(&mut self) {
        if self.situation == Situation::Air {
            return;
        }
        self.set_fighter_air();
    }

    /// `mpCommonSetFighterAir` @ `mpcommon.c:894`, unconditional: `ga`
    /// turns to air, `vel_air.z` and TopN's depth return to 0 (RE-511: a
    /// jostled Captain Falcon jumps from z 60 to z 0), and the ground jump
    /// counts as spent (`jumps_used = 1`) however the fighter left the ground
    /// and even when it was already airborne (RE-524: Fox dropping through a
    /// platform has one aerial jump, not two; a ledge catch or a capture
    /// gives an airborne fighter its aerial jump back).
    pub fn set_fighter_air(&mut self) {
        self.set_ga_air();
        self.physics.vel_air.z = 0.0;
        self.pos.z = 0.0;
        self.physics.jumps_used = 1;
    }

    /// `fp->ga = nMPKineticsAir` alone, with no jump or depth write: the
    /// `SetAirJump*` motion events (which set the jump count themselves),
    /// `ftKirbySpecialHiProcMap` and `ftCommonYoshiEggProcMap` leaving an
    /// edge. `vel_air` already holds the last ground step
    /// (`ftPhysicsSetGroundVelTransferAir`); the port also stops
    /// `vel_ground` on the way up (the port's long-standing convention).
    pub fn set_ga_air(&mut self) {
        if self.situation == Situation::Air {
            return;
        }
        self.situation = Situation::Air;
        self.physics.vel_ground = Vec3::ZERO;
    }

    /// Lands (`mpCommonSetFighterGround` @ `mpcommon.c:882`): `vel_air`
    /// keeps the landing frame's step until the next ground transfer.
    ///
    /// The air-to-ground velocity transfer is guarded on actually being
    /// airborne, mirroring [`Fighter::become_airborne`]. Without the guard a
    /// caller that has already entered a grounded status — which does the
    /// transfer itself — would run it a second time against an already-zeroed
    /// `vel_air` and silently delete the fighter's horizontal momentum. That
    /// is not a crash; it is a fighter that lands from a running jump and
    /// stops dead, which reads as a physics problem rather than an ordering
    /// one.
    pub fn land(&mut self, floor_y: f32) {
        if self.situation == Situation::Air {
            self.physics.vel_ground.x = self.physics.vel_air.x;
            self.physics.is_fastfall = false;
        }
        self.situation = Situation::Ground;
        self.pos.y = floor_y;
        self.physics.jumps_used = 0;
        // Every port caller lands out of a landing sweep, where the original
        // runs `mpProcessSetLandingFloor` + `mpCommonSetFighterLandingParams`
        // (`mpcommon.c:534-535`, `:801-802`) before the status's own
        // `proc_map` calls `mpCommonSetFighterGround`.
        self.landing_params();
    }

    /// `mpCommonSetFighterLandingParams` @ `mpcommon.c:422`, run on a
    /// landing ([`Fighter::land`], `mpcommon.c:535` and `:802`) and on a
    /// ledge catch (`:570`). A fighter launched hard who lands or grabs near
    /// a side of the stage makes the crowd gasp; then the per-`fkind`
    /// passive counters restart. Captain Falcon's `falcon_punch_unk` (read
    /// nowhere) is not modelled; Kirby's copy counters are not touched
    /// (`ftKirbySpecialNInitPassiveVars` owns them).
    pub(crate) fn landing_params(&mut self) {
        if self.public_knockback != 0.0 {
            if self.public_knockback >= 100.0 {
                if let Some(b) = self.dead.bounds {
                    if self.pos.x < b.map.left + 450.0 || self.pos.x > b.map.right - 450.0 {
                        crate::public::play_cliff_react(self.port, self.public_knockback);
                    }
                }
            }
            self.public_knockback = 0.0;
        }
        // The `switch (fp->fkind)`; Samus's `return` and the others' `break`
        // both end the function.
        match self.kind.character() {
            // Mario, Metal Mario, Polygon Mario, Luigi, Polygon Luigi.
            FighterKind::Mario | FighterKind::Luigi => {
                self.mario_special_lw.rise_exhausted = false;
            }
            FighterKind::Samus => self.samus.charge_recoil = 0,
            FighterKind::Purin => self.purin.pound_count = 0,
            _ => {}
        }
    }

    /// `ftManagerInitFighter`'s floor projection over static segments only
    /// (a stage without moving groups; see [`Self::init_floor_map`]).
    /// Returns whether a floor was found.
    pub fn init_floor<I>(&mut self, floors: I) -> bool
    where
        I: IntoIterator<Item = (u16, Segment)>,
    {
        let below =
            collision::project_floor(floors, ssb_engine::math::Vec2::new(self.pos.x, self.pos.y));
        self.init_floor_below(below.map(|b| {
            (
                Standing {
                    line: b.line,
                    flags: b.flags,
                    normal: b.normal,
                },
                b.dist,
            )
        }))
    }

    /// `ftManagerInitFighter`'s floor projection on the map as it stands
    /// (`mpCollisionCheckProjectFloor`): a moving group's lines are tested
    /// where the group is, so a spawn over Yoshi's Island's cloud finds the
    /// cloud. Returns whether a floor was found.
    pub fn init_floor_map<I, F>(&mut self, surfaces: &F) -> bool
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        let below = crate::map::project_floor_below(surfaces, self.pos);
        self.init_floor_below(below)
    }

    /// `ftManagerInitFighter` (ftmanager.c:541-571): a fighter made over a
    /// floor less than 300 units below stands on it from the start;
    /// otherwise it starts airborne with one jump spent. Master Hand always
    /// starts airborne.
    fn init_floor_below(&mut self, below: Option<(Standing, f32)>) -> bool {
        match below {
            Some((standing, dist)) if dist > -300.0 && self.kind != FighterKind::Boss => {
                self.situation = Situation::Ground;
                self.pos.y += dist;
                self.floor = Some(standing);
            }
            _ => {
                self.situation = Situation::Air;
                self.physics.jumps_used = 1;
            }
        }
        below.is_some()
    }

    /// Places the fighter on the stage beneath it, as a match start does.
    ///
    /// A spawn point sits a little above its surface (RE-030), so a fighter
    /// put there is airborne by a few units. Returns whether there was
    /// anything below to stand on.
    pub fn place_on_stage<I>(&mut self, floors: I) -> bool
    where
        I: IntoIterator<Item = (u16, Segment)>,
    {
        match ground::settle(&self.coll, self.pos, floors) {
            Some((pos, floor, _)) => {
                self.pos = pos;
                self.floor = Some(floor);
                self.situation = Situation::Ground;
                self.physics = PhysicsState::default();
                true
            }
            None => false,
        }
    }

    /// Feeds one frame of controller input in — `ftMainProcUpdateInterrupt`.
    ///
    /// Call before [`Fighter::tick`]. This is separate because the derived
    /// stick state has to be advanced exactly once per frame whether or not
    /// the fighter is frozen: the original updates it before the hitlag check,
    /// which is how a frozen fighter can still buffer a direction.
    ///
    /// A human player's R trigger is also A + Z (`ftMainProcUpdateInterrupt`,
    /// `ftmain.c`: `if (button_hold & R_TRIG) button_hold |= (A_BUTTON |
    /// Z_TRIG)`), which is how R shields and grabs. The expanded hold is what
    /// taps and releases are derived from, so `prev_input` carries it too.
    pub fn set_input(&mut self, input: ControllerState, jump_tapped: bool, jump_released: bool) {
        let mut input = input;
        // `pl->stick_range` is clamped to ±`I_CONTROLLER_RANGE_MAX`; every
        // status reads the clamped value (a jumpsquat's force too).
        let max = crate::status::STICK_MAX;
        input.stick_x = (i32::from(input.stick_x)).clamp(-max, max) as i8;
        input.stick_y = (i32::from(input.stick_y)).clamp(-max, max) as i8;
        // `LBBACKUP_ERROR_HALFSTICKRANGE` (ftmain.c:1315): the clamped range
        // halved, truncated toward zero as the s8 store does.
        if crate::backup::error_flags() & crate::backup::ERROR_HALF_STICK_RANGE != 0 {
            input.stick_x = (f32::from(input.stick_x) * 0.5) as i8;
            input.stick_y = (f32::from(input.stick_y) * 0.5) as i8;
        }
        if input.buttons.contains(ssb_engine::input::N64Buttons::R) {
            input.buttons.0 |= ssb_engine::input::N64Buttons::A | ssb_engine::input::N64Buttons::Z;
        }
        let (carry_tap, carry_release) = if self.hitlag != 0 {
            (self.button_tap(), self.button_release())
        } else {
            (N64Buttons(0), N64Buttons(0))
        };
        self.tap_carry = carry_tap;
        self.release_carry = carry_release;
        self.prev_input = self.input;
        self.input = input;
        self.stick
            .step(input.stick_x, input.stick_y, jump_tapped, jump_released);
        // `tics_since_last_z`.
        if self.tics_since_last_z < crate::status::ZTRIGLAST_TICS_MAX {
            self.tics_since_last_z += 1;
        }
        if self.button_tap().contains(N64Buttons::Z) {
            self.tics_since_last_z = 0;
        }
    }

    /// `input.pl.button_tap`: buttons pressed this frame, plus any pressed
    /// during the hitlag that ends this frame.
    pub fn button_tap(&self) -> N64Buttons {
        N64Buttons(self.tap_carry.0 | (self.input.buttons.0 & !self.prev_input.buttons.0))
    }

    /// `input.pl.button_release`, with the same hitlag buffering.
    pub fn button_release(&self) -> N64Buttons {
        N64Buttons(self.release_carry.0 | (self.prev_input.buttons.0 & !self.input.buttons.0))
    }

    /// `button_tap = button_release = 0` (`ftMainProcParams` on a hit).
    pub fn clear_taps(&mut self) {
        self.tap_carry = N64Buttons(0);
        self.release_carry = N64Buttons(0);
        self.prev_input.buttons = self.input.buttons;
    }

    /// Supplies the TransN displacement sampled by the outer animation
    /// runtime for the frame about to run. A caller that has no skeleton (host
    /// tests, for example) may leave this at its default zero motion.
    pub fn set_root_motion(&mut self, motion: RootMotion) {
        self.root_motion = motion;
    }

    /// World position of a motion collision offset. Host-only callers with
    /// no skeleton use TopN's turn/facing transform for joint 0 and the previous
    /// root-offset fallback for non-root joints. Joint 0 takes the
    /// `lbCommonSin` axes `gmCollisionTransformMatrixAll` builds.
    pub fn joint_world(&self, joint: u8, offset: Vec3) -> Vec3 {
        if let Some(transform) = self.joint_transforms.get(joint as usize).copied().flatten() {
            transform.point(offset)
        } else if joint == 0 {
            let axes = crate::item_throw::collision_axes(self);
            self.pos + axes[0] * offset.x + axes[1] * offset.y + axes[2] * offset.z
        } else {
            self.pos + Vec3::new(offset.x * self.facing.sign(), offset.y, offset.z)
        }
    }

    /// [`Self::joint_world`] through `gmCollisionGetFighterPartsWorldPosition`:
    /// the query also marks the joint's chain ([`Self::mark_joint_query`]).
    /// Only the original's query sites use this; drawing and HUD reads use
    /// [`Self::joint_world`].
    pub fn joint_query(&self, joint: u8, offset: Vec3) -> Vec3 {
        self.mark_joint_query(joint);
        self.joint_world(joint, offset)
    }

    /// `transform_update_mode = 1` on `joint` and every ancestor up to TopN
    /// (`gmCollisionGetFighterPartsWorldPosition`, `func_ovl2_800EDBA4`).
    pub fn mark_joint_query(&self, joint: u8) {
        let mut mask = self.queried_joints.get();
        let mut j = joint;
        // A parent always has a lower index; the bound guards a bad table.
        for _ in 0..FIGHTER_JOINTS {
            if usize::from(j) >= FIGHTER_JOINTS {
                break;
            }
            mask |= 1 << j;
            j = self.joint_parents[usize::from(j)];
        }
        if mask & 1 != 0 && self.queried_joints.get() & 1 == 0 {
            self.topn_query_local
                .set(Some(crate::slope_contour::topn_local(self)));
        }
        self.queried_joints.set(mask);
    }

    /// `func_ovl2_800EDBA4`: the world matrix of `joint` and of every
    /// ancestor without one, each part's collision local built first where
    /// its mode is 0. Marks the chain queried
    /// ([`Self::mark_joint_query`]) and world-built
    /// ([`Self::world_joints`]).
    pub fn mark_joint_world(&self, joint: u8) {
        self.mark_joint_query(joint);
        let mut mask = self.world_joints.get();
        let mut j = joint;
        for _ in 0..FIGHTER_JOINTS {
            if usize::from(j) >= FIGHTER_JOINTS || mask & 1 << j != 0 {
                break;
            }
            mask |= 1 << j;
            j = self.joint_parents[usize::from(j)];
        }
        self.world_joints.set(mask);
    }

    /// `func_ovl2_800EDBA4(TopN)`, then TopN's world matrix
    /// (`mtx_translate`, its collision local). `func_ovl0_800C994C`, the
    /// matrix kind of an effect whose root DObj hangs from TopN
    /// (`dobj->user_data.p`), runs it at the effect's display, so TopN stays
    /// marked until the fighter's next `ftMainPlayAnim` (RE-512);
    /// `func_ovl2_800EE018` runs it before inverting the matrix.
    pub fn topn_world_matrix(&self) -> crate::slope_contour::PartMtx {
        self.mark_joint_world(0);
        self.topn_query_local
            .get()
            .unwrap_or_else(|| crate::slope_contour::topn_local(self))
    }

    /// `func_ovl0_800C9A38` on a non-root part outside a flagged motion:
    /// `gmCollisionTransformMatrixAll` on the part itself leaves its mode,
    /// `func_ovl2_800EDBA4` marks the parent's chain.
    pub fn mark_joint_query_parent(&self, joint: u8) {
        match self.joint_parents.get(usize::from(joint)) {
            Some(&parent) if !self.is_use_animlocks && parent != NO_JOINT => {
                self.mark_joint_query(parent);
            }
            _ => self.mark_joint_query(joint),
        }
    }

    /// `ftParamsUpdateFighterPartsTransform(TopN)` in `ftMainPlayAnim`:
    /// every part back to mode 0.
    pub fn clear_joint_queries(&self) {
        self.queried_joints.set(0);
        self.world_joints.set(0);
        self.topn_query_local.set(None);
    }

    /// `ftParamsUpdateFighterPartsTransformAll(joint)`: only `joint`'s own
    /// mode is reset; the word after it (`unk_dobjtrans_word`) of `joint`
    /// and every descendant.
    pub fn clear_joint_query(&self, joint: u8) {
        if usize::from(joint) < FIGHTER_JOINTS {
            self.queried_joints
                .set(self.queried_joints.get() & !(1 << joint));
            let mut world = self.world_joints.get();
            for j in 0..FIGHTER_JOINTS as u8 {
                if self.joint_descends_from(j, joint) {
                    world &= !(1 << j);
                }
            }
            self.world_joints.set(world);
            if joint == 0 {
                self.topn_query_local.set(None);
            }
        }
    }

    /// `joint` is `ancestor` or hangs below it (`DObj::parent` chain).
    fn joint_descends_from(&self, joint: u8, ancestor: u8) -> bool {
        let mut j = joint;
        // A parent always has a lower index; the bound guards a bad table.
        for _ in 0..FIGHTER_JOINTS {
            if j == ancestor {
                return true;
            }
            if usize::from(j) >= FIGHTER_JOINTS {
                return false;
            }
            j = self.joint_parents[usize::from(j)];
        }
        false
    }

    /// Takes the one weapon creation emitted by this fighter's motion script.
    /// The request is one-shot until a later animation event queues another.
    pub fn take_weapon_spawn(&mut self) -> Option<crate::weapon::WeaponSpawn> {
        self.weapon_spawn_pose = None;
        self.weapon_spawn.take()
    }

    /// Queues `spawn` as [`Self::weapon_spawn`], noting the fighter's
    /// `coll_data` as its maker sees it.
    pub fn queue_weapon_spawn(&mut self, spawn: crate::weapon::WeaponSpawn) {
        self.weapon_spawn = Some(spawn);
        self.weapon_spawn_pose = None;
        self.weapon_spawn_parent_noted = false;
        self.weapon_spawn_parent = crate::weapon::SpawnParent {
            pos: self.pos,
            coll: self.coll,
        };
    }

    /// [`Self::queue_weapon_spawn`] for a maker that reads a joint: `spawn`
    /// is placed from `pose` (the host re-places it from the pose the
    /// maker's process reads, [`crate::spawn_pose`]), falling back to the
    /// queued position when the joint has no sample. An `Update` maker
    /// queries now (its marks are this process's); an `Accessory` one is
    /// queued ahead of its process and queries there.
    pub fn queue_weapon_spawn_posed(
        &mut self,
        mut spawn: crate::weapon::WeaponSpawn,
        mut pose: crate::spawn_pose::SpawnPose,
    ) {
        pose.entry = self.status.entry;
        if pose.phase == crate::spawn_pose::SpawnPhase::Update {
            if let Some(p) = pose.point(self, spawn.position, true) {
                spawn.position = p;
            }
        }
        self.queue_weapon_spawn(spawn);
        self.weapon_spawn_pose = Some(pose);
    }

    /// [`Self::take_weapon_spawn`] with the parent `coll_data` its
    /// `mpCommonRunWeaponCollisionDefault` starts from: the one noted at the
    /// queue for a maker in `proc_update` or `proc_physics`, the current
    /// one for a maker in `proc_accessory`, which runs after this frame's
    /// physics and map ([`crate::weapon::WeaponKind::made_in_accessory`]),
    /// unless a set before the move ran that accessory
    /// ([`Self::weapon_spawn_parent_noted`]).
    /// Call it after the fighter's physics and map.
    pub fn take_weapon_spawn_with_parent(
        &mut self,
    ) -> Option<(crate::weapon::WeaponSpawn, crate::weapon::SpawnParent)> {
        let spawn = self.weapon_spawn.take()?;
        self.weapon_spawn_pose = None;
        let parent = if spawn.kind.made_in_accessory() && !self.weapon_spawn_parent_noted {
            crate::weapon::SpawnParent {
                pos: self.pos,
                coll: self.coll,
            }
        } else {
            self.weapon_spawn_parent
        };
        Some((spawn, parent))
    }

    /// Advances one tick against a stage.
    ///
    /// The order is the original's, and it is the order the four per-status
    /// callbacks run in: timers, then the status's own update and interrupt
    /// (which may replace the status outright), then the physics of whatever
    /// status is now current, then the move is handed to [`ground`] to be
    /// tested against the stage. Velocity is never applied to position
    /// directly here — [`ground::move_air`] owns that, because it is the only
    /// thing that can subdivide the movement.
    ///
    /// `floors` is called more than once per tick and must yield every floor
    /// segment worth testing. Passing a closure rather than an iterator is what
    /// keeps this allocation-free on the PSP.
    pub fn tick<I, F>(&mut self, floors: F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = (u16, Segment)>,
    {
        self.tick_map(|| floors().into_iter().map(crate::map::floor_surface));
    }

    /// Full map input, shared by host matches and the PSP runtime.
    pub fn tick_map<I, F>(&mut self, surfaces: F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        self.tick_interrupt(&surfaces);
        self.tick_physics_map(&surfaces);
    }

    /// `ftMainProcUpdateInterrupt` (process priority 5). A match runs this
    /// for every fighter, then the stage processes, then
    /// [`Self::tick_physics_map`] for every fighter (priority 4): stage
    /// controllers read fighters between the two.
    pub fn tick_interrupt<I, F>(&mut self, surfaces: &F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        crate::appear::tick_effect_clock(self);
        if !self.interface.control_disable {
            self.status.total_tics = self.status.total_tics.wrapping_add(1);
        }
        self.tick_timers();
        self.resolve_cliff_release(surfaces);
        // The previous frame's push is spent; the stage sets a new one.
        self.hazard.vel_push = Vec3::ZERO;
        // `is_events_forward = TRUE`, before `ftMainPlayAnimEventsAll`: the
        // status scripts' effects wait for the end of the physics pass.
        self.motion_script.is_events_forward = true;
        if self.is_in_hitlag() {
            // `ftMainRunUpdateColAnim` runs in hitlag too.
            crate::colanim::run_update_interrupt(self);
            // So does the effect process of an effect no `proc_lagstart`
            // pauses.
            crate::kirby_copy::tick_punch_effect(self);
            // Unless `proc_lagstart` (`ftParamProcPauseEffect`) holds it.
            crate::link::tick_spin_effect(self);
            crate::captain::tick_effects(self);
            crate::kirby::tick_cutter_effects(self);
            crate::status::tick_fox_reflector_effect(self);
            crate::purin::tick_sing_effect(self);
            crate::grab::tick_grapple_glow(self);
            crate::ness::tick_magnet_effect(self);
            crate::ness::tick_pk_wave_effect(self);
            crate::capture_yoshi::tick_egg_effect(self);
            // The charging shot is a weapon: only its own hitlag stops it.
            crate::samus::tick_charge_spin(self);
            crate::kirby_copy::tick_charge_spin(self);
            return;
        }

        if self.interface.tag_wait > 1 && !self.interface.control_disable {
            self.interface.tag_wait -= 1;
        }
        // `proc_update` + `proc_interrupt` can move between ground and air
        // (a jumpsquat ending, a platform drop), so the
        // situation is re-read afterwards rather than captured before.
        crate::status::update(self);
        // Master Hand's `proc_update` and `proc_interrupt` read the map.
        crate::boss::update(self, surfaces);
        crate::dokan::run_pending(self, surfaces);
        self.resolve_cliff_release(surfaces);
        // `ftMainProcUpdateInterrupt`, after proc_update/proc_interrupt,
        // outside hitlag (`ftmain.c:1507`). Hit searches later in the frame
        // start a new combo.
        if !self.is_hitstun {
            self.combo_damage_foe = 0;
            self.combo_count_foe = 0;
        }
    }

    /// `ftMainProcPhysicsMap` (process priority 4), after the stage, ending
    /// with the motion scripts' effects
    /// (`ftMainUpdateMotionEventsForwardEffect`, [`crate::motion::end_physics`]).
    pub fn tick_physics_map<I, F>(&mut self, surfaces: &F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        self.tick_physics_map_before_accessory(surfaces);
        crate::item_use::accessory(self);
    }

    /// The map pass without the leg fit: a host caller with no skeleton.
    /// A runtime with one runs [`Self::tick_physics_map_before_slope`],
    /// samples the pose the map step left, runs [`Self::slope_contour`]
    /// with the parts' locals, puts the fit on the skeleton, samples
    /// again, then [`Self::finish_physics_map`] and `item_use::accessory`.
    pub fn tick_physics_map_before_accessory<I, F>(&mut self, surfaces: &F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        self.tick_physics_map_before_slope(surfaces);
        self.slope_contour(surfaces, None);
        self.finish_physics_map();
    }

    /// `ftMainProcPhysicsMap` up to `proc_slope`: physics, the stage
    /// collision and the status it may set.
    pub fn tick_physics_map_before_slope<I, F>(&mut self, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        self.tick_physics_map_procs(surfaces);
    }

    /// `ftMainProcPhysicsMap` after `proc_slope`:
    /// `ftParamsUpdateFighterPartsTransformAll(TopN)`, then the motion
    /// scripts' effects.
    pub fn finish_physics_map(&mut self) {
        self.physics_pass = false;
        self.physics_before_move = false;
        self.clear_joint_query(0);
        crate::motion::end_physics(self);
    }

    /// The `proc_slope` call a status set queued ([`Fighter::slope_pending`]).
    pub fn run_pending_slope_contour<I, F>(
        &mut self,
        surfaces: &F,
        parts: Option<&crate::slope_contour::PartLocals>,
    ) -> [Option<crate::slope_contour::LegFit>; 2]
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        if core::mem::take(&mut self.slope_pending) {
            self.slope_contour(surfaces, parts)
        } else {
            [None; 2]
        }
    }

    /// Whether [`Self::slope_contour`] would read its `parts` now: a foot
    /// flagged, and past the checks it makes before reading any. A caller
    /// can skip composing the parts otherwise.
    pub fn slope_contour_reads_parts(&self) -> bool {
        use crate::slope_contour as sc;
        self.slope_contour & (sc::FLAG_RFOOT | sc::FLAG_LFOOT) != 0
            && self.slope_contour_gate().is_some()
    }

    /// [`Self::slope_contour`]'s early outs: the floor it stands on and its
    /// attributes, when it is on the ground and out of hitlag.
    fn slope_contour_gate(&self) -> Option<(Standing, &'static crate::motion::CombatAttrs)> {
        let floor = self.floor?;
        if self.situation != Situation::Ground || self.is_in_hitlag() {
            return None;
        }
        Some((floor, crate::motion::combat_attrs(self.kind)?))
    }

    /// `mpCommonUpdateFighterSlopeContour` (RE-510): per flagged foot,
    /// right first, `func_ovl2_800EBC0C` takes the point `rotate` along
    /// the knee (`joint->child->child`) into the leg root's space and the
    /// thigh's twist; when `func_ovl2_800DDF74` finds the floor under that
    /// point off TopN's height it moves the point onto it (clamped) and
    /// `func_ovl2_800EBD08` bends the leg to reach it. `FULL` tilts TopN
    /// to the floor. Returns the leg rotations for the caller's skeleton.
    ///
    /// Without `parts` (a host caller with no skeleton) only the queries'
    /// marks and the tilt are made.
    pub fn slope_contour<I, F>(
        &mut self,
        surfaces: &F,
        parts: Option<&crate::slope_contour::PartLocals>,
    ) -> [Option<crate::slope_contour::LegFit>; 2]
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        use crate::slope_contour::{self as sc, LegFit, PartWalk};
        let mut out = [None; 2];
        let Some((floor, attrs)) = self.slope_contour_gate() else {
            return out;
        };
        // TopN's local as a query earlier this frame left it (mode 1), else
        // as it stands now.
        let topn = if self.queried_joints.get() & 1 != 0 {
            self.topn_query_local
                .get()
                .unwrap_or_else(|| sc::topn_local(self))
        } else {
            sc::topn_local(self)
        };
        let parents = self.joint_parents;
        let mut walk = parts.map(|p| PartWalk::new(p, topn, &parents, self.is_use_animlocks));
        for (foot, flag) in [(0, sc::FLAG_RFOOT), (1, sc::FLAG_LFOOT)] {
            if self.slope_contour & flag == 0 {
                continue;
            }
            let root = attrs.foot_joint_ids[foot];
            let rotate = attrs.foot_rotates[foot];
            let Some(thigh) = self.first_child_joint(root) else {
                continue;
            };
            let Some(knee) = self.first_child_joint(thigh) else {
                continue;
            };
            let walk = walk.as_mut().filter(|w| {
                [root, thigh, knee]
                    .iter()
                    .all(|&j| w.locals.has(usize::from(j)))
            });
            // `func_ovl2_800EBC0C`.
            let ankle = Vec3::new(rotate, 0.0, 0.0);
            self.mark_joint_query(knee);
            let (mut target, angle, mut walk) = match walk {
                Some(w) => {
                    let world = w.point(usize::from(knee), ankle);
                    let local = w.world_to_local(usize::from(root), world);
                    let thigh_local = w.locals.locals[usize::from(thigh)];
                    (world, sc::leg_twist(local, &thigh_local), Some(w))
                }
                None => (self.joint_world(knee, ankle), 0.0, None),
            };
            // `func_ovl2_800EE018(joint)`.
            self.mark_joint_query(root);
            // `func_ovl2_800DDF74`.
            let Some(dy) = self.slope_floor_offset(surfaces, floor.line, target) else {
                continue;
            };
            target.y += dy;
            if target.y < self.pos.y {
                let ternary = if self.pos.x < target.x {
                    -(self.pos.x - target.x)
                } else {
                    self.pos.x - target.x
                };
                let tangent =
                    self.pos.y - ternary * ssb_engine::math::sy_tan(attrs.foot_slope_angle);
                if target.y < tangent {
                    target.y = tangent;
                }
            }
            self.mark_joint_query(root);
            let root_pos = match walk.as_mut() {
                Some(w) => w.point(usize::from(root), Vec3::ZERO),
                None => self.joint_world(root, Vec3::ZERO),
            };
            if target.y > root_pos.y - attrs.foot_reach {
                target.y = root_pos.y - attrs.foot_reach;
            }
            // `func_ovl2_800EE018`, `func_ovl2_800EBD08`.
            if let Some(w) = walk.as_mut() {
                let local = w.world_to_local(usize::from(root), target);
                let trax = w.locals.translate_x[usize::from(knee)];
                let (thigh_rotate, knee_rotate_z) = sc::leg_ik(local, rotate, angle, trax);
                w.reset_subtree(usize::from(thigh));
                out[foot] = Some(LegFit {
                    thigh,
                    knee,
                    thigh_rotate,
                    knee_rotate_z,
                });
            }
            self.clear_joint_query(thigh);
            self.clear_joint_query(knee);
        }
        if self.slope_contour & sc::FLAG_FULL != 0 {
            self.topn_rotate_x =
                ssb_engine::math::sy_arc_tan2(floor.normal.x, floor.normal.y) * self.facing.sign();
        }
        out
    }

    /// `func_ovl2_800DDF74`'s height step: the floor under `at` (or the
    /// line's nearer end past it) less TopN's height, `None` within 0.0001.
    fn slope_floor_offset<I, F>(&self, surfaces: &F, line: u16, at: Vec3) -> Option<f32>
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        let dy = match crate::map::floor_distance(surfaces, line, at.x, at.y) {
            // `(vec->y + sp48) - translate.y`, `sp48` the floor's distance.
            Some(dist) => (at.y + dist) - self.pos.y,
            None => {
                let edge = crate::map::floor_edge(surfaces, line, false)
                    .filter(|l| l.x >= at.x)
                    .or_else(|| crate::map::floor_edge(surfaces, line, true));
                edge?.y - self.pos.y
            }
        };
        (dy.abs() >= 0.0001).then_some(dy)
    }

    /// `DObj::child`: the first joint hung from `joint`.
    fn first_child_joint(&self, joint: u8) -> Option<u8> {
        (usize::from(joint) + 1..FIGHTER_JOINTS)
            .find(|&j| self.joint_parents[j] == joint)
            .map(|j| j as u8)
    }

    fn tick_physics_map_procs<I, F>(&mut self, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        self.physics_pass = true;
        self.physics_before_move = true;
        // `ftCommonThrownReleaseFighterLoseGrip`'s
        // `mpCommonRunFighterCollisionDefault`: one collision pass from the
        // catcher's position with its diamond to the dropped TopN. It runs
        // in the catcher's update, before this pass samples `pos_prev`.
        if let Some((from, previous)) = self.grab.release_sweep.take() {
            self.pos =
                crate::map::run_default_collision(&self.coll, &previous, from, self.pos, || {
                    surfaces.all()
                });
        }
        let in_hitlag = self.is_in_hitlag();
        if !in_hitlag {
            // `ftCommonCliffCommon2UpdateCollData`, from the phase-2 status
            // change in the update pass: also before `pos_prev`.
            self.place_cliff_phase2(surfaces);
        }
        // `ftMainProcPhysicsMap` (`ftmain.c:1747`): `coll_data.pos_prev`.
        let mut pos_prev = self.pos;
        // `ftmain.c:1757`, outside hitlag and ahead of `proc_physics`: a
        // wait set in this frame's interrupt pass already counts here, and
        // `proc_map`'s cliff check (`mpcommon.c:549`) reads the result.
        if !in_hitlag && self.cliffcatch_wait > 0 {
            self.cliffcatch_wait -= 1;
        }
        let (step, want) = if let Some(step) = self.own_physics_step(in_hitlag) {
            step
        } else if in_hitlag {
            // `ftmain.c:1800` `proc_lagupdate`: Smash DI nudges a fighter
            // frozen by a hit; the status's own `proc_map` still runs
            // (after the dead check).
            let want = self.smash_di_nudge();
            (self.lag_step(), want)
        } else {
            self.physics_step(surfaces, &mut pos_prev)
        };
        self.map_window(step, want, pos_prev, surfaces);
        // Root motion is an input sample, not persistent fighter state. This
        // prevents a missed runtime sample from replaying an old displacement.
        if !in_hitlag {
            self.root_motion = RootMotion::default();
        }
    }

    /// The statuses whose callbacks replace the common ones: the dead,
    /// sleep and rebirth statuses, Master Hand's, and the battle entry.
    /// `ftMainProcPhysicsMap` runs for them as for any other: `proc_physics`
    /// and the velocity step outside hitlag, then the dead check, the
    /// altitude whistle and their `proc_map`, if any. Master Hand in hitlag
    /// has no `proc_lagupdate` (only the damage statuses set one) and runs
    /// his status's own `proc_map` (`ftbossstatus.h`).
    fn own_physics_step(&mut self, in_hitlag: bool) -> Option<(MapStep, Vec3)> {
        let step = |f: &mut Fighter| {
            if in_hitlag {
                f.pos
            } else {
                f.velocity_step()
            }
        };
        if let Some(map) = crate::dead::own_map(self) {
            let map = match map {
                crate::dead::OwnMap::None => MapStep::NoProc,
                crate::dead::OwnMap::Rebirth => MapStep::Rebirth,
            };
            return Some((map, step(self)));
        }
        if in_hitlag {
            if matches!(self.status.status, crate::status::AnyStatus::Boss(_)) {
                return Some((MapStep::Boss, self.pos));
            }
            return None;
        }
        if crate::boss::proc_physics(self) {
            return Some((MapStep::Boss, step(self)));
        }
        let map = match crate::appear::physics(self)? {
            crate::appear::EntryMap::None => MapStep::NoProc,
            crate::appear::EntryMap::ProjectFloor => MapStep::ProjectFloor,
        };
        Some((map, step(self)))
    }

    /// `ftMainProcPhysicsMap` after `proc_physics`, outside hitlag
    /// (`ftmain.c:1767-1801`), for a status whose `proc_physics` is its own
    /// or none: the damage velocity decays (airborne along its angle;
    /// grounded through `vel_damage_ground` on `floor_angle`), then
    /// `syVectorAdd3D(translate, &vel_air)` and the damage velocity's X and
    /// Y. Returns that TopN; `self.pos` stays where the map sweeps from.
    fn velocity_step(&mut self) -> Vec3 {
        let grounded = self.situation == Situation::Ground;
        // No line: the rebirth halo's `-2` floor, whose `floor_angle` is
        // flat and whose `floor_flags` (`MAP_VERTEX_COLL_PASS`) mask to
        // material 0 (`ftCommonRebirthDownSetStatus`).
        let (normal, flags) = match self.floor {
            Some(s) => (s.normal, s.flags),
            None => (
                ssb_engine::math::Vec2::new(0.0, 1.0),
                collision::flags::PASS,
            ),
        };
        crate::physics::update_damage_velocity(
            &mut self.physics,
            grounded,
            normal,
            collision::material_friction(flags),
            self.attributes.traction,
        );
        Vec3::new(
            (self.pos.x + self.physics.vel_air.x) + self.physics.vel_knockback.x,
            (self.pos.y + self.physics.vel_air.y) + self.physics.vel_knockback.y,
            self.pos.z + self.physics.vel_air.z,
        )
    }

    /// `ftMainProcPhysicsMap` up to `ftmain.c:1799` outside hitlag: each
    /// status's `proc_physics` and the velocity step. Returns the
    /// `proc_map` to run and TopN after the step (the line speed not yet
    /// added); `self.pos` stays where the map sweeps from, except for the
    /// statuses that place TopN themselves (`MapStep::None`). A sweep in
    /// `proc_physics` moves `pos_prev` (the Yoshi egg's lay).
    fn physics_step<I, F>(&mut self, surfaces: &F, pos_prev: &mut Vec3) -> (MapStep, Vec3)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        // `ftCommonYoshiEggProcPhysics`'s own half, ahead of the common
        // physics it ends with.
        if self.status.status == crate::status::Status::YoshiEgg {
            crate::capture_yoshi::physics(self);
        }
        // `ftYoshiSpecial{,Air}HiProcPhysics`' own half.
        crate::yoshi::update_egg_vectors(self);

        // A held fighter's position is its catcher's hand, not the result
        // of its own velocity (`ftCommonCapturePulledProcPhysics`).
        if let Some(held) = crate::grab::held_physics(self) {
            self.root_motion = RootMotion::default();
            if let Some((from, previous)) = crate::capture_yoshi::take_lay_sweep(self) {
                // `ftCommonCaptureYoshiProcPhysics` laid the egg: its
                // `mpCommonRunFighterCollisionDefault` sweeps from Yoshi
                // with Yoshi's diamond and leaves `pos_prev` at Yoshi. The
                // rest of `ftMainProcPhysicsMap` then runs as for any
                // status: the lay velocity moves TopN and the egg's
                // `proc_map` (airborne: `mpCommonCheckFighterLanding`)
                // tests from Yoshi to there.
                self.pos = crate::map::run_default_collision(
                    &self.coll,
                    &previous,
                    from,
                    self.pos,
                    surfaces.borrowed(),
                );
                *pos_prev = from;
                let want = crate::physics::integrated_position(self.pos, &self.physics, false);
                return (MapStep::EggLay, want);
            }
            return (MapStep::Held(held), self.pos);
        }
        if crate::dokan::places_itself(self) {
            // No `proc_physics`; the velocity step still runs
            // (`ftmain.c:1797`) and `DokanWait`'s `proc_map` then overwrites
            // X and Y.
            self.root_motion = RootMotion::default();
            return (MapStep::Dokan, self.velocity_step());
        }
        if let Some(target) = crate::hazard::physics(self) {
            self.root_motion = RootMotion::default();
            return (MapStep::Project, target);
        }
        if let Some(step) = self.cliff_physics(surfaces) {
            return step;
        }
        match self.situation {
            Situation::Ground => self.ground_physics(),
            Situation::Air => self.air_physics(),
        }
    }

    /// `ftMainProcPhysicsMap` from `ftmain.c:1804`: the moving floor's
    /// `vel_speed`, `ftCommonDeadCheckInterruptCommon`, the altitude
    /// whistle and the crowd's knockback on that pre-map TopN, then, for a
    /// status with a `proc_map` (none once the check set a dead status),
    /// the collision masks' roll, `proc_map` and Kirby's map stars.
    fn map_window<I, F>(&mut self, step: MapStep, want: Vec3, pos_prev: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        // `ftmain.c:1806-1812`: a grounded fighter rides its line's
        // `vel_speed`. The port's ground sweep adds it on its first substep
        // ([`crate::map::move_ground_pushed`]); TopN carries it here. A held
        // fighter is grounded on its catcher's line once
        // `ftCommonCapturePulledProcMap` has put it there.
        let speed = match step {
            MapStep::Ground(standing) => crate::map::line_speed(surfaces.borrowed(), standing.line),
            MapStep::CliffGround { line, .. } => crate::map::line_speed(surfaces.borrowed(), line),
            MapStep::Held(_) => match (self.situation, self.floor) {
                (Situation::Ground, Some(standing)) => {
                    crate::map::line_speed(surfaces.borrowed(), standing.line)
                }
                _ => Vec3::ZERO,
            },
            _ => Vec3::ZERO,
        };
        let from = self.pos;
        let pre_map = want + speed;
        // `ftmain.c:1792`: the velocity add moves TopN; a set from here on
        // (the dead check, `proc_map`) reads it moved.
        self.physics_before_move = false;
        self.pos = pre_map;
        let dead = crate::dead::check(self);
        self.after_dead_check(pos_prev.y);
        let has_proc_map = match step {
            MapStep::NoProc => false,
            // `Walk` and Master Hand's dead statuses have none.
            MapStep::Boss => crate::boss::has_proc_map(self),
            _ => true,
        };
        if dead || !has_proc_map {
            // No `proc_map` (the dead statuses' included): TopN stays where
            // the check left it, and the masks keep their last roll.
            return;
        }
        // `ftmain.c:1830-1834`, ahead of `proc_map`.
        self.map_contacts_prev = self.map_contacts;
        self.map_contacts = crate::map::Contacts::default();
        if step.sweeps() {
            // The sweep runs from where the physics half left TopN to the
            // pre-map TopN, less the line speed the ground sweep adds
            // itself; `is_limit_map_bounds`'s clamp moves that target.
            let want = if self.pos == pre_map {
                want
            } else {
                self.pos - speed
            };
            self.pos = from;
            match step {
                MapStep::EggLay => self.air_map_step(pos_prev, want, surfaces),
                MapStep::Project => crate::hazard::project_map(self, want, surfaces),
                MapStep::Ground(standing) => self.ground_map(standing, want, surfaces),
                MapStep::Air => self.air_map_step(self.pos, want, surfaces),
                MapStep::CliffGround { line, stop } => {
                    self.cliff_ground_map(line, stop, want, surfaces)
                }
                MapStep::CliffAir => self.cliff_air_map(want, surfaces),
                _ => unreachable!("{step:?} does not sweep"),
            }
        } else {
            // These `proc_map`s work on TopN where it stands.
            match step {
                MapStep::None | MapStep::ProjectFloor => {}
                MapStep::Held(held) => {
                    crate::grab::held_map(self, held, || crate::map::floors(surfaces.all()));
                }
                MapStep::Dokan => {
                    crate::dokan::tick_status(self);
                }
                MapStep::GroundBreak => self.on_ground_break(),
                MapStep::Rebirth => crate::dead::rebirth_map(self),
                MapStep::Boss => crate::boss::proc_map(self, pos_prev, surfaces),
                _ => unreachable!("{step:?} sweeps"),
            }
        }
        // `ftParamKirbyTryMakeMapStarEffect`, after `proc_map`.
        crate::fteffect::kirby_map_star(self);
    }

    /// `ftMainProcPhysicsMap` after `ftCommonDeadCheckInterruptCommon`:
    /// the altitude whistle on falling below the ground's `alt_warning`
    /// (not Master Hand), and the crowd forgetting a knockback once the
    /// fighter is back 450 units inside the side bounds.
    fn after_dead_check(&mut self, y_prev: f32) {
        let alt = crate::stage::alt_warning();
        if y_prev >= alt && self.pos.y < alt && self.kind != FighterKind::Boss {
            crate::sound::play_fgm(crate::sound::id::nSYAudioFGMAltitudeWarn);
        }
        if self.public_knockback != 0.0 {
            if let Some(b) = self.dead.bounds {
                if self.pos.x > b.map.left + 450.0 && self.pos.x < b.map.right - 450.0 {
                    self.public_knockback = 0.0;
                }
            }
        }
    }

    /// Finish a cliff damage callback in the match's hit-resolution pass.
    pub fn resolve_cliff_release<I, F>(&mut self, surfaces: &F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        if let Some(previous) = self.cliff.release_previous.take() {
            let result = crate::map::move_air(
                &self.coll,
                previous,
                self.pos,
                crate::map::AirOptions::default(),
                surfaces,
            );
            self.pos = result.moved.pos;
        }
    }

    /// `ftCommonCliffCommon2UpdateCollData`: a phase-2 cliff status starts
    /// on the floor 5 units in from the corner.
    fn place_cliff_phase2<I, F>(&mut self, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        use crate::map;
        if !self.cliff.place_phase2 || !map::is_cliff_phase2(self.status.status) {
            return;
        }
        let Some(corner) =
            map::cliff_corner(surfaces.borrowed(), self.cliff.line, self.facing.sign())
        else {
            return;
        };
        self.cliff.corner = corner;
        self.pos.x = corner.x + 5.0 * self.facing.sign();
        if let Some((y, floor)) = map::floor_point(surfaces.borrowed(), self.cliff.line, self.pos.x)
        {
            self.pos.y = y;
            self.floor = Some(floor);
        }
        self.cliff.place_phase2 = false;
    }

    /// The cliff statuses' `proc_physics`: `ftCommonCliffCommonProcPhysics`
    /// holds TopN at the corner (its `proc_map` does nothing);
    /// `ftCommonCliffCommon2ProcPhysics` steps by TransN. `None` outside
    /// them, or when the cliff's line is gone (the fighter falls).
    fn cliff_physics<I, F>(&mut self, surfaces: &F) -> Option<(MapStep, Vec3)>
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        use crate::map;
        if !map::is_cliff_hold(self.status.status) && !map::is_cliff_phase2(self.status.status) {
            return None;
        }
        let Some(corner) =
            map::cliff_corner(surfaces.borrowed(), self.cliff.line, self.facing.sign())
        else {
            self.floor = None;
            self.cliffcatch_wait = crate::status::CLIFF_CATCH_WAIT;
            crate::status::set_fall(self);
            return None;
        };
        self.cliff.corner = corner;
        if map::is_cliff_hold(self.status.status) {
            self.physics = PhysicsState::default();
            self.pos.x = corner.x + self.transn.z * self.facing.sign() * self.attributes.size;
            self.pos.y = corner.y + self.transn.y * self.attributes.size;
            return Some((MapStep::None, self.pos));
        }
        let mut motion = self.root_motion;
        motion.delta *= self.attributes.size;
        if self.is_grounded() {
            // `motion` is already scaled by `attr->size` above; the step
            // follows TopN's yaw (`lr * rotate.y < 0` flips it).
            crate::physics::apply_ground_vel_transn(&mut self.physics, motion, self.topn_lr, 1.0);
            let want =
                self.pos + Vec3::new(self.physics.vel_ground.x, 0.0, self.physics.vel_ground.z);
            let stop = !matches!(
                self.status.status,
                crate::status::AnyStatus::Common(
                    crate::status::Status::CliffClimbQuick2
                        | crate::status::Status::CliffClimbSlow2
                )
            );
            Some((
                MapStep::CliffGround {
                    line: self.cliff.line,
                    stop,
                },
                want,
            ))
        } else {
            // `motion` is already scaled by `attr->size` above.
            crate::physics::apply_air_vel_transn_all(
                &mut self.physics,
                motion,
                self.facing.sign(),
                1.0,
            );
            let mut want = self.pos + self.physics.vel_air;
            let speed = map::line_speed(surfaces.borrowed(), self.cliff.line);
            if let Some((y, _)) =
                map::floor_point(surfaces.borrowed(), self.cliff.line, want.x + speed.x)
            {
                want.x += speed.x;
                want.y = y + self.transn.y;
                self.physics.vel_air = want - self.pos;
            }
            Some((MapStep::CliffAir, want))
        }
    }

    /// The grounded phase-2 cliff statuses' `proc_map`
    /// (`mpCommonSetFighterFallOnGroundBreak` / `...OnEdgeBreak`).
    fn cliff_ground_map<I, F>(&mut self, line: u16, stop: bool, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        let (moved, contacts) =
            crate::map::move_ground(&self.coll, self.pos, want, line, stop, surfaces.borrowed());
        self.pos = moved.pos;
        self.floor = moved.floor;
        self.map_contacts = contacts;
        if self.floor.is_none() {
            crate::status::set_fall(self);
        }
    }

    /// The airborne phase-2 cliff statuses' `proc_map`
    /// (`mpCommonCheckFighterLanding`).
    fn cliff_air_map<I, F>(&mut self, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        let result = crate::map::move_air(
            &self.coll,
            self.pos,
            want,
            crate::map::AirOptions::default(),
            surfaces.borrowed(),
        );
        self.pos = result.moved.pos;
        self.map_contacts = result.contacts;
        if let Some(floor) = result.moved.floor {
            self.floor = Some(floor);
            self.land(self.pos.y);
        }
    }

    /// `ftMainProcPhysicsMap` in hitlag (`ftmain.c:1829`): no
    /// `proc_physics`, but the status's own `proc_map`, the one
    /// [`Self::physics_step`] would pick.
    fn lag_step(&self) -> MapStep {
        use crate::map;
        let status = self.status.status;
        if let Some(held) = crate::grab::held_lag_map(self) {
            return MapStep::Held(held);
        }
        if crate::dokan::places_itself(self) {
            return MapStep::Dokan;
        }
        if crate::hazard::is_captured(status) {
            return MapStep::Project;
        }
        // `ftCommonCliffCommonProcMap` has no map step.
        if map::is_cliff_hold(status) {
            return MapStep::None;
        }
        if map::is_cliff_phase2(status) {
            return if self.is_grounded() {
                MapStep::CliffGround {
                    line: self.cliff.line,
                    stop: map::stops_at_edge(status),
                }
            } else {
                MapStep::CliffAir
            };
        }
        match (self.situation, self.floor) {
            (Situation::Ground, Some(standing)) => MapStep::Ground(standing),
            (Situation::Ground, None) => MapStep::GroundBreak,
            (Situation::Air, _) => MapStep::Air,
        }
    }

    /// `ftCommonDamageCommonProcLagUpdate`: during a hit's hitlag, a fresh
    /// hard stick tilt moves the fighter `2.1` units per stick unit (US),
    /// once per tilt. Returns TopN after the nudge; the move then goes
    /// through the status's own `proc_map` ([`Self::lag_step`]).
    fn smash_di_nudge(&mut self) -> Vec3 {
        let (x, y) = (self.stick.x as i32, self.stick.y as i32);
        let nudge = self.is_smash_di
            && self.hitlag != 0
            && x * x + y * y >= SMASH_DI_RANGE_MIN * SMASH_DI_RANGE_MIN
            && (self.stick.tap_x < SMASH_DI_BUFFER_TICS_MAX
                || self.stick.tap_y < SMASH_DI_BUFFER_TICS_MAX);
        if nudge {
            self.stick.tap_x = crate::status::STICKBUFFER_MAX;
            self.stick.tap_y = crate::status::STICKBUFFER_MAX;
            Vec3::new(
                self.pos.x + x as f32 * SMASH_DI_RANGE_MUL,
                self.pos.y + y as f32 * SMASH_DI_RANGE_MUL,
                self.pos.z,
            )
        } else {
            self.pos
        }
    }

    /// `ftCommonDamageAirCommonProcMap`: the damage sweep
    /// ([`crate::map::move_damage`]), then the surface reaction.
    fn tick_damage_map<I, F>(&mut self, from: Vec3, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        // `mpCommonCheckFighterDamageCollision` rolls the masks first.
        self.reaction.coll_mask_prev = self.reaction.coll_mask_curr;
        let result = crate::map::move_damage_pushed(
            &self.coll,
            from,
            want,
            self.hazard.vel_push,
            self.reaction.coll_mask_prev,
            self.hitlag > 0,
            self.ignore_line,
            surfaces.borrowed(),
        );
        self.reaction.coll_mask_curr = result.mask_curr;
        self.map_contacts = result.contacts;
        self.pos = result.moved.pos;
        if let Some(floor) = result.moved.floor {
            self.floor = Some(floor);
            self.ignore_line = None;
            // `mpCommonProcFighterDamage`'s landing branch
            // (`mpcommon.c:801-802`): `floor` is set only by a landing.
            self.landing_params();
        }
        crate::reaction::damage_air_proc_map(self, &result);
        if self.situation == Situation::Air {
            self.floor = None;
        }
    }

    /// The ground statuses' `proc_map` when `mpProcessUpdateMain` finds no
    /// floor under the fighter (`mpCommonSetFighterFallOnGroundBreak` and
    /// the specials' own air switches): the status falls or switches to its
    /// aerial counterpart.
    fn on_ground_break(&mut self) {
        crate::item_throw::on_floor_lost(self);
        if self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialN)
        {
            crate::status::switch_mario_fireball_air(self);
        } else if self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialLw)
        {
            crate::status::switch_mario_tornado_air(self);
        } else if matches!(
            self.status.status,
            crate::status::AnyStatus::Fox(
                crate::status::FoxStatus::SpecialHiStart
                    | crate::status::FoxStatus::SpecialHiHold
                    | crate::status::FoxStatus::SpecialHi
            )
        ) {
            // `SpecialHiEnd` and a grounded `SpecialAirHiBound` fall
            // (`mpCommonSetFighterFallOnGroundBreak`, `ftfoxstatus.h:286`).
            crate::status::switch_fox_special_hi_air(self);
        } else if matches!(
            self.status.status,
            crate::status::AnyStatus::Fox(
                crate::status::FoxStatus::SpecialLwStart
                    | crate::status::FoxStatus::SpecialLwLoop
                    | crate::status::FoxStatus::SpecialLwHit
                    | crate::status::FoxStatus::SpecialLwEnd
                    | crate::status::FoxStatus::SpecialLwTurn
            )
        ) {
            crate::status::switch_fox_special_lw_air(self);
        } else if matches!(
            self.status.status,
            crate::status::AnyStatus::Donkey(
                crate::status::DonkeyStatus::SpecialNStart
                    | crate::status::DonkeyStatus::SpecialNLoop
                    | crate::status::DonkeyStatus::SpecialNEnd
                    | crate::status::DonkeyStatus::SpecialNFull
                    | crate::status::DonkeyStatus::SpecialHi
            )
        ) {
            crate::status::switch_donkey_special_air(self);
        } else if matches!(
            self.status.status,
            crate::status::AnyStatus::Common(s) if s.keeps_situation()
        ) {
            // `mpCommonUpdateFighterKinetics`: the hit reaction
            // carries on in the air.
            self.become_airborne();
            self.physics.jumps_used = 1;
        } else if !crate::item_use::on_ground_lost(self)
            && !crate::samus::on_ground_lost(self)
            && !crate::link::on_ground_lost(self)
            && !crate::yoshi::on_ground_lost(self)
            && !crate::captain::on_ground_lost(self)
            && !crate::kirby::on_ground_lost(self)
            && !crate::pikachu::on_ground_lost(self)
            && !crate::purin::on_ground_lost(self)
            && !crate::ness::on_ground_lost(self)
            && !crate::capture_yoshi::on_ground_lost(self)
            && !crate::grab::on_ground_lost(self)
        {
            // `ftCommonFallSetStatus` (or its hammer twin) runs
            // `mpCommonSetFighterAir` on a grounded fighter.
            self.set_fighter_air();
            crate::status::set_fall(self);
        }
    }

    /// The grounded `proc_physics` and the velocity step: the step's
    /// target for [`Self::ground_map`].
    fn ground_physics(&mut self) -> (MapStep, Vec3) {
        // Grounded on no line: the rebirth halo's fake floor (`-2`,
        // `ftCommonRebirthDownSetStatus`: `floor_flags` PASS, so material
        // 0, and a flat `floor_angle`). The status's `proc_physics` and the
        // velocity step run on it as on any floor; its `proc_map` then
        // finds no floor and falls (RE-468: Luigi's down tap on the halo
        // squats and falls on the same frame).
        let (standing, ground_break) = match self.floor {
            Some(standing) => (standing, false),
            None => (
                Standing {
                    line: u16::MAX,
                    flags: collision::flags::PASS,
                    normal: ssb_engine::math::Vec2::new(0.0, 1.0),
                },
                true,
            ),
        };

        // `proc_physics`: each grounded status drives the along-floor velocity
        // its own way — a walk is set from the stick, a dash decelerates only
        // after frame 7, a run holds. Friction is the default, and the floor's
        // material scales it (`ftPhysicsApplyGroundVelFriction`).
        let friction = collision::material_friction(standing.flags);
        // `apply_status_physics` only special-cases a handful of common
        // statuses and falls back to plain friction for everything else —
        // an extended status (`crate::status::AnyStatus::Mario`-style) has
        // no special-cased ground physics of its own either, so any common
        // status stands in for "use the default friction branch".
        let physics_status = match self.status.status {
            crate::status::AnyStatus::Common(s) => s,
            crate::status::AnyStatus::Mario(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Fox(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Donkey(s) => {
                crate::grab::ground_physics_status(crate::status::AnyStatus::Donkey(s))
                    .unwrap_or(crate::status::Status::Wait)
            }
            crate::status::AnyStatus::Samus(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Link(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Yoshi(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Captain(_) => crate::status::Status::Wait,
            crate::status::AnyStatus::Kirby(_)
            | crate::status::AnyStatus::Pikachu(_)
            | crate::status::AnyStatus::Purin(_)
            | crate::status::AnyStatus::Ness(_)
            | crate::status::AnyStatus::Boss(_) => crate::status::Status::Wait,
        };
        // No `proc_physics` this frame: TopN steps by the `vel_air` left
        // (the teeters; Quick Attack's grounded end before motion flag 1,
        // `ftPikachuSpecialHiEndProcPhysics`; Stone's and PSI Magnet's
        // grounded starts).
        let no_physics = crate::status::is_ottotto(self.status.status)
            || crate::pikachu::ground_end_holds(self)
            || crate::kirby::keeps_vel_air(self)
            || crate::ness::keeps_vel_air(self);
        if crate::dokan::apply_ground_physics(self)
            || crate::item_use::apply_ground_physics(self)
            || crate::captain::apply_ground_physics(self)
            || crate::kirby::apply_ground_physics(self)
            || crate::pikachu::apply_ground_physics(self)
            || crate::purin::apply_ground_physics(self)
            || crate::ness::apply_ground_physics(self)
            || crate::samus::apply_ground_physics(self)
            || crate::reaction::apply_ground_physics(self)
        {
        } else if no_physics {
            // The teeters have no `proc_physics`.
        } else if crate::status::uses_ground_friction_or_transn(self.status.status)
            && crate::motion::uses_transn(self.kind, self.status.status)
        {
            // `ftPhysicsApplyGroundFrictionOrTransN`: a clip with a TransN
            // joint moves the fighter by its step, scaled by TopN's
            // `attr->size` (`ftPhysicsApplyGroundVelTransN`).
            crate::physics::apply_ground_vel_transn(
                &mut self.physics,
                self.root_motion,
                self.topn_lr,
                self.attributes.size,
            );
        } else if self.status.status == crate::status::Status::LightThrowDash
            // `ftCommonAttackDash`'s `proc_physics` too (RE-468: How to
            // Play's dash attack kept the dash's speed).
            || self.status.status == crate::status::Status::AttackDash
            // `ftCommonTurnRunProcPhysics` is `ftPhysicsApplyGroundVelTransN`.
            || self.status.status == crate::status::Status::TurnRun
            || self.status.status
                == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialHi)
        {
            crate::physics::apply_ground_vel_transn(
                &mut self.physics,
                self.root_motion,
                self.topn_lr,
                self.attributes.size,
            );
        } else if self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialLw)
        {
            if crate::status::apply_mario_special_lw_ground_physics(self, standing.normal) {
                // `ftMarioSpecialLwSwitchStatusAir` from `proc_physics`:
                // the velocity step adds the transferred ground speed and
                // the tap, and `proc_map` is now `SpecialAirLw`'s
                // (`mpCommonProcFighterLanding`).
                self.floor = None;
                return (MapStep::Air, self.velocity_step());
            }
        } else if matches!(
            self.status.status,
            crate::status::AnyStatus::Fox(
                crate::status::FoxStatus::SpecialHi | crate::status::FoxStatus::SpecialHiEnd
            )
        ) {
            crate::status::apply_fox_special_hi_ground_physics(self);
        } else if self.status.status
            == crate::status::AnyStatus::Donkey(crate::status::DonkeyStatus::SpecialHi)
        {
            crate::status::apply_donkey_special_hi_ground_physics(self);
        } else {
            // `ftPhysicsSetGroundVelAbsStickRange` works on the
            // facing-relative velocity the original keeps; this port's is
            // the world one. `HammerWalk` shares `ftCommonWalkProcPhysics`
            // (`is_walk` stays the walk statuses alone: it also gates the
            // walk update).
            let relative = self.status.status.is_walk()
                || self.status.status
                    == crate::status::AnyStatus::Common(crate::status::Status::HammerWalk);
            if relative {
                self.physics.vel_ground.x *= self.facing.sign();
            }
            crate::status::apply_status_physics(
                &mut self.physics,
                &self.attributes,
                physics_status,
                self.status.anim_frame,
                self.input.stick_x,
                friction,
                self.facing.sign(),
            );
            if relative {
                self.physics.vel_ground.x *= self.facing.sign();
            }
        }

        crate::model_pitch::after_ground_status_physics(self);
        crate::thrown::damage_physics(self);
        crate::physics::update_damage_velocity(
            &mut self.physics,
            true,
            standing.normal,
            friction,
            self.attributes.traction,
        );
        // `ftPhysicsSetGroundVelTransferAir`: the ground speed runs along
        // the floor, `lr * floor_angle.y * vel_ground.x` across (RE-468: on
        // the jungle's slope Samus's 56 is 54.97).
        let ground_x = if self.status.status
            == crate::status::AnyStatus::Pikachu(crate::status::PikachuStatus::SpecialHi)
        {
            self.physics.vel_air.x
        } else {
            self.physics.vel_ground.x * standing.normal.y
        };
        // `ftPhysicsSetGroundVelTransferAir` keeps this frame's step in
        // `vel_air`, jostle included; leaving the ground
        // (`mpCommonSetFighterAir`) carries it on (RE-468: Mario's Tornado
        // out of a jostle keeps its -6.75).
        let step_scale = crate::captain::ground_step_scale(self);
        if self.status.status
            != crate::status::AnyStatus::Pikachu(crate::status::PikachuStatus::SpecialHi)
            && !no_physics
        {
            self.physics.vel_air = Vec3::new(
                (ground_x + self.physics.vel_jostle_x) * step_scale,
                -standing.normal.x * self.physics.vel_ground.x * step_scale,
                ground_vel_z(self.pos.z, self.physics.vel_jostle_z, 0.0) * step_scale,
            );
        }
        // The status's pitch from the `vel_air` the transfer left.
        crate::model_pitch::after_ground_transfer(self);
        // `ftPhysicsSetGroundVelTransferAir`: the jostle adds to the step.
        let want = Vec3::new(
            // `syVectorAdd3D(translate, &vel_air)` adds the jostle already
            // summed into `vel_air.x`, then the damage velocity on its own.
            if no_physics {
                // `ftCommonOttottoSetStatus` zeroed `vel_air`, and nothing
                // transfers the jostle.
                self.pos.x + self.physics.vel_air.x + self.physics.vel_knockback.x
            } else {
                (self.pos.x + (ground_x + self.physics.vel_jostle_x) * step_scale)
                    + self.physics.vel_knockback.x
            },
            self.pos.y,
            if no_physics {
                self.pos.z + self.physics.vel_air.z
            } else {
                self.pos.z
                    + ground_vel_z(
                        self.pos.z,
                        self.physics.vel_jostle_z,
                        self.physics.vel_ground.z,
                    ) * step_scale
            },
        );
        if ground_break {
            return (MapStep::GroundBreak, want);
        }
        (MapStep::Ground(standing), want)
    }

    /// The grounded `proc_map` on `standing` from TopN to `want`
    /// (`mpCommonProcFighterOnFloor` and the statuses' own).
    fn ground_map<I, F>(&mut self, standing: crate::ground::Standing, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        let stop_edge = crate::map::stops_at_edge(self.status.status)
            || crate::captain::special_lw_stops_at_edge(self);
        let cliff_edge = crate::map::teeters_at_edge(self).then_some(crate::map::CliffEdge {
            facing: self.facing,
            stick_x: self.input.stick_x,
        });
        if self.status.status == crate::status::AnyStatus::Fox(crate::status::FoxStatus::SpecialHi)
        {
            self.fox_special_hi.pass_timer = self.fox_special_hi.pass_timer.saturating_add(1);
        }
        let (moved, contacts) = crate::map::move_ground_pushed(
            &self.coll,
            self.pos,
            want,
            self.hazard.vel_push,
            standing.line,
            stop_edge,
            cliff_edge,
            surfaces.borrowed(),
        );
        self.map_contacts = contacts;
        self.pos = moved.pos;

        // `mpCommonProcFighterOnCliffEdge`: caught at the floor's end, the
        // fighter teeters there.
        if contacts.floor_edge {
            self.floor = moved.floor;
            crate::status::set_ottotto(self);
            return;
        }

        if crate::map::ground_callback(self, moved.floor) {
            return;
        }

        match moved.floor {
            Some(f) => {
                self.floor = Some(f);
                // `ftFoxSpecialHiProcMap` (`ftfoxspecialhi.c:193`): still on
                // the floor, the travel angle follows its slope.
                if self.status.status
                    == crate::status::AnyStatus::Fox(crate::status::FoxStatus::SpecialHi)
                {
                    self.fox_special_hi.angle =
                        ssb_engine::math::sy_arc_tan2(-f.normal.x * self.facing.sign(), f.normal.y);
                }
                crate::status::ottotto_proc_map(self, surfaces);
                // `ftCaptainSpecialLwProcMap` after its floor probe kept the
                // floor: the wall rebound, or the flag-1 pulse cleared.
                crate::captain::special_lw_proc_map(self);
            }
            // Walked off the end of the line. `mpCommonSetFighterFallOnGroundBreak`
            // drops the fighter into a fall rather than leaving it in a walk
            // with no ground under it.
            None => {
                self.floor = None;
                self.on_ground_break();
            }
        }
    }

    /// The airborne `proc_physics` and the velocity step: the step's
    /// target for [`Self::air_map_step`].
    fn air_physics(&mut self) -> (MapStep, Vec3) {
        if crate::map::is_cliff_hold(self.status.status) {
            self.physics = crate::physics::PhysicsState::default();
            return (MapStep::None, self.pos);
        }
        // `ftPhysicsCheckSetFastFall` runs from every airborne status's own
        // `proc_physics` in the original; here it is the one thing every
        // airborne tick does regardless of status.
        let special_air_hi = self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialAirHi);
        // The grounded Super Jump once `SetAirJumpMax` lifts it off
        // (`ftMarioSpecialHiProcPhysics`, `is_air_bool == FALSE`).
        let special_hi_lifted = self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialHi);
        let special_air_lw = self.status.status
            == crate::status::AnyStatus::Mario(crate::status::MarioStatus::SpecialAirLw);
        let fox_special_hi = matches!(
            self.status.status,
            crate::status::AnyStatus::Fox(
                crate::status::FoxStatus::SpecialAirHiStart
                    | crate::status::FoxStatus::SpecialAirHiHold
                    | crate::status::FoxStatus::SpecialAirHi
                    | crate::status::FoxStatus::SpecialAirHiEnd
                    | crate::status::FoxStatus::SpecialAirHiBound
            )
        );
        let fox_special_lw = matches!(
            self.status.status,
            crate::status::AnyStatus::Fox(
                crate::status::FoxStatus::SpecialAirLwStart
                    | crate::status::FoxStatus::SpecialAirLwHit
                    | crate::status::FoxStatus::SpecialAirLwEnd
                    | crate::status::FoxStatus::SpecialAirLwLoop
                    | crate::status::FoxStatus::SpecialAirLwTurn
            )
        );
        let donkey_special_hi = self.status.status
            == crate::status::AnyStatus::Donkey(crate::status::DonkeyStatus::SpecialAirHi);
        let generic_air_vel = crate::status::generic_air_vel(self.status.status);
        // `StopCeil` has no `proc_physics`: the bonk holds its velocity.
        let stop_ceil = self.status.status == crate::status::Status::StopCeil;
        // `ftCommonDamageCommonProcPhysics`: until hitstun runs out a hit
        // reaction takes gravity and air friction but no drift and no
        // fast-fall input (`ftPhysicsApplyAirVelFriction`). Donkey's
        // `ThrowFDamage` shares it (`ftdonkeystatus.h` status 243).
        let damage_hitstun = self.hitstun > 0
            && (matches!(
                self.status.status,
                crate::status::AnyStatus::Common(s) if s.keeps_situation()
                    || matches!(
                        s,
                        crate::status::Status::DamageE1
                            | crate::status::Status::DamageE2
                            | crate::status::Status::DamageFlyHi
                            | crate::status::Status::DamageFlyN
                            | crate::status::Status::DamageFlyLw
                            | crate::status::Status::DamageFlyTop
                            | crate::status::Status::DamageFlyRoll
                            | crate::status::Status::WallDamage
                    )
            ) || crate::status::AnyStatus::Donkey(crate::status::DonkeyStatus::ThrowFDamage)
                == self.status.status);
        if !special_air_hi
            && !special_hi_lifted
            && !special_air_lw
            && !fox_special_hi
            && !fox_special_lw
            && !donkey_special_hi
            && !crate::item_use::skips_fast_fall(self.status.status)
            && !crate::samus::skips_fast_fall(self.status.status)
            && !crate::link::skips_fast_fall(self.status.status)
            && !crate::yoshi::skips_fast_fall(self)
            && !crate::captain::skips_fast_fall(self.status.status)
            && !crate::kirby::skips_fast_fall(self.status.status)
            && !crate::purin::skips_fast_fall(self.status.status)
            && !crate::ness::skips_fast_fall(self)
            && !crate::pikachu::skips_fast_fall(self.status.status)
            && generic_air_vel.is_none()
            && !crate::capture_kirby::is_star(self.status.status)
            && !damage_hitstun
            && !stop_ceil
        {
            crate::status::check_set_fast_fall(self);
        }
        if stop_ceil {
        } else if special_air_hi {
            crate::status::apply_mario_special_air_hi_physics(self);
        } else if special_hi_lifted {
            // `ftPhysicsApplyAirVelTransNAll`, undamped.
            crate::physics::apply_air_vel_transn_all(
                &mut self.physics,
                self.root_motion,
                self.facing.sign(),
                self.attributes.size,
            );
        } else if special_air_lw {
            crate::status::apply_mario_special_lw_air_physics(self);
        } else if fox_special_hi {
            crate::status::apply_fox_special_hi_air_physics(self);
        } else if fox_special_lw {
            crate::status::apply_fox_special_lw_air_physics(self);
        } else if donkey_special_hi {
            crate::status::apply_donkey_special_hi_air_physics(self);
        } else if crate::reaction::apply_air_physics(self)
            || crate::samus::apply_air_physics(self)
            || crate::link::apply_air_physics(self)
            || crate::yoshi::apply_air_physics(self)
            || crate::captain::apply_air_physics(self)
            || crate::kirby::apply_air_physics(self)
            || crate::pikachu::apply_air_physics(self)
            || crate::purin::apply_air_physics(self)
            || crate::ness::apply_air_physics(self)
            || crate::capture_kirby::apply_air_physics(self)
        {
        } else if let Some(kind) = generic_air_vel {
            match kind {
                crate::status::AirVel::Friction => {
                    crate::physics::apply_air_vel_friction(&mut self.physics, &self.attributes)
                }
                crate::status::AirVel::Drift => crate::physics::apply_air_vel_drift(
                    &mut self.physics,
                    &self.attributes,
                    self.input.stick_x,
                ),
            }
        } else if damage_hitstun {
            if self.physics.is_fastfall {
                crate::physics::apply_fast_fall(&mut self.physics, &self.attributes);
            } else {
                crate::physics::apply_gravity_default(&mut self.physics, &self.attributes);
            }
            if !crate::physics::check_clamp_air_vel_x_dec(
                &mut self.physics,
                self.attributes.air_speed_max_x,
            ) {
                crate::physics::apply_air_friction(&mut self.physics, &self.attributes);
            }
        } else if self.status.status == crate::status::Status::FallSpecial {
            // `ftCommonFallSpecialProcPhysics` @ `ftcommonfallspecial.c:15`:
            // its own fall-speed rule and its own drift clamp, instead of
            // the generic ones below.
            if self.physics.is_fastfall {
                crate::physics::apply_fast_fall(&mut self.physics, &self.attributes);
            } else if self.fall_special.is_fall_accelerate {
                crate::physics::apply_gravity_default(&mut self.physics, &self.attributes);
            } else {
                crate::physics::apply_gravity_clamp_tvel(
                    &mut self.physics,
                    self.attributes.gravity,
                    self.attributes.tvel_fast,
                );
            }
            let drift = self.fall_special.drift;
            if !crate::physics::check_clamp_air_vel_x_dec(&mut self.physics, drift) {
                crate::physics::clamp_air_vel_x_stick_range(
                    &mut self.physics,
                    self.input.stick_x,
                    crate::physics::AIRDRIFT_STICK_MIN,
                    self.attributes.air_accel,
                    drift,
                );
                crate::physics::apply_air_friction(&mut self.physics, &self.attributes);
            }
        } else {
            if self.physics.is_fastfall {
                crate::physics::apply_fast_fall(&mut self.physics, &self.attributes);
            } else {
                crate::physics::apply_gravity_default(&mut self.physics, &self.attributes);
            }
            crate::physics::apply_air_drift(
                &mut self.physics,
                &self.attributes,
                self.input.stick_x,
            );
        }

        crate::model_pitch::after_air_physics(self);
        crate::thrown::damage_physics(self);
        crate::physics::update_damage_velocity(
            &mut self.physics,
            false,
            ssb_engine::math::Vec2::new(0.0, 1.0),
            0.0,
            self.attributes.traction,
        );
        let want = crate::physics::integrated_position(self.pos, &self.physics, false);
        (MapStep::Air, want)
    }

    /// The airborne `proc_map` from `from` (`coll_data.pos_prev`) to
    /// `want`, TopN after the position step.
    fn air_map_step<I, F>(&mut self, from: Vec3, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        // `ftCaptainSpecialHiProcMap` (`ftcaptainspecialhi.c:107-116`): a
        // falling Falcon Dive with flag 2 up only projects, then counts
        // flag 2 down.
        let dive_project = crate::captain::special_hi_projects(self);
        self.air_map_pass(from, want, surfaces);
        if dive_project {
            self.captain.dive_cliff_wait -= 1;
        }
    }

    /// `ftMarioSpecialHiProcPass` (`ftmariospecialhi.c:99`, Mario and Luigi)
    /// and `ftSamusSpecialHiProcPass` (`ftsamusspecialhi.c:37`): a falling
    /// Super Jump Punch or Screw Attack drops through a pass-through floor
    /// while the stick is below -44. The rising part projects
    /// (`mpCommonCheckFighterProject`, no pass proc) and stops on it.
    fn special_hi_drops_through(&self) -> bool {
        use crate::status::{AnyStatus, MarioStatus, SamusStatus};
        let falling = match self.status.status {
            AnyStatus::Mario(MarioStatus::SpecialHi | MarioStatus::SpecialAirHi) => {
                self.motion_script.flags[1] != 0 && self.physics.vel_air.y < 0.0
            }
            AnyStatus::Samus(SamusStatus::SpecialHi | SamusStatus::SpecialAirHi) => {
                self.physics.vel_air.y < 0.0
            }
            _ => false,
        };
        // `FTMARIO_SUPERJUMP_STICK_Y_UNK`, `FTSAMUS_SCREWATTACK_PASS_STICK_RANGE_MIN`.
        falling && self.input.stick_y < -44
    }

    fn air_map_pass<I, F>(&mut self, from: Vec3, want: Vec3, surfaces: &F)
    where
        F: crate::map::SurfaceSet<I>,
        I: IntoIterator<Item = crate::weapon::MapSurface>,
    {
        // `ftPikachuSpecialAirHiProcMap` (`ftpikachuspecialhi.c:216`).
        let pikachu_zip = self.status.status
            == crate::status::AnyStatus::Pikachu(crate::status::PikachuStatus::SpecialAirHi);
        if pikachu_zip {
            self.pikachu.pass_timer = self.pikachu.pass_timer.saturating_add(1);
        }
        let skip_pass = pikachu_zip && self.pikachu.pass_timer < 2
            || crate::ness::skip_pass(self)
            || self.status.status == crate::status::Status::FallSpecial
                && self.fall_special.is_allow_pass
                && self.input.stick_y < -44
            || self.special_hi_drops_through();
        let skip_pass = if self.status.status
            == crate::status::AnyStatus::Fox(crate::status::FoxStatus::SpecialAirHi)
        {
            self.fox_special_hi.pass_timer = self.fox_special_hi.pass_timer.saturating_add(1);
            skip_pass || self.fox_special_hi.pass_timer < 15
        } else {
            skip_pass
        };
        if matches!(
            self.status.status,
            crate::status::AnyStatus::Common(s) if crate::reaction::is_damage_air(s)
        ) {
            self.tick_damage_map(from, want, surfaces);
            return;
        }
        let cliff = crate::map::CliffQuery {
            enabled: crate::map::allows_cliff(self),
            facing: self.facing,
            wait: self.cliffcatch_wait,
            reach: self.cliff_reach,
            occupied: self.occupied_cliffs,
        };
        let result = crate::map::move_air_pushed(
            &self.coll,
            from,
            want,
            self.hazard.vel_push,
            crate::map::AirOptions {
                ignore_line: self.ignore_line,
                skip_pass,
                cliff,
                ceil_heavy: crate::map::is_ceil_heavy_status(self.status.status)
                    && self.physics.vel_air.y >= crate::map::CEILHEAVY_VEL_Y_MIN,
            },
            surfaces.borrowed(),
        );
        let moved = result.moved;
        self.map_contacts = result.contacts;
        self.pos.x = moved.pos.x;
        self.pos.z = moved.pos.z;

        if moved.floor.is_none() {
            self.pos.y = moved.pos.y;
            if let Some((line, corner)) = result.cliff {
                // `ftLinkSpecialAirHiProcMap` runs `proc_damage` before the
                // catch (`ftlinkspecialhi.c:299`).
                crate::link::on_damage(self);
                // `mpCommonRunFighterSpecialCollisions`' ledge catch
                // (`mpcommon.c:570`).
                self.landing_params();
                crate::status::set_cliff_catch(self, line, corner);
                return;
            }
            // A heavy ceiling bonk with no ledge and no floor:
            // `mpCommonProcFighterCliffFloorCeil` enters `StopCeil`; the
            // Yoshi Bomb's rise falls (`ftyoshispeciallw.c:67`); Link's
            // `mpCommonCheckFighterCeilHeavyCliff` runs `proc_damage`
            // (`ftlinkspecialhi.c:299`); the others only end the sweep.
            if result.ceil_stop {
                use crate::status::{AnyStatus as A, LinkStatus, YoshiStatus};
                match self.status.status {
                    s if crate::map::stops_at_ceil(s) => {
                        crate::reaction::set_stop_ceil(self);
                        self.floor = None;
                    }
                    A::Yoshi(YoshiStatus::SpecialLwStart | YoshiStatus::SpecialAirLwStart) => {
                        crate::yoshi::set_special_air_lw_loop(self);
                    }
                    A::Link(LinkStatus::SpecialAirHi) => crate::link::on_damage(self),
                    _ => {}
                }
                return;
            }
            crate::map::air_callback_at(self, want);
        }

        match moved.floor {
            Some(f) => {
                self.floor = Some(f);
                self.ignore_line = None;
                if crate::status::fox_fire_fox_floor_contact(self, f.normal, moved.pos.y) {
                    return;
                }
                // `ftFoxSpecialAirHiBoundProcMap` (`ftfoxspecialhi.c:442`):
                // `mpCommonSetFighterGround`, and the bound plays on.
                if self.status.status
                    == crate::status::AnyStatus::Fox(crate::status::FoxStatus::SpecialAirHiBound)
                {
                    self.land(moved.pos.y);
                    return;
                }
                if matches!(
                    self.status.status,
                    crate::status::AnyStatus::Donkey(
                        crate::status::DonkeyStatus::SpecialAirNStart
                            | crate::status::DonkeyStatus::SpecialAirNLoop
                            | crate::status::DonkeyStatus::SpecialAirNEnd
                            | crate::status::DonkeyStatus::SpecialAirNFull
                            | crate::status::DonkeyStatus::SpecialAirHi
                    )
                ) {
                    self.land(moved.pos.y);
                    crate::status::switch_donkey_special_ground(self);
                    return;
                }
                if crate::item_use::on_landing(self) {
                    self.pos.y = moved.pos.y;
                    // The hammer and shoot air `proc_map`s land through
                    // `mpCommonProcFighterLanding` (`mpcommon.c:535`) but
                    // switch without `Fighter::land`.
                    self.landing_params();
                    return;
                }
                if crate::status::mario_special_hi_on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::samus::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::link::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::yoshi::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::captain::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::kirby::on_landing(self, moved.pos.y)
                    || crate::pikachu::on_landing(self, moved.pos.y, f.normal)
                    || crate::purin::on_landing(self, moved.pos.y)
                    || crate::ness::on_landing(self, moved.pos.y, f.normal)
                {
                    return;
                }
                if crate::capture_kirby::on_landing(self, moved.pos.y, f.normal, want) {
                    self.floor = None;
                    return;
                }
                if crate::capture_yoshi::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::grab::on_landing(self, moved.pos.y) {
                    return;
                }
                if crate::reaction::on_landing(self, moved.pos.y) {
                    return;
                }
                if matches!(
                    self.status.status,
                    crate::status::AnyStatus::Common(s) if s.keeps_situation()
                ) {
                    // `mpCommonUpdateFighterKinetics` lands the fighter
                    // without leaving the hit reaction
                    // (`mpCommonSetFighterGround`).
                    self.land(moved.pos.y);
                    return;
                }
                // The landing status is chosen from the velocity *before*
                // `land` clears it — a fastfall still at terminal velocity on
                // contact is what earns the heavy landing. Landing mid-aerial
                // takes its own landing-lag status instead of the plain one —
                // `crate::status::set_landing_or_landing_air`.
                crate::status::set_landing_or_landing_air(self);
                self.land(moved.pos.y);
            }
            None => {
                self.pos.y = moved.pos.y;
                self.floor = None;
            }
        }
    }
}

/// The `proc_map` [`Fighter::tick_physics_map_procs`] runs after
/// `ftCommonDeadCheckInterruptCommon` (`ftmain.c:1829`), chosen by the
/// physics half.
#[derive(Debug, Clone, Copy, PartialEq)]
enum MapStep {
    /// No `proc_map` at all (the dead statuses, `Sleep`, `Entry`): no
    /// mask roll, no map stars.
    NoProc,
    /// No map step: the status placed TopN itself (the cliff hold).
    None,
    /// `mpCommonUpdateFighterProjectFloor` (the appear statuses): the
    /// floor under TopN for the shadow only.
    ProjectFloor,
    /// `ftCommonRebirthCommonProcMap`.
    Rebirth,
    /// Master Hand's own `proc_map`, from `pos_prev`.
    Boss,
    /// A held fighter's `proc_map` against its catcher's line.
    Held(crate::grab::HeldMap),
    /// The laid egg's airborne `proc_map` from Yoshi (`pos_prev`).
    EggLay,
    /// `ftCommonDokanWaitProcMap` / `DokanWalk`'s.
    Dokan,
    /// `mpCommonProcFighterProject` (Twister, barrel).
    Project,
    /// A grounded status on no line falls (`mpCommonSetFighterFallOnGroundBreak`).
    GroundBreak,
    /// The grounded `proc_map` on the floor it stood on.
    Ground(crate::ground::Standing),
    /// The airborne `proc_map`.
    Air,
    /// A grounded phase-2 cliff status on the cliff's line.
    CliffGround { line: u16, stop: bool },
    /// An airborne phase-2 cliff status.
    CliffAir,
}

impl MapStep {
    /// Whether the port's `proc_map` sweeps from where the physics half
    /// left TopN to a target, rather than working on TopN in place.
    fn sweeps(self) -> bool {
        matches!(
            self,
            MapStep::EggLay
                | MapStep::Project
                | MapStep::Ground(_)
                | MapStep::Air
                | MapStep::CliffGround { .. }
                | MapStep::CliffAir
        )
    }
}

/// What [`jostle`] reads of another fighter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct JostleBody {
    pub pos: Vec3,
    pub lr: f32,
    pub jostle_x: f32,
    pub jostle_width: f32,
    /// The floor line, when grounded.
    pub line: Option<u16>,
    /// `capture_gobj != NULL`.
    pub is_captured: bool,
}

impl JostleBody {
    pub fn of(f: &Fighter) -> Self {
        JostleBody {
            pos: f.pos,
            lr: f.facing.sign(),
            jostle_x: f.jostle_x,
            jostle_width: f.jostle_width,
            line: f.floor.map(|s| s.line).filter(|_| f.is_grounded()),
            is_captured: f.grab.capture.is_some(),
        }
    }
}

/// `ftMainProcUpdateInterrupt`'s jostle, after the status's interrupt and
/// outside hitlag: a grounded fighter overlapping another grounded fighter
/// on its floor line (each `jostle_width` either side of its position plus
/// `jostle_x` forward) is pushed 6.75 a frame apart, and 3 in depth.
/// `others` are the other fighters in link order, each with whether it
/// comes after this one (`is_check_self`).
pub fn jostle(f: &mut Fighter, others: &[(JostleBody, bool)]) {
    f.physics.vel_jostle_x = 0.0;
    f.physics.vel_jostle_z = 0.0;
    let Some(line) = f.floor.map(|s| s.line).filter(|_| f.is_grounded()) else {
        return;
    };
    if f.dokan.is_jostle_ignore {
        return;
    }
    let mut is_jostle = false;
    // A captured fighter takes the loop's `else` branch, as this one does.
    let mut passed_captured = false;
    for &(o, after_self) in others {
        if o.is_captured {
            passed_captured = true;
            continue;
        }
        let is_check_self = after_self || passed_captured;
        if o.line != Some(line) {
            continue;
        }
        let dist_x = (f.pos.x + f.jostle_x * f.facing.sign()) - (o.pos.x + o.jostle_x * o.lr);
        if dist_x.abs() >= f.jostle_width + o.jostle_width {
            continue;
        }
        is_jostle = true;
        let self_sign = if is_check_self { -1.0 } else { 1.0 };
        f.physics.vel_jostle_x += 6.75
            * if dist_x == 0.0 {
                self_sign
            } else if dist_x < 0.0 {
                -1.0
            } else {
                1.0
            };
        let dist_z = f.pos.z - o.pos.z;
        f.physics.vel_jostle_z += 3.0
            * if dist_z != 0.0 {
                if dist_z < 0.0 {
                    -1.0
                } else {
                    1.0
                }
            } else if dist_x == 0.0 {
                self_sign
            } else if dist_x < 0.0 {
                1.0
            } else {
                -1.0
            };
    }
    if !is_jostle && f.pos.z != 0.0 {
        f.physics.vel_jostle_z = if f.pos.z < 0.0 { 3.0 } else { -3.0 };
    }
}

/// `ftPhysicsSetGroundVelTransferAir`'s depth: the jostle's push, kept
/// from crossing the plane in one step and within ±60.
fn ground_vel_z(z: f32, jostle_z: f32, ground_z: f32) -> f32 {
    let mut v = jostle_z;
    if (jostle_z > 0.0 && z < 0.0 && z + v > 0.0) || (v < 0.0 && z > 0.0 && z + v < 0.0) {
        v = -z;
    }
    if v > 0.0 && z + v > 60.0 {
        v = 60.0 - z;
    } else if v < 0.0 && z + v < -60.0 {
        v = -60.0 - z;
    }
    v + ground_z
}

#[cfg(test)]
#[path = "physics_map_tests.rs"]
mod physics_map_tests;

#[cfg(test)]
#[path = "proc_physics_tests.rs"]
mod proc_physics_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// The ROM tables equal the decomp's initialisers (ftdisplaymain.c:38,
    /// ftparam.c:15): two readings (D-034).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_shuffle_tables_match_the_decomp() {
        let decomp = [
            [(0.0, -100.0), (0.0, -50.0), (0.0, 100.0), (0.0, 50.0)],
            [(0.0, -20.0), (15.0, 5.0), (-15.0, 5.0), (0.0, 0.0)],
        ];
        for (row, electric) in [(0, false), (1, true)] {
            for (i, &(x, y)) in decomp[row].iter().enumerate() {
                assert_eq!(shuffle_position(electric, i), Vec2::new(x, y));
            }
        }
        assert_eq!(*crate::d_arrays::FT_PARAM_SHUFFLE_FRAME_INDEX_MAX, [4, 3]);
    }

    #[test]
    fn a_spawn_at_or_right_of_centre_faces_left() {
        assert_eq!(Facing::at_spawn_x(0.0), Facing::Left);
        assert_eq!(Facing::at_spawn_x(1110.0), Facing::Left);
        assert_eq!(Facing::at_spawn_x(-1397.0), Facing::Right);
    }

    #[test]
    fn joint_offset_uses_rotated_and_scaled_axes() {
        let mut fighter = Fighter::new(FighterKind::Mario, 0, 3);
        fighter.joint_transforms[28] = Some(JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -2.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(2.0, 0.0, 0.0),
            ],
            origin: Vec3::new(100.0, 200.0, 30.0),
        });
        assert_eq!(
            fighter.joint_world(28, Vec3::new(10.0, 20.0, 30.0)),
            Vec3::new(160.0, 220.0, 10.0)
        );
    }

    #[test]
    fn roster_ordinals_match_the_original_enum() {
        assert_eq!(FighterKind::Mario as u8, 0);
        assert_eq!(FighterKind::Ness as u8, 11);
        assert_eq!(FighterKind::Boss as u8, 12);
        assert_eq!(FighterKind::PolyMario as u8, 14);
        assert_eq!(FighterKind::GiantDonkey as u8, 26);
    }

    #[test]
    fn twelve_playable_characters() {
        assert_eq!(FighterKind::PLAYABLE.len(), 12);
        for f in FighterKind::PLAYABLE {
            assert!(f.is_playable(), "{}", f.name());
            assert!(!f.is_polygon());
        }
    }

    #[test]
    fn polygon_fighters_map_back_to_their_base_character() {
        assert_eq!(
            FighterKind::PolyMario.polygon_base(),
            Some(FighterKind::Mario)
        );
        assert_eq!(
            FighterKind::PolyNess.polygon_base(),
            Some(FighterKind::Ness)
        );
        assert_eq!(FighterKind::Mario.polygon_base(), None);
        assert_eq!(FighterKind::Boss.polygon_base(), None);
    }

    #[test]
    fn every_fighter_has_a_distinct_name() {
        let all = FighterKind::PLAYABLE;
        for (i, a) in all.iter().enumerate() {
            for b in &all[i + 1..] {
                assert_ne!(a.name(), b.name());
            }
        }
    }

    #[test]
    fn facing_sign_flips() {
        assert_eq!(Facing::Right.sign(), 1.0);
        assert_eq!(Facing::Left.sign(), -1.0);
        assert_eq!(Facing::Right.flipped(), Facing::Left);
    }

    #[test]
    fn hitlag_freezes_movement_entirely() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.physics.vel_air = Vec3::new(5.0, -5.0, 0.0);
        f.hitlag = 3;

        let before = f.pos;
        f.integrate();
        assert_eq!(f.pos, before, "hitlag must freeze position");

        // Tick it out, then movement resumes.
        for _ in 0..3 {
            f.tick_timers();
        }
        assert!(!f.is_in_hitlag());
        f.integrate();
        assert_eq!(f.pos, Vec3::new(5.0, -5.0, 0.0));
    }

    #[test]
    fn tick_timers_reports_the_frame_hitlag_ends() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.hitlag = 2;
        assert!(!f.tick_timers());
        assert!(f.tick_timers(), "should report the ending frame");
        assert!(!f.tick_timers());
    }

    #[test]
    fn hitstun_only_counts_down_outside_hitlag() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.hitlag = 2;
        f.hitstun = 10;
        f.tick_timers();
        assert_eq!(f.hitstun, 10, "hitstun is paused during hitlag");
        // The frame hitlag ends runs `proc_update`, which counts hitstun.
        f.tick_timers();
        assert_eq!(f.hitstun, 9);
    }

    #[test]
    fn hitstun_ending_leaves_the_damage_velocity_alone() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.hitstun = 1;
        f.physics.vel_knockback = Vec3::new(17.0, 0.0, 0.0);
        f.tick_timers();
        assert_eq!(f.hitstun, 0);
        assert_eq!(f.physics.vel_knockback, Vec3::new(17.0, 0.0, 0.0));
    }

    /// `ftMarioSpecialHiProcPass` / `ftSamusSpecialHiProcPass`: a falling Super
    /// Jump Punch (Mario, Luigi) or Screw Attack drops through a pass floor
    /// below stick -44 and lands on it at -44; Super Jump Punch before its
    /// flag 1 projects instead (no pass proc).
    #[test]
    fn falling_up_specials_drop_through_pass_floors_below_stick_minus_44() {
        use crate::status::{AnyStatus, MarioStatus, SamusStatus, StatusTiming};
        use crate::weapon::{MapSurface, MapSurfaceKind, SurfaceTopology};
        let floor = MapSurface {
            motion: None,
            kind: MapSurfaceKind::Floor,
            segment: Segment {
                x1: -100,
                y1: 0,
                x2: 100,
                y2: 0,
                flags: crate::collision::flags::PASS,
            },
            topology: Some(SurfaceTopology {
                line: 3,
                point: 0,
                segments: 1,
                vertex1: 6,
                vertex2: 7,
            }),
        };
        let surfaces = || [floor];
        let make = |kind, s, flag1: u8, stick_y: i8| {
            let mut f = Fighter::new(kind, 0, 3);
            f.coll = crate::ground::BodyColl {
                top: 20.0,
                center: 10.0,
                bottom: 0.0,
                width: 10.0,
            };
            crate::status::set_any_status(&mut f, s, 0.0, StatusTiming::unknown());
            f.situation = Situation::Air;
            f.pos = Vec3::new(0.0, 10.0, 0.0);
            f.physics.vel_air = Vec3::new(0.0, -20.0, 0.0);
            f.motion_script.flags[1] = flag1.into();
            f.input.stick_y = stick_y;
            f
        };
        for (kind, s) in [
            (
                FighterKind::Mario,
                AnyStatus::Mario(MarioStatus::SpecialAirHi),
            ),
            (
                FighterKind::Luigi,
                AnyStatus::Mario(MarioStatus::SpecialAirHi),
            ),
            (
                FighterKind::Samus,
                AnyStatus::Samus(SamusStatus::SpecialAirHi),
            ),
        ] {
            let mut drops = make(kind, s, 1, -45);
            let from = drops.pos;
            drops.air_map_pass(from, Vec3::new(0.0, -10.0, 0.0), &surfaces);
            assert_eq!(drops.pos.y, -10.0, "{kind:?} drops through");
            let mut lands = make(kind, s, 1, -44);
            lands.air_map_pass(from, Vec3::new(0.0, -10.0, 0.0), &surfaces);
            assert_eq!(lands.pos.y, 0.0, "{kind:?} lands");
        }
        let early = make(
            FighterKind::Mario,
            AnyStatus::Mario(MarioStatus::SpecialAirHi),
            0,
            -80,
        );
        assert!(!early.special_hi_drops_through());
    }

    #[test]
    fn landing_transfers_air_momentum_and_resets_jumps() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.physics.vel_air = Vec3::new(1.2, -3.0, 0.0);
        f.physics.jumps_used = 2;
        f.physics.is_fastfall = true;

        f.land(10.0);

        assert!(f.is_grounded());
        assert_eq!(f.pos.y, 10.0);
        assert_eq!(f.physics.vel_ground.x, 1.2);
        // `mpCommonSetFighterGround` leaves `vel_air` to the next ground
        // transfer (RE-503: the N64 keeps -48.09 on Fox's landing frame).
        assert_eq!(f.physics.vel_air, Vec3::new(1.2, -3.0, 0.0));
        assert_eq!(f.physics.jumps_used, 0);
        assert!(!f.physics.is_fastfall);
    }

    #[test]
    fn depth_axis_stays_within_bounds_under_sustained_push() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.physics.vel_air.z = 20.0;
        for _ in 0..20 {
            f.integrate();
        }
        assert_eq!(f.pos.z, crate::physics::Z_LIMIT);
    }

    /// Dream Land's main platform, as it really is in the pack: level at
    /// y 0 from x -2318 to 2318, ledge-grabbable and solid.
    fn dream_land() -> [(u16, Segment); 1] {
        [(
            0,
            Segment {
                x1: -2318,
                y1: 0,
                x2: 2318,
                y2: 0,
                flags: collision::flags::CLIFF,
            },
        )]
    }

    #[test]
    fn a_spawn_is_placed_on_the_stage_below_it() {
        // Spawns sit a few units above their surface (RE-030).
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(-1000.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        assert_eq!(f.pos.y, 0.0);
        assert!(f.is_grounded());
        assert!(f.floor.expect("a floor").grabbable());
    }

    #[test]
    fn a_spawn_over_nothing_is_reported_rather_than_guessed() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(9000.0, 4.0, 0.0);
        assert!(!f.place_on_stage(dream_land()));
        assert!(!f.is_grounded());
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_fighter_dropped_onto_a_stage_lands_and_stays_put() {
        // The property the whole vertical slice rests on. Falling for a second
        // and then standing for a second must end exactly on the surface, with
        // no drift and no re-landing.
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(0.0, 100.0, 0.0);

        let mut landed_on = None;
        for tick in 0..120 {
            f.tick(dream_land);
            if f.is_grounded() && landed_on.is_none() {
                landed_on = Some(tick);
            }
        }
        assert!(landed_on.is_some(), "never reached the stage");
        assert_eq!(f.pos.y, 0.0, "settled exactly on the surface");
        assert_eq!(f.physics.vel_air, Vec3::ZERO);
        assert!(f.is_grounded(), "did not bounce back off");
    }

    #[test]
    fn a_grounded_fighter_does_not_fall_through_its_own_floor() {
        // Gravity must not be applied while grounded: this is the failure that
        // would look like a fighter slowly sinking into the stage.
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(500.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        for _ in 0..600 {
            f.tick(dream_land);
        }
        assert_eq!(f.pos, Vec3::new(500.0, 0.0, 0.0));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn sliding_off_the_edge_leaves_the_ground() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(2300.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        // A push toward the ledge, faster than friction can stop. Facing
        // away: facing the ledge, Wait would teeter at it
        // (`mpCommonProcFighterOnCliffEdge`).
        f.facing = Facing::Left;
        f.physics.vel_ground.x = 30.0;
        for _ in 0..30 {
            f.tick(dream_land);
        }
        assert!(!f.is_grounded(), "walked off Dream Land's right ledge");
        assert!(f.floor.is_none());
        assert!(f.pos.y < 0.0, "and started falling");
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn hitlag_freezes_a_fighter_in_mid_air() {
        // A fighter frozen by a hit must not fall during the freeze; that is
        // what gives a hit its weight.
        //
        // `ftMain` decrements the counter and *then* gates physics on it
        // reaching zero, so the tick that ends hitlag already moves: ten
        // frames of hitlag freeze nine.
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(0.0, 500.0, 0.0);
        f.hitlag = 10;
        let held = f.pos;
        for _ in 0..9 {
            f.tick(dream_land);
        }
        assert_eq!(f.pos, held);
        f.tick(dream_land);
        assert!(f.pos.y < held.y, "and resumes falling on the tick it ends");
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn ice_lets_a_fighter_slide_further_than_common_ground() {
        // The only thing a floor's material does is scale traction.
        let slide = |material: u16| {
            let seg = [(
                0,
                Segment {
                    x1: -2318,
                    y1: 0,
                    x2: 2318,
                    y2: 0,
                    flags: material,
                },
            )];
            let mut f = Fighter::new(FighterKind::Mario, 0, 3);
            f.pos = Vec3::new(0.0, 4.0, 0.0);
            f.place_on_stage(seg);
            f.physics.vel_ground.x = 10.0;
            for _ in 0..60 {
                f.tick(|| seg);
            }
            f.pos.x
        };
        // Material 3 has a quarter of the common material's friction.
        assert!(
            slide(3) > slide(0),
            "material 3 is the slippery one in dMPCollisionMaterialFrictions"
        );
    }

    /// Holds a controller input for one frame and ticks against Dream Land.
    fn step(f: &mut Fighter, x: i8, y: i8) {
        let input = ControllerState {
            stick_x: x,
            stick_y: y,
            ..Default::default()
        };
        f.set_input(input, false, false);
        f.tick(dream_land);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_fighter_walks_along_the_stage_and_stops_when_the_stick_is_released() {
        use crate::status::Status;

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(0.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_wait(&mut f);

        // Ease the stick out so this is a walk and not a dash.
        for _ in 0..8 {
            step(&mut f, 30, 0);
        }
        assert!(f.status.status.is_walk(), "{:?}", f.status.status);
        assert!(f.pos.x > 0.0, "should have moved forward");
        assert_eq!(f.pos.y, 0.0, "and stayed on the floor");
        assert_eq!(f.facing, Facing::Right);

        // Release: the fighter waits and slides to a stop under traction.
        let walked_to = f.pos.x;
        for _ in 0..60 {
            step(&mut f, 0, 0);
        }
        assert_eq!(f.status.status, Status::Wait);
        assert_eq!(f.physics.vel_ground.x, 0.0);
        assert!(f.pos.x > walked_to, "momentum carries a little further");
        assert_eq!(f.pos.y, 0.0);
    }

    /// `HammerWalk` runs `ftCommonWalkProcPhysics` like a walk, on the
    /// facing-relative velocity: after the hammer turn a left push walks
    /// left (it walked right whatever the facing).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_hammer_walk_goes_the_way_the_stick_points() {
        use crate::status::{AnyStatus, Status};
        for x in [-60i8, 60] {
            let mut f = Fighter::new(FighterKind::Mario, 0, 3);
            f.pos = Vec3::new(0.0, 4.0, 0.0);
            assert!(f.place_on_stage(dream_land()));
            crate::item_use::hammer_wait(&mut f);
            let mut walked = 0;
            for _ in 0..60 {
                let before = f.pos.x;
                step(&mut f, x, 0);
                if f.status.status == AnyStatus::Common(Status::HammerWalk) {
                    walked += 1;
                    assert!(
                        (f.pos.x - before) * f32::from(x).signum() > 0.0,
                        "stick {x}: x {before} -> {}",
                        f.pos.x
                    );
                }
            }
            assert!(walked > 30, "stick {x}: {walked} walk frames");
            let facing = if x < 0 { Facing::Left } else { Facing::Right };
            assert_eq!(f.facing, facing);
            assert!(f.pos.x * f32::from(x).signum() > 0.0, "x {}", f.pos.x);
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_harder_push_walks_faster() {
        let mut slow = Fighter::new(FighterKind::Mario, 0, 3);
        let mut fast = Fighter::new(FighterKind::Mario, 0, 3);
        for f in [&mut slow, &mut fast] {
            f.pos = Vec3::new(0.0, 4.0, 0.0);
            assert!(f.place_on_stage(dream_land()));
            crate::status::set_wait(f);
        }
        for _ in 0..20 {
            step(&mut slow, 30, 0);
            step(&mut fast, 80, 0);
        }
        assert!(
            fast.pos.x > slow.pos.x,
            "fast {} vs slow {}",
            fast.pos.x,
            slow.pos.x
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_fighter_jumps_off_the_stage_and_lands_back_on_it() {
        use crate::status::Status;

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(0.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_wait(&mut f);

        // Flick up. Entering jumpsquat takes the frame the input arrives on,
        // then Mario's `kneebend_anim_length` of 3 elapse before takeoff.
        step(&mut f, 0, 80);
        assert_eq!(f.status.status, Status::KneeBend);

        let mut squat_frames = 0;
        while f.is_grounded() && squat_frames < 10 {
            step(&mut f, 0, 80);
            squat_frames += 1;
        }
        assert_eq!(squat_frames, 3, "Mario's jumpsquat is 3 frames");
        assert!(f.pos.y > 0.0);

        let mut peak = f.pos.y;
        let mut landed = None;
        for tick in 0..200 {
            step(&mut f, 0, 0);
            peak = peak.max(f.pos.y);
            if f.is_grounded() {
                landed = Some(tick);
                break;
            }
        }
        let airtime = landed.expect("never came back down") + 1;
        // Mario is 320 units tall (his collision diamond's `top`), so a full
        // hop clearing ~1360 is a little over four times his own height, in
        // the air for about 1.2 seconds. That is the floaty jump Smash 64
        // actually has, and it falls out of the extracted numbers alone:
        // `80 * 0.7 + 26 = 82` initial velocity against gravity 2.4.
        assert!(
            (1300.0..1450.0).contains(&peak),
            "full hop peaked at {peak}, expected ~1360"
        );
        assert!(
            peak > 4.0 * f.coll.top.max(320.0),
            "should clear his own height several times over"
        );
        assert!(
            (65..85).contains(&airtime),
            "airtime {airtime} frames, expected ~74"
        );
        assert_eq!(f.pos.y, 0.0, "landed back exactly on the floor");
        assert_eq!(f.status.status, Status::LandingLight);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_double_jump_goes_higher_than_a_single_one() {
        let apex = |double: bool| {
            let mut f = Fighter::new(FighterKind::Mario, 0, 3);
            f.pos = Vec3::new(0.0, 4.0, 0.0);
            f.place_on_stage(dream_land());
            crate::status::set_wait(&mut f);
            // Entry frame plus Mario's three frames of jumpsquat.
            for _ in 0..4 {
                step(&mut f, 0, 80);
            }
            let mut peak = f.pos.y;
            let mut jumped_again = false;
            for _ in 0..200 {
                // Release, then flick up again at the top of the first jump.
                let up = double && !jumped_again && f.physics.vel_air.y < 0.0;
                if up {
                    step(&mut f, 0, 0);
                    step(&mut f, 0, 80);
                    jumped_again = true;
                } else {
                    step(&mut f, 0, 0);
                }
                peak = peak.max(f.pos.y);
                if f.is_grounded() {
                    break;
                }
            }
            peak
        };
        let single = apex(false);
        let double = apex(true);
        assert!(double > single, "double {double} vs single {single}");
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn walking_off_the_edge_falls_rather_than_staying_in_a_walk() {
        use crate::status::Status;

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        // Dream Land's main platform ends at x = 2318.
        f.pos = Vec3::new(2300.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_wait(&mut f);

        // A full push: short of 60 the walk teeters at the end instead
        // (`mpCommonCheckSetFighterCliffEdge`).
        for _ in 0..40 {
            step(&mut f, 80, 0);
            if !f.is_grounded() {
                break;
            }
        }
        assert!(!f.is_grounded(), "should have walked off the end");
        assert!(f.pos.x > 2318.0);
        assert_eq!(f.status.status, Status::Fall);
    }

    /// `LandingAir{N,F,B,Hi,Lw,Null}`'s `proc_map` is
    /// `mpCommonProcFighterOnCliffEdge` (`ftcommonstatus.h` 214-219): an
    /// aerial's landing lag sliding to the floor's end teeters there.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn an_aerial_landing_sliding_to_the_end_teeters() {
        use crate::status::Status;

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(2290.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_status(
            &mut f,
            Status::LandingAirN,
            0.0,
            crate::status::StatusTiming::unknown(),
        );
        f.physics.vel_ground.x = 40.0;
        for _ in 0..4 {
            step(&mut f, 0, 0);
            if f.status.status != Status::LandingAirN {
                break;
            }
        }
        assert_eq!(f.status.status, Status::Ottotto);
        assert!(f.is_grounded());
        assert_eq!(f.pos.x, 2318.0 - 40.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_slow_walk_teeters_40_units_in_from_the_end() {
        use crate::status::Status;

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(2200.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_wait(&mut f);
        for _ in 0..60 {
            step(&mut f, 30, 0);
            if f.status.status == Status::Ottotto {
                break;
            }
        }
        assert_eq!(f.status.status, Status::Ottotto);
        assert!(f.is_grounded());
        // Dream Land's main platform ends at x = 2318.
        assert_eq!(f.pos.x, 2318.0 - 40.0);
        assert_eq!(f.physics.vel_ground.x, 0.0);
        // A push short of 60 keeps teetering; the clip ends in OttottoWait.
        for _ in 0..120 {
            step(&mut f, 30, 0);
        }
        assert_eq!(f.status.status, Status::OttottoWait);
        assert_eq!(f.pos.x, 2318.0 - 40.0);
        // A full push walks off.
        for _ in 0..40 {
            step(&mut f, 80, 0);
            if !f.is_grounded() {
                break;
            }
        }
        assert_eq!(f.status.status, Status::Fall);
    }

    /// `mpCommonSetFighterFallOnEdgeBreak` (`MAP_PROC_TYPE_STOPEDGE`): a
    /// jab or a tilt carried to the floor's end stops on it, as
    /// Kirby's getup roll does on the N64 (RE-524). (The roll's speed is
    /// its animation's root motion, which this fixture does not play.)
    #[test]
    fn a_jab_or_a_tilt_stops_at_the_floors_end() {
        use crate::status::{Status, StatusTiming};

        for status in [Status::Attack11, Status::AttackS3] {
            let mut f = Fighter::new(FighterKind::Mario, 0, 3);
            f.pos = Vec3::new(2300.0, 4.0, 0.0);
            assert!(f.place_on_stage(dream_land()));
            f.facing = Facing::Right;
            crate::status::set_status(&mut f, status, 0.0, StatusTiming::unknown());
            for _ in 0..3 {
                f.physics.vel_ground.x = 30.0;
                step(&mut f, 0, 0);
            }
            assert!(f.is_grounded(), "{status:?}");
            assert_eq!(f.status.status, status);
            // Dream Land's main platform ends at x = 2318.
            assert_eq!(f.pos.x, 2318.0, "{status:?}");
        }
    }

    /// `ftMarioSpecialHiProcMap` and `ftSamusSpecialHiProcMap`: still on
    /// the ground, the up special runs `mpCommonSetFighterFallOnEdgeBreak`
    /// (`ftmariospecialhi.c:130`, `ftsamusspecialhi.c:68`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_grounded_up_special_stops_at_the_floors_end() {
        use crate::status::{AnyStatus, MarioStatus, SamusStatus, StatusTiming};

        for (kind, status) in [
            (FighterKind::Samus, AnyStatus::Samus(SamusStatus::SpecialHi)),
            (FighterKind::Mario, AnyStatus::Mario(MarioStatus::SpecialHi)),
            (FighterKind::Luigi, AnyStatus::Mario(MarioStatus::SpecialHi)),
        ] {
            let mut f = Fighter::new(kind, 0, 3);
            f.pos = Vec3::new(2300.0, 4.0, 0.0);
            assert!(f.place_on_stage(dream_land()));
            f.facing = Facing::Right;
            crate::status::set_any_status(&mut f, status, 0.0, StatusTiming::unknown());
            // Mario's ground phase moves by TransN, Samus's by friction.
            for _ in 0..3 {
                f.physics.vel_ground.x = 30.0;
                f.set_root_motion(crate::physics::RootMotion {
                    delta: Vec3::new(0.0, 0.0, 30.0),
                    ..Default::default()
                });
                step(&mut f, 0, 0);
            }
            assert!(f.is_grounded(), "{kind:?}");
            assert_eq!(f.status.status, status, "{kind:?}");
            assert_eq!(f.pos.x, 2318.0, "{kind:?}");
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn landing_keeps_the_horizontal_momentum_a_jump_carried() {
        // Entering the landing status transfers air velocity to ground
        // velocity, and so does `land`. Doing both would zero it, and the
        // symptom would be a fighter that lands from a moving jump and stops
        // dead -- which looks like a physics bug and is an ordering one.
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.pos = Vec3::new(0.0, 4.0, 0.0);
        assert!(f.place_on_stage(dream_land()));
        crate::status::set_wait(&mut f);

        // Jump forward, holding the stick so the jump carries speed.
        for _ in 0..4 {
            step(&mut f, 60, 80);
        }
        assert!(!f.is_grounded());
        assert!(f.physics.vel_air.x > 0.0, "the jump should carry forward");

        let mut airborne = 0;
        while !f.is_grounded() && airborne < 200 {
            step(&mut f, 60, 0);
            airborne += 1;
        }
        assert!(f.is_grounded(), "never landed");
        assert!(
            f.physics.vel_ground.x > 0.0,
            "landed with {} ground velocity; momentum was lost",
            f.physics.vel_ground.x
        );
    }

    /// `ftMainProcUpdateInterrupt`: a held R reads as A + Z to the status machine,
    /// so pressing R alone taps both.
    #[test]
    fn r_trigger_holds_a_and_z() {
        use ssb_engine::input::N64Buttons;
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.set_input(ControllerState::default(), false, false);
        f.set_input(
            ControllerState {
                buttons: N64Buttons(N64Buttons::R),
                ..Default::default()
            },
            false,
            false,
        );
        let taps = f.button_tap();
        assert!(taps.contains(N64Buttons::A) && taps.contains(N64Buttons::Z));
        assert!(taps.contains(N64Buttons::R));
    }
}
