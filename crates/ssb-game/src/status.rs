//! The fighter status machine, ported from `src/ft/ftcommon/`.
//!
//! A fighter is always in exactly one *status*. The status decides which
//! physics run, which inputs are listened to, and which other statuses can be
//! entered — the original splits this into four callbacks per status
//! (`proc_update`, `proc_interrupt`, `proc_physics`, `proc_map`) and this
//! module is the movement subset of those.
//!
//! ## The interrupt chain is an ordered list, not a match
//!
//! `ftCommonGroundCheckInterrupt` is a macro of nineteen `||`-chained checks,
//! each of which *sets a status as a side effect* and returns whether it did.
//! The order is the priority order, and it is load-bearing: jumpsquat is
//! tested before dash, dash before squat, squat before turn, turn before walk.
//! Hold down-and-forward on the frame you tap and you get a jumpsquat, not a
//! dash, because of where those two sit in the list. [`ground_interrupt`]
//! preserves the order for the checks that are ported.
//!
//! ## `tap_stick_x` is a counter, not an edge
//!
//! This is the single most important thing in the input model, and it is not
//! what "tap" suggests. `ftMainProcessInput` keeps a per-axis counter that
//! **resets to 1 on the frame the stick crosses ±20**, increments while it
//! stays outside, and is pinned to 254 whenever it is inside. A dash needs
//! `|stick_x| >= 56 && tap_stick_x < 3`.
//!
//! So the window is measured from the *deadzone* crossing at 20, not from
//! reaching the action's own threshold at 56. Flick from neutral and you cross
//! 20 and 56 on the same frame, so `tap_stick_x == 1` and you dash. Roll the
//! stick out slowly and you cross 20 several frames before 56, the counter is
//! past 3 by then, and you walk instead. That is the whole tap-vs-tilt
//! distinction, and it falls out of one counter rather than any explicit
//! gesture recognition.
//!
//! ## What is not here
//!
//! Attacks, specials, grabs, shields, taunts, ledges, damage and item states.
//! Each is a status in the same table with the same shape, but none of the
//! systems they need (hitboxes, movesets, items) exist yet.
//!
//! Statuses also cannot *time out* where the original ends them on the
//! animation running out, because animation data is not extracted — see
//! [`StatusTiming`].

use ssb_engine::input::N64Buttons;
use ssb_engine::math::{f_clc_dtor32, f_cst_dtor32, Vec2, Vec3};

#[cfg(test)]
use crate::collision;
use crate::collision::Segment;
use crate::fighter::{Facing, Fighter, Situation};
use crate::physics::{self, PhysicsAttributes, PhysicsState};

/// Maximum control-stick deflection — `I_CONTROLLER_RANGE_MAX`.
pub const STICK_MAX: i32 = 80;

/// Deflection at which the tap counters start counting, from
/// `ftMainProcessInput`. Not a per-action threshold: every action's tap window
/// is measured from this crossing.
pub const STICK_DEADZONE: i32 = 20;

/// What the tap counters are pinned to while the stick is centred —
/// `FTINPUT_STICKBUFFER_TICS_MAX`. Any `tap < n` test fails at this value.
pub const STICKBUFFER_MAX: u8 = u8::MAX - 1;
/// `FTINPUT_ZTRIGLAST_TICS_MAX` (`U16_MAX + 1`): `tics_since_last_z` with no
/// recent Z tap.
pub const ZTRIGLAST_TICS_MAX: u32 = 65536;
/// `FTCOMMON_ATTACKAIR_SMOOTHLANDING_TICS_MAX`: a Z tap this recent cancels
/// an aerial's landing lag.
pub const ATTACKAIR_SMOOTHLANDING_TICS_MAX: u32 = 10;
/// `FTCOMMON_ATTACKAIR_SKIPLANDING_VEL_Y_MAX`.
pub const ATTACKAIR_SKIPLANDING_VEL_Y_MAX: f32 = -20.0;

/// Stick deflection required for the fastest walk — `FTCOMMON_WALKFAST_STICK_RANGE_MIN`.
pub const WALKFAST_STICK_MIN: i32 = 62;
/// Stick deflection required for a medium walk.
pub const WALKMIDDLE_STICK_MIN: i32 = 26;
/// Deflection *against* the facing direction that starts a turn.
pub const TURN_STICK_MIN: i32 = -20;
/// Frames within which a stick crossing counts as a dash input.
pub const DASH_BUFFER_TICS_MAX: u8 = 3;
/// Deflection required for a dash, on top of being inside the tap window.
pub const DASH_STICK_MIN: i32 = 56;
/// Frames into a dash before its deceleration begins.
pub const DASH_DECELERATE_BEGIN: f32 = 7.0;
/// What a dash keeps of its ground speed when its animation ends
/// (`ftCommonDashProcUpdate`).
pub const DASH_END_VEL_MUL: f32 = 0.75;
/// Deflection needed to hold a run.
pub const RUN_STICK_MIN: i32 = 50;
/// `FTCOMMON_TURNRUN_STICK_RANGE_MIN`.
pub const TURNRUN_STICK_MIN: i32 = -30;
/// Frames within which an upward stick crossing counts as a jump input.
pub const KNEEBEND_BUFFER_TICS_MAX: u8 = 3;
/// Upward deflection that starts a jumpsquat from a standing state.
pub const KNEEBEND_STICK_MIN: i32 = 53;
/// Upward deflection that starts a jumpsquat out of a run. Lower than the
/// standing threshold, so a running fighter jumps more readily.
pub const KNEEBEND_RUN_STICK_MIN: i32 = 44;
/// Stick X, relative to facing, below which a jump goes backward.
pub const KNEEBEND_JUMP_F_OR_B_RANGE: i32 = -10;
/// Frames of jumpsquat within which releasing the jump button short-hops.
///
/// Smash 64 buffers the whole jumpsquat, unlike Melee where only the last
/// frame's button state matters.
pub const KNEEBEND_SHORTHOP_FRAMES: f32 = 3.0;
/// Jump forces for a button jump, from `FTCOMMON_KNEEBEND_BUTTON_*`.
pub const KNEEBEND_BUTTON_SHORT_FORCE: f32 = 9.0;
pub const KNEEBEND_BUTTON_LONG_FORCE: f32 = 17.0;
pub const KNEEBEND_BUTTON_SHORT_MIN: f32 = 36.0;
pub const KNEEBEND_BUTTON_LONG_MIN: f32 = 63.0;
pub const KNEEBEND_BUTTON_HEIGHT_CLAMP: f32 = 77.0;
/// Downward deflection that squats, and the window it must arrive in.
pub const SQUAT_STICK_MIN: i32 = -53;
/// `FTCOMMON_SQUAT_PASS_WAIT`.
pub const SQUAT_PASS_WAIT: i32 = 3;
pub const SQUAT_BUFFER_TICS_MAX: u8 = 4;
/// Downward deflection that drops through a passable floor.
pub const PASS_STICK_MIN: i32 = -53;
pub const PASS_BUFFER_TICS_MAX: u8 = 4;
/// `FTCOMMON_SPECIALHI_STICK_RANGE_MIN` — holding this much up while tapping
/// B selects a fighter's up-special from either standard interrupt chain.
pub const SPECIALHI_STICK_MIN: i32 = 53;
/// `FTCOMMON_SPECIALN_TURN_STICK_RANGE_MIN` — a neutral-B reverses Mario
/// when the stick is held this far behind his current facing.
pub const SPECIALN_TURN_STICK_MIN: i32 = -20;
/// The ROM-verified Fireball ground and air figatree duration (files 635 and
/// 636). The shared motion script emits its weapon event at frame 16.
pub const MARIO_FIREBALL_LENGTH_FRAMES: f32 = 46.0;
pub const MARIO_FIREBALL_SPAWN_FRAME: f32 = 16.0;
/// The frame Mario's Super Jump Punch script raises motion flags 1 and 2
/// (TransN's launch and the facing pick), its setter having played frame
/// 1; the N64 launches on it (RE-468). The statuses read the flags; these
/// pin the scripts in tests.
pub const MARIO_SUPERJUMP_LAUNCH_FRAME: f32 = 6.0;
/// Luigi's: the same events, one frame later.
pub const LUIGI_SUPERJUMP_LAUNCH_FRAME: f32 = 7.0;

/// The ROM-verified Super Jump Punch figatree duration. Its motion-event
/// script ends after 27 frames, but `ftMarioSpecialHiProcUpdate` waits for
/// the 40-frame skeleton animation itself to end before entering FallSpecial.
pub const MARIO_SUPERJUMP_LENGTH_FRAMES: f32 = 40.0;
/// `FTMARIO_SUPERJUMP_AIR_DRIFT` and `_LANDING_LAG` from `ftmario.h`.
pub const MARIO_SUPERJUMP_AIR_DRIFT: f32 = 0.6;
pub const MARIO_SUPERJUMP_LANDING_LAG: f32 = 0.28;
/// `FTMARIO_SUPERJUMP_STICK_RANGE_MIN` and the narrower post-launch facing
/// threshold in `ftMarioSpecialHiProcInterrupt`.
pub const MARIO_SUPERJUMP_TURN_STICK_MIN: i32 = 50;
pub const MARIO_SUPERJUMP_FACING_STICK_MIN: i32 = 20;
/// `FTCOMMON_SPECIALLW_STICK_RANGE_MIN` — holding this much down while
/// tapping B selects Mario's Tornado.
pub const SPECIALLW_STICK_MIN: i32 = -53;
pub const MARIO_TORNADO_VEL_X_GROUND: f32 = 0.025;
pub const MARIO_TORNADO_VEL_X_AIR: f32 = 0.03;
pub const MARIO_TORNADO_VEL_X_CLAMP: f32 = 17.0;
pub const MARIO_TORNADO_VEL_Y_CLAMP: f32 = 40.0;
pub const MARIO_TORNADO_VEL_Y_BASE: f32 = 15.0;
pub const MARIO_TORNADO_VEL_Y_TAP: f32 = 22.0;
/// The ground and air scripts both set flags 1/2 and clear flag 3 after the
/// thirteenth one-frame pulse, at frame 43.
pub const MARIO_TORNADO_FINISH_FRAME: f32 = 43.0;
pub const MARIO_TORNADO_GROUND_LENGTH_FRAMES: f32 = 87.0;
pub const MARIO_TORNADO_AIR_LENGTH_FRAMES: f32 = 83.0;

/// `FTCOMMON_ATTACKS3_STICK_RANGE_MIN`/`FTCOMMON_ATTACKHI3_STICK_RANGE_MIN`/
/// `FTCOMMON_ATTACKLW3_STICK_RANGE_MIN` — `ft/ftcommon.h`. Forward deflection
/// (relative to facing) `AttackS3` needs, and the up/down deflection
/// `AttackHi3`/`AttackLw3` need, before their own angle test even runs.
pub const ATTACKS3_STICK_RANGE_MIN: i32 = 20;
pub const ATTACKHI3_STICK_RANGE_MIN: i32 = 20;
pub const ATTACKLW3_STICK_RANGE_MIN: i32 = -20;
/// `F_CST_DTOR32(50.0F)`: the stick-angle gate ([`stick_angle`]) of the
/// tilts, the aerials, the cliff climb, the get-ups and Master Hand.
pub(crate) const STICK_ANGLE_50: f32 = f_cst_dtor32(50.0);
/// `FTCOMMON_ATTACKS3_3ANGLE_{HI,LW}_MIN` = `FTCOMMON_ATTACKS4_3ANGLE_*`
/// (`ft/ftcommon.h`): `F_CLC_DTOR32(±17.0F)`.
const ATTACKS3_3ANGLE_HI_MIN: f32 = f_clc_dtor32(17.0);
const ATTACKS3_3ANGLE_LW_MIN: f32 = f_clc_dtor32(-17.0);
/// `FTCOMMON_ATTACKS3_5ANGLE_{HI,HIS,LW,LWS}_MIN`: `F_CLC_DTOR32(±30, ±10)`.
const ATTACKS3_5ANGLE_HI_MIN: f32 = f_clc_dtor32(30.0);
const ATTACKS3_5ANGLE_HIS_MIN: f32 = f_clc_dtor32(10.0);
const ATTACKS3_5ANGLE_LW_MIN: f32 = f_clc_dtor32(-30.0);
const ATTACKS3_5ANGLE_LWS_MIN: f32 = f_clc_dtor32(-10.0);

/// `FTCOMMON_ATTACKAIR_DIRECTION_STICK_RANGE_MIN` — `ft/ftcommon.h`: below
/// this on both axes, an aerial attack reads as neutral.
pub const ATTACKAIR_DIRECTION_STICK_RANGE_MIN: i32 = 20;

/// `FTCOMMON_ATTACKS4_*`/`FTCOMMON_ATTACKHI4_*`/`FTCOMMON_ATTACKLW4_*` —
/// `ft/ftcommon.h`. Smashes need a hard flick (`56`/`53` units) inside a
/// short tap window (`tap_x`/`tap_y < 3`/`4`), unlike a tilt's plain
/// magnitude gate — this, checked first in the real interrupt chain, is
/// what makes a fast flick a smash and a slow push a tilt.
pub const ATTACKS4_STICK_RANGE_MIN: i32 = 56;
pub const ATTACKS4_BUFFER_TICS_MAX: u8 = 3;
pub const ATTACKHI4_STICK_RANGE_MIN: i32 = 53;
pub const ATTACKHI4_BUFFER_TICS_MAX: u8 = 4;
pub const ATTACKLW4_STICK_RANGE_MIN: i32 = -53;
pub const ATTACKLW4_BUFFER_TICS_MAX: u8 = 4;
/// `FTCOMMON_ATTACKS4_5ANGLE_{HI,HIS,LW,LWS}_MIN` (`ft/ftcommon.h`):
/// `F_CLC_DTOR32(±21, ±7)`. Mario has all five forward-smash motion files,
/// unlike his forward tilt's three, so his forward smash really does use
/// this branch rather than the 3-way one.
const ATTACKS4_5ANGLE_HI_MIN: f32 = f_clc_dtor32(21.0);
const ATTACKS4_5ANGLE_HIS_MIN: f32 = f_clc_dtor32(7.0);
const ATTACKS4_5ANGLE_LW_MIN: f32 = f_clc_dtor32(-21.0);
const ATTACKS4_5ANGLE_LWS_MIN: f32 = f_clc_dtor32(-7.0);

/// A fighter's status, with `FTCommonStatus` ordinals preserved exactly —
/// the complete common table (0..=219), transcribed from
/// `ft/ftcommon/ftcommonstatus.h`'s own `// Status N (0x..): Name` comments.
///
/// The ordinals index per-character status tables in the ROM, so renumbering
/// would silently mis-associate every fighter's data. Statuses above 219
/// (`nFTCommonStatusSpecialStart`) are per-character specials/grabs and are
/// not part of this common table; they belong to each fighter's own status
/// enum (`P2`/fighter-bulk-port scope).
///
/// Behaviour (`proc_update`/`proc_interrupt`/`proc_physics`) is wired for a
/// growing subset only — movement (module docs) and the [`Status::DamageHi1`]
/// family (`crate::attack`). Every other variant exists so the ordinal space
/// is correct and future batches can attach behaviour without renumbering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum Status {
    DeadDown = 0,
    /// The original's single status for both directions of a "star KO":
    /// `nFTCommonStatusDeadLeftRight`.
    DeadLeftRight = 1,
    DeadUpStar = 2,
    DeadUpFall = 3,
    Sleep = 4,
    Entry = 5,
    EntryNull = 6,
    RebirthDown = 7,
    RebirthStand = 8,
    RebirthWait = 9,
    /// Standing still. `nFTCommonStatusControlStart` — the first status a
    /// player can act out of.
    Wait = 10,
    WalkSlow = 11,
    WalkMiddle = 12,
    WalkFast = 13,
    WalkEnd = 14,
    Dash = 15,
    Run = 16,
    RunBrake = 17,
    Turn = 18,
    TurnRun = 19,
    /// Jumpsquat. The original's name is literal: the knees bend.
    KneeBend = 20,
    GuardKneeBend = 21,
    JumpF = 22,
    JumpB = 23,
    JumpAerialF = 24,
    JumpAerialB = 25,
    Fall = 26,
    /// Falling with no jumps left. Physically identical to [`Status::Fall`];
    /// the distinction drives which animation and aerials are available.
    FallAerial = 27,
    Squat = 28,
    SquatWait = 29,
    SquatRv = 30,
    LandingLight = 31,
    LandingHeavy = 32,
    /// Dropping through a passable platform.
    Pass = 33,
    GuardPass = 34,
    OttottoWait = 35,
    Ottotto = 36,

    // -- Damage/hitstun family (`ft/ftcommon/ftcommondamage.c`) -------------
    DamageHi1 = 37,
    DamageHi2 = 38,
    DamageHi3 = 39,
    DamageN1 = 40,
    DamageN2 = 41,
    DamageN3 = 42,
    DamageLw1 = 43,
    DamageLw2 = 44,
    DamageLw3 = 45,
    DamageAir1 = 46,
    DamageAir2 = 47,
    DamageAir3 = 48,
    DamageE1 = 49,
    DamageE2 = 50,
    DamageFlyHi = 51,
    DamageFlyN = 52,
    DamageFlyLw = 53,
    DamageFlyTop = 54,
    DamageFlyRoll = 55,
    WallDamage = 56,
    DamageFall = 57,
    FallSpecial = 58,
    LandingFallSpecial = 59,
    Twister = 60,
    TaruCann = 61,

    // -- Barrel/warp pipe, ceiling stick ------------------------------------
    DokanStart = 62,
    DokanWait = 63,
    DokanEnd = 64,
    DokanWalk = 65,
    StopCeil = 66,

    // -- Knockdown / tech / meteor-passive ----------------------------------
    DownBounceD = 67,
    DownBounceU = 68,
    DownWaitD = 69,
    DownWaitU = 70,
    DownStandD = 71,
    DownStandU = 72,
    PassiveStandF = 73,
    PassiveStandB = 74,
    DownForwardD = 75,
    DownForwardU = 76,
    DownBackD = 77,
    DownBackU = 78,
    DownAttackD = 79,
    DownAttackU = 80,
    Passive = 81,
    ReboundWait = 82,
    Rebound = 83,

    // -- Ledge (`mpCommonProcFighterOnCliffEdge`) ---------------------------
    CliffCatch = 84,
    CliffWait = 85,
    CliffQuick = 86,
    CliffClimbQuick1 = 87,
    CliffClimbQuick2 = 88,
    CliffSlow = 89,
    CliffClimbSlow1 = 90,
    CliffClimbSlow2 = 91,
    CliffAttackQuick1 = 92,
    CliffAttackQuick2 = 93,
    CliffAttackSlow1 = 94,
    CliffAttackSlow2 = 95,
    CliffEscapeQuick1 = 96,
    CliffEscapeQuick2 = 97,
    CliffEscapeSlow1 = 98,
    CliffEscapeSlow2 = 99,

    // -- Item pickup/carry/throw ---------------------------------------------
    LightGet = 100,
    HeavyGet = 101,
    LiftWait = 102,
    LiftTurn = 103,
    LightThrowDrop = 104,
    LightThrowDash = 105,
    LightThrowF = 106,
    LightThrowB = 107,
    LightThrowHi = 108,
    LightThrowLw = 109,
    LightThrowF4 = 110,
    LightThrowB4 = 111,
    LightThrowHi4 = 112,
    LightThrowLw4 = 113,
    LightThrowAirF = 114,
    LightThrowAirB = 115,
    LightThrowAirHi = 116,
    LightThrowAirLw = 117,
    LightThrowAirF4 = 118,
    LightThrowAirB4 = 119,
    LightThrowAirHi4 = 120,
    LightThrowAirLw4 = 121,
    HeavyThrowF = 122,
    HeavyThrowB = 123,
    HeavyThrowF4 = 124,
    HeavyThrowB4 = 125,

    // -- Item-weapon swings (sword/bat/harisen/star rod, all shared forms) --
    SwordSwing1 = 126,
    SwordSwing3 = 127,
    SwordSwing4 = 128,
    SwordSwingDash = 129,
    BatSwing1 = 130,
    BatSwing3 = 131,
    BatSwing4 = 132,
    BatSwingDash = 133,
    HarisenSwing1 = 134,
    HarisenSwing3 = 135,
    HarisenSwing4 = 136,
    HarisenSwingDash = 137,
    StarRodSwing1 = 138,
    StarRodSwing3 = 139,
    StarRodSwing4 = 140,
    StarRodSwingDash = 141,
    LGunShoot = 142,
    LGunShootAir = 143,
    FireFlowerShoot = 144,
    FireFlowerShootAir = 145,

    // -- Hammer item ----------------------------------------------------------
    HammerWait = 146,
    HammerWalk = 147,
    HammerTurn = 148,
    HammerKneeBend = 149,
    HammerFall = 150,
    HammerLanding = 151,

    // -- Shield ---------------------------------------------------------------
    GuardOn = 152,
    Guard = 153,
    GuardOff = 154,
    GuardSetOff = 155,
    EscapeF = 156,
    EscapeB = 157,
    ShieldBreakFly = 158,
    ShieldBreakFall = 159,
    ShieldBreakDownD = 160,
    ShieldBreakDownU = 161,
    ShieldBreakStandD = 162,
    ShieldBreakStandU = 163,
    FuraFura = 164,
    FuraSleep = 165,

    // -- Grabs/throws (`ft/ftcommon/ftcommoncatch*.c`, `ftcommonthrow*.c`) --
    Catch = 166,
    CatchPull = 167,
    CatchWait = 168,
    ThrowF = 169,
    ThrowB = 170,
    CapturePulled = 171,
    CaptureWait = 172,
    CaptureKirby = 173,
    CaptureWaitKirby = 174,
    ThrownKirbyStar = 175,
    ThrownCopyStar = 176,
    CaptureYoshi = 177,
    YoshiEgg = 178,
    CaptureCaptain = 179,
    ThrownDonkeyUnk = 180,
    // `nFTCommonStatusThrownStart`..`ThrownEnd` in `ftdef.h`. The status
    // table's comments call 182/183/185/187/188 `ThrownMarioB1`, `ThrownUnk1`,
    // `ThrownMarioB2`, `ThrownUnk2` and `ThrownUnk3`; the enum names are the
    // ones the thrown-status tables (`dMarioMain_thrown_status` and friends)
    // are written in.
    ThrownDonkeyF = 181,
    ThrownMarioBStart = 182,
    ThrownFoxFStart = 183,
    Shouldered = 184,
    ThrownMarioB = 185,
    ThrownCommon = 186,
    ThrownFoxF = 187,
    ThrownFoxB = 188,

    Appeal = 189,

    // -- Base moveset (`ft/ftcommon/ftcommonattack*.c`) ------------------------
    /// Neutral jab — `nFTCommonStatusAttack11`. `F1` criterion 5's grounded
    /// attack; see `crate::attack` for the hitbox/knockback/hitstun it drives.
    Attack11 = 190,
    Attack12 = 191,
    AttackDash = 192,
    AttackS3Hi = 193,
    AttackS3HiS = 194,
    AttackS3 = 195,
    AttackS3LwS = 196,
    AttackS3Lw = 197,
    AttackHi3F = 198,
    AttackHi3 = 199,
    AttackHi3B = 200,
    AttackLw3 = 201,
    AttackS4Hi = 202,
    AttackS4HiS = 203,
    AttackS4 = 204,
    AttackS4LwS = 205,
    AttackS4Lw = 206,
    AttackHi4 = 207,
    AttackLw4 = 208,
    AttackAirN = 209,
    AttackAirF = 210,
    AttackAirB = 211,
    AttackAirHi = 212,
    AttackAirLw = 213,
    LandingAirN = 214,
    LandingAirF = 215,
    LandingAirB = 216,
    LandingAirHi = 217,
    LandingAirLw = 218,
    LandingAirNull = 219,
}

impl Status {
    /// Which packed animation this status plays, as a slot index.
    ///
    /// The numbering is `ssb_rom::anim`'s, and it is repeated here rather than
    /// imported because Layer A must not depend on the pack format — the same
    /// arrangement `play::PhysicsAttributes` uses for the constants. The
    /// [`Status::ANIM_SLOTS`] test pins the two together.
    ///
    /// `LandingHeavy` shares `LandingLight`'s animation: they are one file
    /// played at different speeds, which is what [`Status::anim_speed`] is for
    /// (RE-035).
    pub fn anim_slot(self) -> usize {
        match self {
            Status::Dash => 0,
            Status::Turn => 1,
            Status::RunBrake => 2,
            Status::Squat => 3,
            Status::SquatRv => 4,
            Status::LandingLight | Status::LandingHeavy => 5,
            Status::Pass => 6,
            Status::Wait => 7,
            Status::WalkSlow => 8,
            Status::WalkMiddle => 9,
            Status::WalkFast => 10,
            Status::Run => 11,
            Status::KneeBend => 12,
            Status::JumpF => 13,
            Status::JumpB => 14,
            Status::JumpAerialF => 15,
            Status::JumpAerialB => 16,
            Status::Fall => 17,
            Status::FallAerial => 18,
            Status::SquatWait => 19,
            // Shared grab slots (`ssb_rom::anim::SLOT_CATCH` on). `CatchWait`
            // and `CaptureWait` have no motion of their own (script id -2):
            // they hold the pose the pull ended on, so they map to the pull.
            Status::Catch => 110,
            Status::CatchPull | Status::CatchWait => 111,
            Status::ThrowF => 112,
            Status::ThrowB => 113,
            Status::CapturePulled | Status::CaptureWait => 114,
            Status::ThrownDonkeyF => 115,
            Status::ThrownMarioBStart => 116,
            Status::ThrownFoxFStart => 117,
            Status::Shouldered => 118,
            Status::ThrownMarioB => 119,
            Status::ThrownCommon => 120,
            Status::ThrownFoxF => 121,
            Status::ThrownFoxB => 122,
            // `ssb_rom::anim::SLOT_FURA_SLEEP`.
            Status::FuraSleep => 404,
            // The reaction slots (`ssb_rom::anim::SLOT_WALL_DAMAGE` on).
            // `DownWaitD`/`U` have no motion of their own (script id -2):
            // they keep the bounce's clip ([`AnyStatus::keeps_motion`]).
            Status::WallDamage => 446,
            Status::StopCeil => 447,
            Status::DownBounceD | Status::DownWaitD => 448,
            Status::DownBounceU | Status::DownWaitU => 449,
            Status::DownStandD => 450,
            Status::DownStandU => 451,
            Status::PassiveStandF => 452,
            Status::PassiveStandB => 453,
            Status::DownForwardD => 454,
            Status::DownForwardU => 455,
            Status::DownBackD => 456,
            Status::DownBackU => 457,
            Status::DownAttackD => 458,
            Status::DownAttackU => 459,
            Status::Passive => 460,
            // `ReboundWait` (script id -1) keeps the clanked attack's clip
            // for its single frame.
            Status::ReboundWait | Status::Rebound => 461,
            Status::EscapeF => 462,
            Status::EscapeB => 463,
            Status::ShieldBreakFly => 464,
            Status::ShieldBreakFall => 465,
            Status::ShieldBreakDownD => 466,
            Status::ShieldBreakDownU => 467,
            Status::ShieldBreakStandD => 468,
            Status::ShieldBreakStandU => 469,
            Status::FuraFura => 470,
            s if (Status::CliffCatch as u16..=Status::CliffEscapeSlow2 as u16)
                .contains(&(s as u16)) =>
            {
                471 + s as usize - Status::CliffCatch as usize
            }
            // The shared damage slots (`ssb_rom::anim::SLOT_DAMAGE_HI1` on):
            // `DamageHi1`..`DamageFlyRoll`, then `DamageFall`, `FallSpecial`
            // and `LandingFallSpecial`.
            s if (Status::DamageHi1 as u16..=Status::DamageFlyRoll as u16)
                .contains(&(s as u16)) =>
            {
                487 + s as usize - Status::DamageHi1 as usize
            }
            Status::DamageFall => 506,
            Status::FallSpecial => 507,
            Status::LandingFallSpecial => 508,
            // The shared attack slots (`ssb_rom::anim::SLOT_APPEAL` on),
            // `Appeal` through `LandingAirNull` in status order. A fighter
            // without the motion has no clip there and keeps its pose.
            s if (Status::Appeal as u16..=Status::LandingAirNull as u16).contains(&(s as u16)) => {
                509 + s as usize - Status::Appeal as usize
            }
            // The remaining shared slots (`ssb_rom::anim::SLOT_REBIRTH_DOWN`
            // on). A status with motion -1/-2 maps to the slot of the clip
            // it keeps ([`AnyStatus::keeps_motion`]): `DokanWait` follows
            // `DokanStart`, `LiftWait`/`LiftTurn` follow `HeavyGet`, and
            // `Guard`/`GuardSetOff` keep `GuardOn`.
            Status::RebirthDown => 541,
            Status::RebirthStand => 542,
            Status::RebirthWait => 543,
            Status::WalkEnd => 544,
            Status::TurnRun => 545,
            Status::GuardKneeBend => 546,
            Status::GuardPass => 547,
            Status::OttottoWait => 548,
            Status::Ottotto => 549,
            Status::Twister => 550,
            Status::DokanStart | Status::DokanWait => 551,
            Status::DokanEnd => 552,
            Status::DokanWalk => 553,
            Status::LightGet => 554,
            Status::HeavyGet | Status::LiftWait | Status::LiftTurn => 555,
            s if (Status::LightThrowDrop as u16..=Status::HammerWait as u16)
                .contains(&(s as u16)) =>
            {
                556 + s as usize - Status::LightThrowDrop as usize
            }
            // `HammerTurn` through `HammerLanding` all name `HammerWalk`.
            s if (Status::HammerWalk as u16..=Status::HammerLanding as u16)
                .contains(&(s as u16)) =>
            {
                599
            }
            Status::GuardOn | Status::Guard | Status::GuardSetOff => 600,
            Status::GuardOff => 601,
            // `CaptureKirby` names `DamageFall` and `CaptureYoshi`
            // `CapturePulled`; `CaptureWaitKirby` keeps `DamageFall`.
            Status::CaptureKirby | Status::CaptureWaitKirby => 506,
            Status::CaptureYoshi => 114,
            Status::ThrownKirbyStar => 602,
            Status::ThrownCopyStar => 603,
            Status::YoshiEgg => 604,
            Status::CaptureCaptain => 605,
            Status::ThrownDonkeyUnk => 606,
            // Every other status: no animation is extracted for it yet. Keep
            // the current pose rather than guess a clip —
            // `tick_skeleton_animation` treats a slot the pack lacks as "keep
            // the current pose".
            _ => Status::Wait.anim_slot(),
        }
    }

    /// Playback rate for this status's animation.
    ///
    /// `ftCommonLandingSetStatus` passes 1.0 for a light landing and **0.5**
    /// for a heavy one, so the same seven-frame file takes fourteen frames
    /// after a fastfall. Storing a length without the speed would make both
    /// landings identical (RE-035).
    pub fn anim_speed(self) -> f32 {
        match self {
            Status::LandingHeavy => 0.5,
            // `FTCOMMON_CAPTURECAPTAIN_ANIM_SPEED`: the pose holds frame 4.
            Status::CaptureCaptain => 0.0,
            _ => 1.0,
        }
    }

    /// Whether this status is one of the hit reactions whose map callback is
    /// `mpCommonUpdateFighterKinetics`: entering it does not change the
    /// fighter's situation, landing keeps the status and so does leaving
    /// the ground. `ftCommonDamageInitDamageVars` puts a
    /// [`Status::DamageN1`]-table status in the air when the hit launches.
    pub fn keeps_situation(self) -> bool {
        matches!(
            self,
            Status::DamageHi1
                | Status::DamageHi2
                | Status::DamageHi3
                | Status::DamageN1
                | Status::DamageN2
                | Status::DamageN3
                | Status::DamageLw1
                | Status::DamageLw2
                | Status::DamageLw3
                | Status::DamageAir1
                | Status::DamageAir2
                | Status::DamageAir3
                | Status::DamageE1
        )
    }

    /// Whether this status is a grounded one — the `ga` field, which the
    /// original sets through `mpCommonSetFighterGround` / `...Air`. For a
    /// [`Status::keeps_situation`] status this only names its table.
    pub fn is_grounded(self) -> bool {
        !matches!(
            self,
            Status::JumpF
                | Status::JumpB
                | Status::JumpAerialF
                | Status::JumpAerialB
                | Status::Fall
                | Status::FallAerial
                | Status::LGunShootAir
                | Status::FireFlowerShootAir
                | Status::HammerFall
                | Status::Pass
                | Status::DamageAir1
                | Status::DamageAir2
                | Status::DamageAir3
                | Status::DamageE2
                | Status::WallDamage
                | Status::StopCeil
                | Status::GuardPass
                | Status::DamageFlyHi
                | Status::DamageFlyN
                | Status::DamageFlyLw
                | Status::DamageFlyTop
                | Status::DamageFlyRoll
                | Status::DamageFall
                | Status::ShieldBreakFly
                | Status::ShieldBreakFall
                | Status::CliffCatch
                | Status::CliffWait
                | Status::CliffQuick
                | Status::CliffSlow
                | Status::CliffClimbQuick1
                | Status::CliffClimbSlow1
                | Status::CliffAttackQuick1
                | Status::CliffAttackSlow1
                | Status::CliffEscapeQuick1
                | Status::CliffEscapeSlow1
                | Status::AttackAirN
                | Status::AttackAirF
                | Status::AttackAirB
                | Status::AttackAirHi
                | Status::AttackAirLw
                | Status::LightThrowAirF
                | Status::LightThrowAirB
                | Status::LightThrowAirHi
                | Status::LightThrowAirLw
                | Status::LightThrowAirF4
                | Status::LightThrowAirB4
                | Status::LightThrowAirHi4
                | Status::LightThrowAirLw4
                | Status::FallSpecial
                // `ftCommonDokanWaitSetStatus` and `...WalkSetStatus` leave
                // the ground before their status (whose table says ground).
                | Status::DokanWait
                | Status::DokanWalk
                // `ftCommonThrownSetStatusQueue`/`...Immediate` put the held
                // fighter in the air (`ga = nMPKineticsAir`).
                | Status::ThrownDonkeyF
                | Status::ThrownMarioBStart
                | Status::ThrownFoxFStart
                | Status::Shouldered
                | Status::ThrownMarioB
                | Status::ThrownCommon
                | Status::ThrownFoxF
                | Status::ThrownFoxB
                // `ftCommonCaptureYoshiProcCapture` and
                // `ftCommonYoshiEggSetStatus` both set the fighter airborne;
                // the egg's own map callback lands it without a new status.
                | Status::CaptureYoshi
                | Status::CaptureCaptain
                | Status::YoshiEgg
                // `ftCommonCaptureKirbyProcCapture` and the star setters put
                // the fighter in the air.
                | Status::CaptureKirby
                | Status::CaptureWaitKirby
                | Status::ThrownKirbyStar
                | Status::ThrownCopyStar
        )
    }

    /// Whether the player can act out of this status through the standard
    /// ground interrupt chain.
    pub fn is_actionable_on_ground(self) -> bool {
        matches!(
            self,
            Status::Wait
                | Status::WalkSlow
                | Status::WalkMiddle
                | Status::WalkFast
                | Status::Squat
                | Status::SquatWait
                | Status::LandingLight
                | Status::LandingHeavy
        )
    }

    /// Whether this is one of the three walks.
    pub fn is_walk(self) -> bool {
        matches!(
            self,
            Status::WalkSlow | Status::WalkMiddle | Status::WalkFast
        )
    }
}

/// A per-character status, starting at `nFTCommonStatusSpecialStart` (220) —
/// outside the shared common table (`Status`, 0..=219). The original numbers
/// every fighter's own extended statuses independently from 220, so Mario's
/// 220 and, say, Fox's 220 are different moves entirely; a flat shared enum
/// would either collide them or need artificial renumbering that breaks
/// ordinal fidelity with the ROM. Each fighter that needs one gets its own
/// enum like this; [`AnyStatus`] is what actually gets stored on a
/// [`crate::fighter::Fighter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum MarioStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 221,
    AppearL = 222,
    /// `nFTMarioStatusAttack13` — the jab combo's third-hit finisher.
    Attack13 = 220,
    /// `nFTMarioStatusSpecialN` — Fireball from the ground.
    SpecialN = 223,
    /// `nFTMarioStatusSpecialAirN` — Fireball in the air.
    SpecialAirN = 224,
    /// `nFTMarioStatusSpecialHi` — Super Jump Punch from the ground.
    SpecialHi = 225,
    /// `nFTMarioStatusSpecialAirHi` — Super Jump Punch in the air.
    SpecialAirHi = 226,
    /// `nFTMarioStatusSpecialLw` — grounded Tornado continuation.
    SpecialLw = 227,
    /// `nFTMarioStatusSpecialAirLw` — Tornado's airborne phase and entry.
    SpecialAirLw = 228,
}

/// Fox's extended statuses (`ftfox.h`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum FoxStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 223,
    AppearL = 224,
    Attack100Start = 220,
    Attack100Loop = 221,
    Attack100End = 222,
    SpecialN = 225,
    SpecialAirN = 226,
    SpecialHiStart = 227,
    SpecialAirHiStart = 228,
    SpecialHiHold = 229,
    SpecialAirHiHold = 230,
    SpecialHi = 231,
    SpecialAirHi = 232,
    SpecialHiEnd = 233,
    SpecialAirHiEnd = 234,
    SpecialAirHiBound = 235,
    SpecialLwStart = 236,
    SpecialLwHit = 237,
    SpecialLwEnd = 238,
    SpecialLwLoop = 239,
    SpecialLwTurn = 240,
    SpecialAirLwStart = 241,
    SpecialAirLwHit = 242,
    SpecialAirLwEnd = 243,
    SpecialAirLwLoop = 244,
    SpecialAirLwTurn = 245,
}

/// Donkey Kong's character status table, `ftdonkey.h`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum DonkeyStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 220,
    AppearL = 221,
    SpecialNStart = 222,
    SpecialAirNStart = 223,
    SpecialNLoop = 224,
    SpecialAirNLoop = 225,
    SpecialNEnd = 226,
    SpecialAirNEnd = 227,
    SpecialNFull = 228,
    SpecialAirNFull = 229,
    SpecialHi = 230,
    SpecialAirHi = 231,
    SpecialLwStart = 232,
    SpecialLwLoop = 233,
    SpecialLwEnd = 234,
    // Cargo carry (`ftdonkeythrowf*.c`), `nFTDonkeyStatusThrowFStart` on.
    ThrowFWait = 235,
    ThrowFWalkSlow = 236,
    ThrowFWalkMiddle = 237,
    ThrowFWalkFast = 238,
    ThrowFTurn = 239,
    ThrowFKneeBend = 240,
    ThrowFFall = 241,
    ThrowFLanding = 242,
    ThrowFDamage = 243,
    ThrowFF = 244,
    ThrowAirFF = 245,
    HeavyThrowF = 246,
    HeavyThrowB = 247,
    HeavyThrowF4 = 248,
    HeavyThrowB4 = 249,
}

/// Samus's character status table, `ftsamus.h`. Appear (220, 221) belongs
/// to the unported match-entry sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SamusStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 220,
    AppearL = 221,
    SpecialNStart = 222,
    SpecialNLoop = 223,
    SpecialNEnd = 224,
    SpecialAirNStart = 225,
    SpecialAirNEnd = 226,
    SpecialHi = 227,
    SpecialAirHi = 228,
    SpecialLw = 229,
    SpecialAirLw = 230,
}

/// Link's character status table, `ftlink.h`. Appear (224, 225) belongs to
/// the unported match-entry sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum LinkStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 224,
    AppearL = 225,
    Attack13 = 220,
    Attack100Start = 221,
    Attack100Loop = 222,
    Attack100End = 223,
    SpecialHi = 226,
    SpecialHiEnd = 227,
    SpecialAirHi = 228,
    SpecialN = 229,
    SpecialNGet = 230,
    SpecialNEmpty = 231,
    SpecialAirN = 232,
    SpecialAirNReturn = 233,
    SpecialAirNEmpty = 234,
    SpecialLw = 235,
    SpecialAirLw = 236,
}

/// Yoshi's character status table, `ftyoshi.h`. Appear (220, 221) belongs to
/// the unported match-entry sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum YoshiStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 220,
    AppearL = 221,
    SpecialHi = 222,
    SpecialAirHi = 223,
    SpecialLwStart = 224,
    SpecialLwLanding = 225,
    SpecialAirLwStart = 226,
    SpecialAirLwLoop = 227,
    SpecialN = 228,
    SpecialNCatch = 229,
    SpecialNRelease = 230,
    SpecialAirN = 231,
    SpecialAirNCatch = 232,
    SpecialAirNRelease = 233,
}

/// Captain Falcon's `ftCaptainStatus` table. Entry-car statuses 224–227 are
/// reserved for the match-entry sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum CaptainStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearRStart = 224,
    AppearLStart = 225,
    AppearREnd = 226,
    AppearLEnd = 227,
    Attack13 = 220,
    Attack100Start = 221,
    Attack100Loop = 222,
    Attack100End = 223,
    SpecialN = 228,
    SpecialAirN = 229,
    SpecialLw = 230,
    SpecialLwAir = 231,
    SpecialLwLanding = 232,
    SpecialAirLw = 233,
    SpecialLwBound = 234,
    SpecialHi = 235,
    SpecialHiCatch = 236,
    SpecialHiThrow = 237,
    SpecialAirHi = 238,
}

/// Pikachu's source `ftPikachuStatus` ordinals (Appear omitted).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum PikachuStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 220,
    AppearL = 221,
    SpecialN = 222,
    SpecialAirN = 223,
    SpecialLwStart = 224,
    SpecialLwLoop = 225,
    SpecialLwHit = 226,
    SpecialLwEnd = 227,
    SpecialAirLwStart = 228,
    SpecialAirLwLoop = 229,
    SpecialAirLwHit = 230,
    SpecialAirLwEnd = 231,
    SpecialHiStart = 232,
    SpecialHi = 233,
    SpecialHiEnd = 234,
    SpecialAirHiStart = 235,
    SpecialAirHi = 236,
    SpecialAirHiEnd = 237,
}

/// Jigglypuff's source `ftPurinStatus` ordinals, without the unreachable
/// rapid jab (220-222, `crate::purin`) and Appear (228-229).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum PurinStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 228,
    AppearL = 229,
    JumpAerialF1 = 223,
    JumpAerialF2 = 224,
    JumpAerialF3 = 225,
    JumpAerialF4 = 226,
    JumpAerialF5 = 227,
    SpecialN = 230,
    SpecialAirN = 231,
    SpecialHi = 232,
    SpecialAirHi = 233,
    SpecialLw = 234,
    SpecialAirLw = 235,
}

/// Ness's source ordinals; the five entry statuses (221–225) are omitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u16)]
pub enum NessStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearRStart = 221,
    AppearLStart = 222,
    AppearWait = 223,
    AppearREnd = 224,
    AppearLEnd = 225,
    Attack13 = 220,
    SpecialN = 226,
    SpecialAirN = 227,
    SpecialHiStart = 228,
    SpecialHiHold = 229,
    SpecialHiEnd = 230,
    SpecialHiJibaku = 231,
    SpecialAirHiStart = 232,
    SpecialAirHiHold = 233,
    SpecialAirHiEnd = 234,
    SpecialAirHiBound = 235,
    SpecialAirHiJibaku = 236,
    SpecialLwStart = 237,
    SpecialLwHold = 238,
    SpecialLwHit = 239,
    SpecialLwEnd = 240,
    SpecialAirLwStart = 241,
    SpecialAirLwHold = 242,
    SpecialAirLwHit = 243,
    SpecialAirLwEnd = 244,
}

/// Master Hand's `ftBossStatus` table (`ftboss.h`), every entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum BossStatus {
    Default = 220,
    Wait = 221,
    Move = 222,
    Hippataku = 223,
    Harau = 224,
    Okuhikouki1 = 225,
    Okuhikouki2 = 226,
    Okuhikouki3 = 227,
    Walk = 228,
    WalkLoop = 229,
    WalkWait = 230,
    WalkShoot = 231,
    GootsubusuUp = 232,
    GootsubusuWait = 233,
    GootsubusuEnd = 234,
    GootsubusuDown = 235,
    Tsutsuku1 = 236,
    Tsutsuku3 = 237,
    Tsutsuku2 = 238,
    Drill = 239,
    Okukouki = 240,
    Yubideppou1 = 241,
    Yubideppou3 = 242,
    Yubideppou2 = 243,
    Okupunch1 = 244,
    Okupunch2 = 245,
    Okupunch3 = 246,
    Okutsubushi = 247,
    OkutsubushiStart = 248,
    DeadLeft = 249,
    DeadCenter = 250,
    DeadRight = 251,
    Appear = 252,
}

/// Kirby's `ftKirbyStatus` table without the entry statuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum KirbyStatus {
    /// The battle entry (`ftCommonAppearSetStatus`, RE-402).
    AppearR = 250,
    AppearL = 251,
    Attack100Start = 220,
    Attack100Loop = 221,
    Attack100End = 222,
    JumpAerialF1 = 223,
    JumpAerialF2 = 224,
    JumpAerialF3 = 225,
    JumpAerialF4 = 226,
    JumpAerialF5 = 227,
    ThrowF = 228,
    ThrowFFall = 229,
    ThrowFLanding = 230,
    CopyMarioSpecialN = 231,
    CopyMarioSpecialAirN = 232,
    CopyLuigiSpecialN = 233,
    CopyLuigiSpecialAirN = 234,
    CopyFoxSpecialN = 235,
    CopyFoxSpecialAirN = 236,
    CopySamusSpecialNStart = 237,
    CopySamusSpecialNLoop = 238,
    CopySamusSpecialNEnd = 239,
    CopySamusSpecialAirNStart = 240,
    CopySamusSpecialAirNEnd = 241,
    CopyDonkeySpecialNStart = 242,
    CopyDonkeySpecialAirNStart = 243,
    CopyDonkeySpecialNLoop = 244,
    CopyDonkeySpecialAirNLoop = 245,
    CopyDonkeySpecialNEnd = 246,
    CopyDonkeySpecialAirNEnd = 247,
    CopyDonkeySpecialNFull = 248,
    CopyDonkeySpecialAirNFull = 249,
    CopyPikachuSpecialN = 252,
    CopyPikachuSpecialAirN = 253,
    CopyNessSpecialN = 254,
    CopyNessSpecialAirN = 255,
    SpecialHi = 256,
    SpecialHiLanding = 257,
    SpecialAirHi = 258,
    SpecialAirHiFall = 259,
    SpecialLwStart = 260,
    SpecialLwUnk = 261,
    SpecialLwHold = 262,
    SpecialLwEnd = 263,
    SpecialAirLwStart = 264,
    SpecialAirLwHold = 265,
    SpecialAirLwLanding = 266,
    SpecialAirLwFall = 267,
    SpecialAirLwEnd = 268,
    SpecialNStart = 269,
    SpecialNLoop = 270,
    SpecialNEnd = 271,
    SpecialNCatch = 272,
    SpecialNEat = 273,
    SpecialNThrow = 274,
    SpecialNWait = 275,
    SpecialNTurn = 276,
    SpecialNCopy = 277,
    SpecialAirNStart = 278,
    SpecialAirNLoop = 279,
    SpecialAirNEnd = 280,
    SpecialAirNCatch = 281,
    SpecialAirNEat = 282,
    SpecialAirNThrow = 283,
    SpecialAirNWait = 284,
    SpecialAirNTurn = 285,
    SpecialAirNCopy = 286,
    CopyLinkSpecialN = 287,
    CopyLinkSpecialNGet = 288,
    CopyLinkSpecialNEmpty = 289,
    CopyLinkSpecialAirN = 290,
    CopyLinkSpecialAirNReturn = 291,
    CopyLinkSpecialAirNEmpty = 292,
    CopyPurinSpecialN = 293,
    CopyPurinSpecialAirN = 294,
    CopyCaptainSpecialN = 295,
    CopyCaptainSpecialAirN = 296,
    CopyYoshiSpecialN = 297,
    CopyYoshiSpecialNCatch = 298,
    CopyYoshiSpecialNRelease = 299,
    CopyYoshiSpecialAirN = 300,
    CopyYoshiSpecialAirNCatch = 301,
    CopyYoshiSpecialAirNRelease = 302,
}

/// A fighter's current status: the shared common one, or one of a specific
/// fighter's own extended ones. Nothing here ties a variant to a particular
/// [`crate::fighter::FighterKind`] — same as the original, where a status ID
/// is just a number and its meaning depends on which fighter's status table
/// it is read against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AnyStatus {
    Common(Status),
    Mario(MarioStatus),
    Fox(FoxStatus),
    Donkey(DonkeyStatus),
    Samus(SamusStatus),
    Link(LinkStatus),
    Yoshi(YoshiStatus),
    Captain(CaptainStatus),
    Kirby(KirbyStatus),
    Pikachu(PikachuStatus),
    Purin(PurinStatus),
    Ness(NessStatus),
    Boss(BossStatus),
}

impl AnyStatus {
    /// The source status id (`FTCommonStatus`, or a fighter's own table from
    /// `nFTCommonStatusSpecialStart`).
    pub fn id(self) -> u16 {
        match self {
            AnyStatus::Common(s) => s as u16,
            AnyStatus::Mario(s) => s as u16,
            AnyStatus::Fox(s) => s as u16,
            AnyStatus::Donkey(s) => s as u16,
            AnyStatus::Samus(s) => s as u16,
            AnyStatus::Link(s) => s as u16,
            AnyStatus::Yoshi(s) => s as u16,
            AnyStatus::Captain(s) => s as u16,
            AnyStatus::Kirby(s) => s as u16,
            AnyStatus::Pikachu(s) => s as u16,
            AnyStatus::Purin(s) => s as u16,
            AnyStatus::Ness(s) => s as u16,
            AnyStatus::Boss(s) => s as u16,
        }
    }

    pub fn is_grounded(self) -> bool {
        match self {
            // The battle entry runs in `crate::appear`.
            AnyStatus::Mario(MarioStatus::AppearR | MarioStatus::AppearL) => false,
            AnyStatus::Common(s) => s.is_grounded(),
            // `Attack13` and Mario's ground specials are grounded variants.
            AnyStatus::Mario(
                MarioStatus::Attack13
                | MarioStatus::SpecialN
                | MarioStatus::SpecialHi
                | MarioStatus::SpecialLw,
            ) => true,
            AnyStatus::Mario(
                MarioStatus::SpecialAirN | MarioStatus::SpecialAirHi | MarioStatus::SpecialAirLw,
            ) => false,
            AnyStatus::Fox(
                FoxStatus::SpecialAirN
                | FoxStatus::SpecialAirHiStart
                | FoxStatus::SpecialAirHiHold
                | FoxStatus::SpecialAirHi
                | FoxStatus::SpecialAirHiEnd
                | FoxStatus::SpecialAirHiBound
                | FoxStatus::SpecialAirLwStart
                | FoxStatus::SpecialAirLwHit
                | FoxStatus::SpecialAirLwEnd
                | FoxStatus::SpecialAirLwLoop
                | FoxStatus::SpecialAirLwTurn,
            ) => false,
            AnyStatus::Fox(_) => true,
            AnyStatus::Donkey(
                DonkeyStatus::SpecialAirNStart
                | DonkeyStatus::SpecialAirNLoop
                | DonkeyStatus::SpecialAirNEnd
                | DonkeyStatus::SpecialAirNFull
                | DonkeyStatus::SpecialAirHi
                | DonkeyStatus::ThrowFFall
                | DonkeyStatus::ThrowAirFF
                // Forced to damage level 3, so always launched airborne;
                // landing keeps the status (`mpCommonUpdateFighterKinetics`).
                | DonkeyStatus::ThrowFDamage,
            ) => false,
            AnyStatus::Donkey(_) => true,
            AnyStatus::Samus(
                SamusStatus::SpecialAirNStart
                | SamusStatus::SpecialAirNEnd
                | SamusStatus::SpecialAirHi
                | SamusStatus::SpecialAirLw,
            ) => false,
            AnyStatus::Samus(_) => true,
            AnyStatus::Link(
                LinkStatus::SpecialAirHi
                | LinkStatus::SpecialAirN
                | LinkStatus::SpecialAirNReturn
                | LinkStatus::SpecialAirNEmpty
                | LinkStatus::SpecialAirLw,
            ) => false,
            AnyStatus::Link(_) => true,
            // `ftYoshiSpecialLwStartSetStatus` puts the fighter in the air
            // before it sets the status, so the whole Yoshi Bomb is airborne
            // until `SpecialLwLanding`.
            AnyStatus::Yoshi(
                YoshiStatus::SpecialAirHi
                | YoshiStatus::SpecialLwStart
                | YoshiStatus::SpecialAirLwStart
                | YoshiStatus::SpecialAirLwLoop
                | YoshiStatus::SpecialAirN
                | YoshiStatus::SpecialAirNCatch
                | YoshiStatus::SpecialAirNRelease,
            ) => false,
            AnyStatus::Yoshi(_) => true,
            AnyStatus::Captain(CaptainStatus::SpecialAirN | CaptainStatus::SpecialLwAir | CaptainStatus::SpecialAirLw | CaptainStatus::SpecialLwBound | CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi | CaptainStatus::SpecialHiThrow | CaptainStatus::SpecialHiCatch) => false,
            AnyStatus::Captain(_) => true,
            AnyStatus::Kirby(k) => crate::kirby::is_grounded(k),
            AnyStatus::Pikachu(p) => crate::pikachu::is_grounded(p),
            AnyStatus::Purin(p) => crate::purin::is_grounded(p),
            AnyStatus::Ness(n) => crate::ness::is_grounded(n),
            // `ftCommonAppearSetStatus` puts Master Hand in the air and none
            // of his statuses touches `ga` again.
            AnyStatus::Boss(_) => false,
        }
    }

    pub fn is_actionable_on_ground(self) -> bool {
        match self {
            AnyStatus::Common(s) => s.is_actionable_on_ground(),
            AnyStatus::Mario(_) => false,
            AnyStatus::Fox(_) => false,
            AnyStatus::Donkey(_) => false,
            AnyStatus::Samus(_) => false,
            AnyStatus::Link(_) => false,
            AnyStatus::Yoshi(_) => false,
            AnyStatus::Captain(_) => false,
            AnyStatus::Kirby(_) => false,
            AnyStatus::Pikachu(_) => false,
            AnyStatus::Purin(_) => false,
            AnyStatus::Ness(_) => false,
            AnyStatus::Boss(_) => false,
        }
    }

    pub fn is_walk(self) -> bool {
        match self {
            AnyStatus::Common(s) => s.is_walk(),
            AnyStatus::Mario(_) => false,
            AnyStatus::Fox(_) => false,
            AnyStatus::Donkey(s) => matches!(
                s,
                DonkeyStatus::ThrowFWalkSlow
                    | DonkeyStatus::ThrowFWalkMiddle
                    | DonkeyStatus::ThrowFWalkFast
            ),
            AnyStatus::Samus(_) => false,
            AnyStatus::Link(_) => false,
            AnyStatus::Yoshi(_) => false,
            AnyStatus::Captain(_) => false,
            AnyStatus::Kirby(_) => false,
            AnyStatus::Pikachu(_) => false,
            AnyStatus::Purin(_) => false,
            AnyStatus::Ness(_) => false,
            AnyStatus::Boss(_) => false,
        }
    }

    /// Statuses whose motion id is -1/-2: `ftMainSetStatus` loads no new
    /// figatree, so the previous animation keeps playing.
    pub fn keeps_motion(self) -> bool {
        matches!(
            self,
            AnyStatus::Common(
                Status::CatchWait
                    | Status::CaptureWait
                    | Status::CaptureWaitKirby
                    | Status::DokanWait
                    | Status::LiftWait
                    | Status::LiftTurn
                    | Status::Guard
                    | Status::GuardSetOff
                    | Status::DownWaitD
                    | Status::DownWaitU
                    | Status::ReboundWait
                    | Status::TaruCann
            ) | AnyStatus::Yoshi(YoshiStatus::SpecialAirLwLoop)
                | AnyStatus::Pikachu(
                    PikachuStatus::SpecialHiStart | PikachuStatus::SpecialAirHiStart
                )
                | AnyStatus::Kirby(KirbyStatus::SpecialNCatch | KirbyStatus::SpecialAirNCatch)
        )
    }

    /// See `Status::anim_slot`'s docs. Mario's Super Jump Punch pair has
    /// dedicated extracted slots; other extended statuses keep the current
    /// pose until their clip is added to the pack.
    pub fn anim_slot(self) -> usize {
        if let Some(slot) = crate::appear::slot(self) {
            return slot;
        }
        match self {
            // The battle entry runs in `crate::appear`.
            AnyStatus::Mario(MarioStatus::AppearR | MarioStatus::AppearL) => {
                crate::appear::slot(self).unwrap_or(0)
            }
            AnyStatus::Common(s) => s.anim_slot(),
            AnyStatus::Mario(MarioStatus::SpecialN) => 20,
            AnyStatus::Mario(MarioStatus::SpecialAirN) => 21,
            AnyStatus::Mario(MarioStatus::SpecialHi) => 22,
            AnyStatus::Mario(MarioStatus::SpecialAirHi) => 23,
            AnyStatus::Mario(MarioStatus::SpecialLw) => 24,
            AnyStatus::Mario(MarioStatus::SpecialAirLw) => 25,
            // `ssb_rom::anim::SLOT_MARIO_ATTACK13`.
            AnyStatus::Mario(MarioStatus::Attack13) => 540,
            AnyStatus::Fox(s) => match s {
                // The battle entry runs in `crate::appear`.
                FoxStatus::AppearR | FoxStatus::AppearL => {
                    crate::appear::slot(AnyStatus::Fox(s)).unwrap_or(0)
                }
                FoxStatus::Attack100Start => 28,
                FoxStatus::Attack100Loop => 29,
                FoxStatus::Attack100End => 30,
                FoxStatus::SpecialN => 47,
                FoxStatus::SpecialAirN => 48,
                FoxStatus::SpecialHiStart => 49,
                FoxStatus::SpecialAirHiStart => 50,
                FoxStatus::SpecialHiHold => 51,
                FoxStatus::SpecialAirHiHold => 52,
                FoxStatus::SpecialHi => 53,
                FoxStatus::SpecialAirHi => 54,
                FoxStatus::SpecialHiEnd => 55,
                FoxStatus::SpecialAirHiEnd => 56,
                FoxStatus::SpecialAirHiBound => 57,
                FoxStatus::SpecialLwStart => 58,
                FoxStatus::SpecialLwTurn => 59,
                FoxStatus::SpecialLwHit => 60,
                FoxStatus::SpecialLwLoop => 61,
                FoxStatus::SpecialAirLwStart => 62,
                FoxStatus::SpecialAirLwTurn => 63,
                FoxStatus::SpecialAirLwHit => 64,
                FoxStatus::SpecialAirLwLoop => 65,
                FoxStatus::SpecialLwEnd => 66,
                FoxStatus::SpecialAirLwEnd => 67,
            },
            AnyStatus::Donkey(s) => match s {
                // The battle entry runs in `crate::appear`.
                DonkeyStatus::AppearR | DonkeyStatus::AppearL => {
                    crate::appear::slot(AnyStatus::Donkey(s)).unwrap_or(0)
                }
                DonkeyStatus::SpecialNStart => 88,
                DonkeyStatus::SpecialAirNStart => 89,
                DonkeyStatus::SpecialNLoop => 90,
                DonkeyStatus::SpecialAirNLoop => 91,
                DonkeyStatus::SpecialNEnd | DonkeyStatus::SpecialNFull => 92,
                DonkeyStatus::SpecialAirNEnd | DonkeyStatus::SpecialAirNFull => 93,
                DonkeyStatus::SpecialHi => 94,
                DonkeyStatus::SpecialAirHi => 95,
                DonkeyStatus::SpecialLwStart => 96,
                DonkeyStatus::SpecialLwLoop => 97,
                DonkeyStatus::SpecialLwEnd => 98,
                DonkeyStatus::ThrowFWait => 99,
                DonkeyStatus::ThrowFWalkSlow => 100,
                DonkeyStatus::ThrowFWalkMiddle => 101,
                DonkeyStatus::ThrowFWalkFast => 102,
                DonkeyStatus::ThrowFTurn => 103,
                DonkeyStatus::ThrowFKneeBend => 104,
                DonkeyStatus::ThrowFFall => 105,
                DonkeyStatus::ThrowFLanding => 106,
                DonkeyStatus::ThrowFDamage => 107,
                DonkeyStatus::ThrowFF => 108,
                DonkeyStatus::ThrowAirFF => 109,
                DonkeyStatus::HeavyThrowF => Status::HeavyThrowF.anim_slot(),
                DonkeyStatus::HeavyThrowB => Status::HeavyThrowB.anim_slot(),
                DonkeyStatus::HeavyThrowF4 => Status::HeavyThrowF4.anim_slot(),
                DonkeyStatus::HeavyThrowB4 => Status::HeavyThrowB4.anim_slot(),
            },
            AnyStatus::Samus(s) => match s {
                // The battle entry runs in `crate::appear`.
                SamusStatus::AppearR | SamusStatus::AppearL => {
                    crate::appear::slot(AnyStatus::Samus(s)).unwrap_or(0)
                }
                SamusStatus::SpecialNStart => 145,
                SamusStatus::SpecialNLoop => 146,
                SamusStatus::SpecialNEnd => 147,
                SamusStatus::SpecialAirNStart => 148,
                SamusStatus::SpecialAirNEnd => 149,
                SamusStatus::SpecialHi => 150,
                SamusStatus::SpecialAirHi => 151,
                SamusStatus::SpecialLw => 152,
                SamusStatus::SpecialAirLw => 153,
            },
            // `ssb_rom::anim::SLOT_LINK_ATTACK13` onward.
            AnyStatus::Link(s) => match s {
                // The battle entry runs in `crate::appear`.
                LinkStatus::AppearR | LinkStatus::AppearL => {
                    crate::appear::slot(AnyStatus::Link(s)).unwrap_or(0)
                }
                LinkStatus::Attack13 => 189,
                LinkStatus::Attack100Start => 190,
                LinkStatus::Attack100Loop => 191,
                LinkStatus::Attack100End => 192,
                LinkStatus::SpecialHi => 193,
                LinkStatus::SpecialHiEnd => 194,
                LinkStatus::SpecialAirHi => 195,
                LinkStatus::SpecialN => 196,
                LinkStatus::SpecialNGet => 197,
                LinkStatus::SpecialNEmpty => 198,
                LinkStatus::SpecialAirN => 199,
                LinkStatus::SpecialAirNReturn => 200,
                LinkStatus::SpecialAirNEmpty => 201,
                LinkStatus::SpecialLw => 202,
                LinkStatus::SpecialAirLw => 203,
            },
            // `ssb_rom::anim::SLOT_YOSHI_SPECIAL_HI` onward. The loop keeps
            // the start's figatree (`keeps_motion`); this slot is not read.
            AnyStatus::Yoshi(s) => match s {
                // The battle entry runs in `crate::appear`.
                YoshiStatus::AppearR | YoshiStatus::AppearL => {
                    crate::appear::slot(AnyStatus::Yoshi(s)).unwrap_or(0)
                }
                YoshiStatus::SpecialHi => 222,
                YoshiStatus::SpecialAirHi => 223,
                YoshiStatus::SpecialLwStart => 224,
                YoshiStatus::SpecialLwLanding => 225,
                YoshiStatus::SpecialAirLwStart | YoshiStatus::SpecialAirLwLoop => 226,
                YoshiStatus::SpecialN => 227,
                YoshiStatus::SpecialNCatch => 228,
                YoshiStatus::SpecialNRelease => 229,
                YoshiStatus::SpecialAirN => 230,
                YoshiStatus::SpecialAirNCatch => 231,
                YoshiStatus::SpecialAirNRelease => 232,
            },
            AnyStatus::Captain(s) => match s {
                // The battle entry runs in `crate::appear`.
                CaptainStatus::AppearRStart
                | CaptainStatus::AppearLStart
                | CaptainStatus::AppearREnd
                | CaptainStatus::AppearLEnd => {
                    crate::appear::slot(AnyStatus::Captain(s)).unwrap_or(0)
                }
                CaptainStatus::Attack13 => 253,
                CaptainStatus::Attack100Start => 254,
                CaptainStatus::Attack100Loop => 255,
                CaptainStatus::Attack100End => 256,
                CaptainStatus::SpecialN => 257,
                CaptainStatus::SpecialAirN => 258,
                CaptainStatus::SpecialLw => 259,
                CaptainStatus::SpecialLwAir => 260,
                CaptainStatus::SpecialLwLanding => 261,
                CaptainStatus::SpecialAirLw => 262,
                CaptainStatus::SpecialLwBound => 263,
                CaptainStatus::SpecialHi => 264,
                CaptainStatus::SpecialHiCatch => 265,
                CaptainStatus::SpecialHiThrow => 266,
                CaptainStatus::SpecialAirHi => 267,
            },
            AnyStatus::Kirby(k) => crate::kirby::anim_slot(k),
            AnyStatus::Pikachu(p) => crate::pikachu::anim_slot(p),
            AnyStatus::Purin(p) => crate::purin::anim_slot(p),
            AnyStatus::Ness(n) => crate::ness::anim_slot(n),
            AnyStatus::Boss(b) => crate::boss::anim_slot(b),
        }
    }

    /// See `Status::anim_speed`'s docs.
    pub fn anim_speed(self) -> f32 {
        match self {
            AnyStatus::Common(s) => s.anim_speed(),
            AnyStatus::Mario(_) => 1.0,
            AnyStatus::Fox(_) => 1.0,
            // `ftDonkeyThrowFKneeBendSetStatus`, `...FallSetStatus` and
            // `...LandingSetStatus` pass an animation speed of 0: the held
            // pose does not play. Their frame counters still run.
            AnyStatus::Donkey(
                DonkeyStatus::ThrowFKneeBend
                | DonkeyStatus::ThrowFFall
                | DonkeyStatus::ThrowFLanding,
            ) => 0.0,
            AnyStatus::Donkey(_) => 1.0,
            // `ftSamusSpecialNStartGetAnimSpeed` is applied by the setter.
            AnyStatus::Samus(_) => 1.0,
            AnyStatus::Link(_) => 1.0,
            // `ftYoshiSpecialAirLwLoopSetStatus` passes an animation speed
            // of 0: the pose and the motion script hold.
            AnyStatus::Yoshi(YoshiStatus::SpecialAirLwLoop) => 0.0,
            AnyStatus::Yoshi(_) => 1.0,
            AnyStatus::Captain(_) => 1.0,
            AnyStatus::Kirby(_) => 1.0,
            AnyStatus::Pikachu(_) => 1.0,
            AnyStatus::Purin(_) => 1.0,
            AnyStatus::Ness(_) => 1.0,
            AnyStatus::Boss(_) => 1.0,
        }
    }
}

impl From<Status> for AnyStatus {
    fn from(status: Status) -> Self {
        AnyStatus::Common(status)
    }
}

/// Lets existing code compare a fighter's current status against a bare
/// common `Status` (`f.status.status == Status::Wait`) without wrapping it
/// on every call site — the overwhelming majority of this module's status
/// comparisons are against common statuses, and only the handful that deal
/// with an extended one need to match on [`AnyStatus`] directly.
impl PartialEq<Status> for AnyStatus {
    fn eq(&self, other: &Status) -> bool {
        matches!(self, AnyStatus::Common(s) if s == other)
    }
}
impl PartialEq<AnyStatus> for Status {
    fn eq(&self, other: &AnyStatus) -> bool {
        other == self
    }
}

/// How long a status's animation runs, when that is known.
///
/// `None` means the length lives in animation data (`AnimJoint` /
/// `AObjEvent32`) that is not extracted, so the status cannot end on its own.
/// It is deliberately not a guess: a wrong duration here would be invisible
/// in a screenshot and wrong in every replay.
///
/// The original does not have this type. It reads `gobj->anim_frame`, which
/// counts *up* by `anim_speed` each frame and, confusingly, is also tested as
/// `<= 0.0` to mean "finished" — when the animation script runs out,
/// `ftAnimParseDObjFigatree` writes the leftover negative remainder into it.
/// So `anim_frame <= 0.0` is a sentinel, while `anim_frame <= 5.0` a few lines
/// away in the same file is a genuine "within the first five frames" test.
/// Both readings are correct and they coexist.
///
/// Lengths come from two different places, and which one matters per status:
///
/// * From `FTAttributes`: [`Status::KneeBend`] (`kneebend_anim_length`, Mario
///   3, Link 7, Metal Mario 8), [`Status::Dash`] → [`Status::Run`]
///   (`dash_to_run`, Mario 14), and the three walks (`walk*_anim_length`, used
///   only to keep the animation phase continuous across a speed change).
/// * From the animation files themselves — see [`AnimLengths`] — for the
///   statuses that end when their figatree script runs out.
///
/// `anim_length` is still `None` for the statuses that genuinely loop: Wait,
/// the walks, Run, Fall and SquatWait have no end, and leave by interruption.
/// How long the statuses that end on their own animation last.
///
/// These are not in `FTAttributes`. They are the total frame count of the
/// character's figatree script for that status, which `ssb-rom`'s `anim`
/// module reads out of the animation file and the pack carries per fighter.
///
/// A zero means the animation loops, which for a playable character never
/// happens; treating zero as "no length" therefore degrades to the old
/// interrupt-only behaviour rather than ending the status instantly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnimLengths {
    pub dash: f32,
    pub turn: f32,
    pub run_brake: f32,
    pub squat: f32,
    pub squat_rv: f32,
    pub landing: f32,
    pub pass: f32,
}

impl AnimLengths {
    /// Mario's, as `romtool anims` reads them. The default, so a fighter built
    /// without a pack still ends its statuses instead of standing in them.
    pub const MARIO: AnimLengths = AnimLengths {
        dash: 23.0,
        turn: 12.0,
        run_brake: 23.0,
        squat: 8.0,
        squat_rv: 12.0,
        landing: 7.0,
        pass: 25.0,
    };

    /// A length, or `None` when it is zero (a looping animation).
    fn len(frames: f32) -> Option<f32> {
        (frames > 0.0).then_some(frames)
    }
}

impl Default for AnimLengths {
    fn default() -> Self {
        AnimLengths::MARIO
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct StatusTiming {
    /// Frames of animation, if known.
    pub anim_length: Option<f32>,
    /// Playback rate. Landing after a fastfall plays at half speed, which
    /// doubles its real duration in frames.
    pub anim_speed: f32,
    /// The figatree loops: the clock wraps at `anim_length` instead of
    /// running past it, and a paused script resumes on the wrap.
    pub looping: bool,
}

impl StatusTiming {
    pub fn unknown() -> Self {
        StatusTiming {
            anim_length: None,
            anim_speed: 1.0,
            looping: false,
        }
    }

    pub fn frames(len: f32) -> Self {
        StatusTiming {
            anim_length: Some(len),
            anim_speed: 1.0,
            looping: false,
        }
    }

    pub fn at_speed(len: f32, speed: f32) -> Self {
        StatusTiming {
            anim_length: Some(len),
            anim_speed: speed,
            looping: false,
        }
    }

    /// `ftMainSetStatus` with an `anim_speed` of 0: the figatree, the
    /// status clock and the motion script hold.
    pub fn held() -> Self {
        StatusTiming {
            anim_length: None,
            anim_speed: 0.0,
            looping: false,
        }
    }

    /// A looping animation of `len` frames.
    pub fn looping(len: f32) -> Self {
        StatusTiming {
            anim_length: Some(len),
            anim_speed: 1.0,
            looping: true,
        }
    }

    /// Timing for a status whose length came from the animation files, where
    /// zero means the animation loops and the status can only be interrupted.
    pub fn animation(frames: f32, speed: f32) -> Self {
        StatusTiming {
            anim_length: AnimLengths::len(frames),
            anim_speed: speed,
            looping: false,
        }
    }
}

/// The figatree's clock state behind `gobj->anim_frame` (RE-474).
///
/// `ftAnimParseDObjFigatree` counts `anim_frame` up by `anim_speed`; a
/// `Loop` command at the figatree's end sets it to the overshoot (0 at
/// whole speeds) and plays on, an `End` sets it to the negative overshoot
/// and `gcPlayDObjAnimJoint` then stops the parse (`AOBJ_ANIM_NULL`), so
/// it stands there until the next figatree.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Clip {
    /// No walked figatree: the clock counts on.
    #[default]
    Unknown,
    /// Ends after this many frames.
    Ends(f32),
    /// Loops back to its first frame after this many.
    Loops(f32),
    /// Ended: the clock stands still.
    Stopped,
}

/// The `wait` countdown of the figatree's last scripted joint
/// (`ftAnimParseDObjFigatree`, `ftanim.c:74-121`), whose `End` decides the
/// play `ftAnimEndCheckSetStatus` sees `anim_frame <= 0` on. Each play
/// takes `anim_speed` off `wait` and, once it is `<= 0`, adds the next
/// block's payload until it is positive again or the script ends. At a
/// speed that is not dyadic the `f32` rounding differs from
/// [`StatusState::clock`]'s: Fox's `LandingAirNull` at
/// `F_PCT_TO_DEC(20)` ends on play 40, where the clock reaches 8 on 41.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EndCount {
    blocks: &'static [u8],
    next: u16,
    /// `DObj::anim_wait`.
    pub wait: f32,
    /// The parse reached `End`.
    pub ended: bool,
}

impl EndCount {
    /// The `AOBJ_ANIM_CHANGED` parse: `wait = -anim_frame`, no advance.
    pub fn start(blocks: &'static [u8], frame_begin: f32) -> Self {
        let mut c = EndCount {
            blocks,
            next: 0,
            wait: -frame_begin,
            ended: false,
        };
        c.parse();
        c
    }

    fn parse(&mut self) {
        while self.wait <= 0.0 {
            match self.blocks.get(usize::from(self.next)) {
                Some(&b) => {
                    self.wait += f32::from(b);
                    self.next += 1;
                }
                None => {
                    self.ended = true;
                    return;
                }
            }
        }
    }

    /// One play; whether the script has ended.
    pub fn play(&mut self, speed: f32) -> bool {
        if !self.ended {
            self.wait -= speed;
            if self.wait <= 0.0 {
                self.parse();
            }
        }
        self.ended
    }
}

/// What `ftMainSetStatus` does to the figatree when it enters a status.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ClipStart {
    /// A figatree of its own, started at `frame_begin`.
    Restart(Clip),
    /// No figatree of its own (`motion_id` -1, or `anim_file_id` 0): the
    /// playing one plays on.
    Keep,
    /// `motion_id` -2: the playing one stands still.
    Freeze,
}

impl Clip {
    /// One play's step of `anim_frame` past `ftAnimParseDObjFigatree`'s
    /// `Loop` and `End`.
    fn settle(&mut self, anim_frame: &mut f32) {
        match *self {
            Clip::Loops(len) if len > 0.0 => {
                while *anim_frame >= len {
                    *anim_frame -= len;
                }
            }
            Clip::Ends(len) if *anim_frame >= len => {
                *anim_frame = len - *anim_frame;
                *self = Clip::Stopped;
            }
            _ => {}
        }
    }
}

/// Where a jumpsquat's input came from, which decides how the jump is scaled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum JumpInput {
    #[default]
    None,
    /// The control stick was flicked up.
    Stick,
    /// A jump button was tapped. Only button jumps can be short-hopped.
    Button,
}

/// The per-frame input state the status machine reads.
///
/// This is `FTStruct::input.pl` plus the four tap/hold counters, which
/// `ftMainProcessInput` derives before any status callback runs. Deriving them
/// in one place is what lets every status share one notion of "tapped".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StickState {
    /// Stick this frame, clamped to ±[`STICK_MAX`].
    pub x: i8,
    pub y: i8,
    /// Stick last frame, for the crossing tests.
    pub prev_x: i8,
    pub prev_y: i8,
    /// Frames since the stick crossed ±[`STICK_DEADZONE`] on each axis, or
    /// [`STICKBUFFER_MAX`] while inside it. See the module docs — this is a
    /// counter, not an edge flag.
    pub tap_x: u8,
    pub tap_y: u8,
    /// `hold_stick_x`: the same count as `tap_x`, which no status consumes.
    pub hold_x: u8,
    /// `hold_stick_y`: unlike `tap_y`, interrupt checks never consume it.
    pub hold_y: u8,
    /// Jump buttons pressed this frame, and released this frame.
    pub jump_tapped: bool,
    pub jump_released: bool,
}

impl StickState {
    pub fn new() -> Self {
        StickState {
            tap_x: STICKBUFFER_MAX,
            tap_y: STICKBUFFER_MAX,
            hold_x: STICKBUFFER_MAX,
            hold_y: STICKBUFFER_MAX,
            ..Default::default()
        }
    }

    /// Advances one frame of input — `ftMainProcessInput` @ 0x800D9F60.
    ///
    /// The counter resets to 1 on the frame the stick crosses the deadzone
    /// *in a given direction*: crossing from +30 straight to -30 restarts it,
    /// because the test is per-sign and not on magnitude.
    pub fn step(&mut self, x: i8, y: i8, jump_tapped: bool, jump_released: bool) {
        self.prev_x = self.x;
        self.prev_y = self.y;
        self.x = clamp_stick(x);
        self.y = clamp_stick(y);
        self.tap_x = step_tap(self.tap_x, self.x as i32, self.prev_x as i32);
        self.hold_x = step_tap(self.hold_x, self.x as i32, self.prev_x as i32);
        self.tap_y = step_tap(self.tap_y, self.y as i32, self.prev_y as i32);
        self.hold_y = step_tap(self.hold_y, self.y as i32, self.prev_y as i32);
        self.jump_tapped = jump_tapped;
        self.jump_released = jump_released;
    }

    /// Stick X relative to a facing direction: positive is forward.
    pub fn forward(&self, facing: Facing) -> i32 {
        self.x as i32 * facing.sign() as i32
    }
}

fn clamp_stick(v: i8) -> i8 {
    (v as i32).clamp(-STICK_MAX, STICK_MAX) as i8
}

/// One axis of the tap counter, from `ftMainProcessInput`.
fn step_tap(current: u8, now: i32, prev: i32) -> u8 {
    let outside = |v: i32| v >= STICK_DEADZONE || v <= -STICK_DEADZONE;
    if !outside(now) {
        return STICKBUFFER_MAX;
    }
    // Same side of the deadzone as last frame: keep counting. Otherwise this
    // is the crossing frame and the count restarts at 1.
    let continued = (now >= STICK_DEADZONE && prev >= STICK_DEADZONE)
        || (now <= -STICK_DEADZONE && prev <= -STICK_DEADZONE);
    if continued {
        current.saturating_add(1).min(STICKBUFFER_MAX)
    } else {
        1
    }
}

/// The status machine's own working state, held alongside the fighter.
///
/// The original keeps this in `FTStruct::status_vars`, a union reused by every
/// status. Here the few fields the ported statuses need are named directly:
/// a union would save 20 bytes and cost the ability to assert on them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StatusState {
    pub status: AnyStatus,
    /// `gobj->anim_frame`: the figatree's clock, counting up by
    /// `anim_speed` from `frame_begin` until [`Clip`] loops or ends it
    /// (RE-474). The decomp's thresholds read this.
    pub anim_frame: f32,
    /// The figatree [`anim_frame`](Self::anim_frame) follows.
    pub clip: Clip,
    /// A `motion_id` of -2: `ftParamPlayAnim` skips the figatree, whose
    /// clock stands still until a status plays one again.
    pub clip_paused: bool,
    /// `AOBJ_ANIM_CHANGED` still pending: a figatree restarted outside
    /// `ftMainSetStatus` (whose own first parse consumes it), by a bare
    /// `lbCommonAddFighterPartsFigatree` (`gcAddDObjAnimJoint`). The next
    /// `ftAnimParseDObjFigatree` poses that frame without counting, so
    /// `anim_frame` stands one more play.
    pub clip_changed: bool,
    /// Bumped (wrapping) by the play that consumes
    /// [`clip_changed`](Self::clip_changed): the parse that poses frame 0 of
    /// a figatree restarted outside `ftMainSetStatus`. The drawn skeleton
    /// restarts when it changes; [`entry`](Self::entry) covers status sets.
    pub clip_restarts: u8,
    /// The figatree's end countdown, when the status's own figatree ends
    /// after its [`StatusTiming::anim_length`]: it, not
    /// [`clock`](Self::clock), decides [`StatusState::animation_ended`].
    pub end_count: Option<EndCount>,
    /// The status clock: `frame_begin` plus `anim_speed` per play, past
    /// the figatree's end (wrapped only by [`StatusTiming::looping`]). The
    /// port's [`StatusState::animation_ended`] and the drawn clip's start
    /// read it; the original has no such field.
    pub clock: f32,
    pub timing: StatusTiming,
    /// Jumpsquat: where the input came from, the best upward deflection seen
    /// so far, and whether the button was released early enough to short-hop.
    pub jump_input: JumpInput,
    pub jump_force: i8,
    pub is_shorthop: bool,
    /// `status_vars.common.turn`.
    pub turn: TurnVars,
    /// `status_vars.common.squat`.
    pub squat: SquatVars,
    /// The `frame_begin` the status was entered with. `ftMainSetStatus`
    /// starts the figatree there (`lbCommonAddFighterPartsFigatree`).
    pub anim_frame_begin: f32,
    /// Counts status entries, so a renderer can restart the clip when a
    /// status is entered again. `ftMainSetStatus` always restarts the
    /// figatree, even for the same status.
    pub entry: u32,
    /// `status_total_tics`: the frames in this status that ran with
    /// control on. `ftMainSetStatus` zeroes it and
    /// `ftMainProcUpdateInterrupt` counts it first thing, also in hitlag,
    /// unless `is_control_disable` (the entry, a locked pause). The
    /// camera's idle zoom-out reads it (`gmCameraCalcFighterZoomRange`).
    pub total_tics: u32,
    /// `status_vars.common.throwf.kneebend_anim_frame` and
    /// `...landing_anim_frame`: Donkey Kong's cargo jumpsquat and landing
    /// count their frames here, as both play at an animation speed of 0
    /// and `anim_frame` holds (RE-474). Each setter zeroes it.
    pub throwf_anim_frame: f32,
}

/// `ftCommonTurnStatusVars`: the pivot's state. `lr_turn` shares its word
/// with `ftCommonAttack4StatusVars::lr`, which
/// `ftCommonAttackS4CheckInterruptTurn` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnVars {
    /// Set on the flip frame (motion flag 1) and cleared at the end of the
    /// interrupt: the one frame a pivot can dash and replays the buffered
    /// A and B taps.
    pub is_allow_turn_direction: bool,
    /// Set on the flip frame: the specials and the non-smash attacks wait
    /// for it.
    pub is_disable_sa_interrupts: bool,
    /// A and B taps seen before the flip, replayed on it.
    pub button_mask: u16,
    /// The way a dash out of the turn goes, 0 for none yet.
    pub lr_dash: i32,
    /// The way the fighter is turning to.
    pub lr_turn: i32,
    /// Frames since a dash input, capped at 256: under 6 a forward smash
    /// reads the turn's direction instead of a fresh tap.
    pub attacks4_buffer: i32,
}

/// `ftCommonSquatStatusVars`. Its third word is
/// `ftCommonAttack4StatusVars::is_goto_attacklw4`, the frames a down smash
/// may still come out of the squat without a fresh flick.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SquatVars {
    pub is_allow_pass: bool,
    pub pass_wait: i32,
    pub lw4_wait: i32,
}

impl Default for TurnVars {
    fn default() -> Self {
        TurnVars {
            is_allow_turn_direction: false,
            is_disable_sa_interrupts: false,
            button_mask: 0,
            lr_dash: 0,
            lr_turn: 0,
            attacks4_buffer: 256,
        }
    }
}

impl Default for StatusState {
    fn default() -> Self {
        StatusState {
            status: AnyStatus::Common(Status::Wait),
            anim_frame: 0.0,
            clip: Clip::Unknown,
            clip_paused: false,
            clip_changed: false,
            end_count: None,
            clip_restarts: 0,
            clock: 0.0,
            timing: StatusTiming::unknown(),
            jump_input: JumpInput::None,
            jump_force: 0,
            is_shorthop: false,
            turn: TurnVars::default(),
            squat: SquatVars::default(),
            anim_frame_begin: 0.0,
            entry: 0,
            total_tics: 0,
            throwf_anim_frame: 0.0,
        }
    }
}

impl StatusState {
    /// Puts the status `t` frames in on both clocks, as a test's shortcut
    /// past the frames before.
    #[cfg(test)]
    pub fn set_time(&mut self, t: f32) {
        self.anim_frame = t;
        self.clock = t;
        self.end_count = None;
    }

    /// Whether the animation has run out (`ftAnimEndCheckSetStatus`'s
    /// `anim_frame <= 0`), when its length is known.
    ///
    /// A status with no length of its own whose figatree loops ends each
    /// time the loop wraps: `ftAnimParseDObjFigatree`'s `Loop` sets
    /// `anim_frame` to the overshoot (0 at whole speeds), which the test
    /// reads as the end (`ftanim.c:304-319`; Fox's `CliffCatch`, 4 frames).
    /// Otherwise `false` for a status whose length lives in unextracted
    /// animation data — such a status ends only by being interrupted.
    pub fn animation_ended(&self) -> bool {
        // The compare reads a defined length, never a `None`'s unwritten
        // payload, which LLVM may compare before the tag test (RE-531).
        if let Some(c) = &self.end_count {
            return c.ended;
        }
        let (known, len) = ssb_engine::math::defined_or(self.timing.anim_length, 0.0);
        if known {
            return self.clock >= len;
        }
        // Past the entry: the setter's own first pose (`frame_begin`) is
        // not a wrap.
        matches!(self.clip, Clip::Loops(n) if n > 0.0)
            && self.anim_frame <= 0.0
            && self.clock > self.anim_frame_begin
    }
}

// ---------------------------------------------------------------------------
// Shield/guard
// ---------------------------------------------------------------------------

/// `FTCOMMON_GUARD_*` — `ft/ftcommon.h`. `SETOFF_MUL` is the `REGION_US`
/// value; the JP/EU build uses 1.75 instead.
pub const GUARD_HEALTH_MAX: f32 = 55.0;
/// The value shield health is reset to after a break —
/// `ftMainProcParams` @ `ftmain.c:3852` (also `ftCommonFuraFura`'s own
/// reset once the break's fly/fall/down chain lands there, which this batch
/// does not port — see [`set_shield_break_fly`]).
pub const GUARD_HEALTH_BREAK_RESPAWN: f32 = 30.0;
pub const GUARD_RELEASE_LAG: i32 = 8;
pub const GUARD_DECAY_INT: i32 = 16;
pub const GUARD_SETOFF_MUL: f32 = 1.62;
pub const GUARD_SETOFF_ADD: f32 = 4.0;
pub const GUARD_VEL_MUL: f32 = 2.0;
/// `ftMainProcParams` @ `ftmain.c:3838`: frames between passive shield-health
/// regen ticks while not shielding and below max.
pub const GUARD_HEAL_INTERVAL: f32 = 10.0;

/// `FTStruct`'s shield fields: `shield_health`/`shield_damage` live directly
/// on `FTStruct` in the original (they persist across Guard's own statuses,
/// unlike `status_vars.common.guard`'s `release_lag`/`decay_wait`/
/// `is_release`, which really is part of the status union) — grouped here
/// instead because nothing else needs them split.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GuardState {
    pub shield_player: Option<u8>,
    /// `status_vars.common.guard.slide_tics`: dash/run throw window.
    pub slide_tics: i32,
    pub shield_health: f32,
    /// The damage of the hit that last triggered `GuardSetOff` — drives its
    /// pushback and stun length. The frame's hits accumulate in
    /// `crate::combat::FrameHits::shield_damage_total` (`ftmain.c:2069`).
    pub shield_damage: f32,
    pub release_lag: i32,
    pub decay_wait: i32,
    /// Set the frame the shield button comes up; the shield keeps ticking
    /// until `release_lag` also reaches zero.
    pub is_release: bool,
    pub setoff_frames: f32,
    /// Frames until the next point of passive regen while not shielding.
    pub heal_wait: f32,
    /// `status_vars.common.guard.is_setoff`: the shield was hit since it
    /// went up. A grab out of it is a shield grab (half throw damage).
    pub is_setoff: bool,
    /// `FTStruct::is_shield`: the shield bubble is up and catches hits.
    /// It outlives the button by `release_lag` frames, into `GuardOff`.
    pub is_shield: bool,
    /// `status_vars.common.guard.angle_i`: which 45-degree sector of
    /// `shield_anim_joints` the stick points into.
    pub angle_i: i32,
    /// `angle_f`: degrees into that sector, the frame the sector's scripts
    /// start at.
    pub angle_f: f32,
    /// `shield_rotate_range`: stick deflection, 0..=1. It blends the tilted
    /// pose back toward the neutral shield pose.
    pub shield_rotate_range: f32,
    /// The shield effect's `effect_vars.shield.is_damage_shield`:
    /// `ftCommonGuardSetOffSetStatus` sets it and the effect's next
    /// `efManagerShieldProcUpdate` clears it, so the bubble draws the grey
    /// damage row of `dEFManagerShieldColors` for one frame (RE-418).
    pub is_damage_shield: bool,
}

impl Default for GuardState {
    fn default() -> Self {
        GuardState {
            slide_tics: 0,
            shield_health: GUARD_HEALTH_MAX,
            shield_damage: 0.0,
            shield_player: None,
            release_lag: 0,
            decay_wait: 0,
            is_release: false,
            setoff_frames: 0.0,
            heal_wait: GUARD_HEAL_INTERVAL,
            is_setoff: false,
            is_shield: false,
            angle_i: 0,
            angle_f: 0.0,
            shield_rotate_range: 0.0,
            is_damage_shield: false,
        }
    }
}

/// `FTCOMMON_GUARD_ANGLE_MAX`.
pub const GUARD_ANGLE_MAX: f32 = 359.0;

/// `ftCommonGuardUpdateShieldAngle` @ `ftcommonguard1.c:130`: the stick
/// picks the shield tilt. The angle is measured from facing-forward, counter
/// clockwise, and split into a 45-degree sector and the degrees into it.
pub fn guard_update_shield_angle(f: &mut Fighter) {
    let x = f32::from(f.input.stick_x);
    let y = f32::from(f.input.stick_y);
    let mut angle_r = ssb_engine::math::sy_arc_tan2(y, x * f.facing.sign());
    if angle_r < 0.0 {
        angle_r += 360.0 * (core::f32::consts::PI / 180.0);
    }
    let angle_d = (angle_r / core::f32::consts::PI * 180.0).clamp(0.0, GUARD_ANGLE_MAX);
    f.guard.angle_i = (angle_d / 45.0) as i32;
    f.guard.angle_f = angle_d - f.guard.angle_i as f32 * 45.0;
    let range = ssb_engine::math::sqrt(x * x + y * y) / STICK_MAX as f32;
    f.guard.shield_rotate_range = range.min(1.0);
}

/// Which of the guard joint updates the original runs for the fighter's
/// status, for a renderer that poses the shield.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShieldPose {
    /// `ftCommonGuardUpdateJoints`: `GuardOn` and `GuardOff` play their own
    /// clip; only `YRotN`, the shield's joint, takes the sector script.
    ShieldJoint,
    /// `ftCommonGuardInitJoints`: `Guard` and `GuardSetOff` replace every
    /// joint the sector script names, blended toward the neutral pose.
    AllJoints,
}

/// The shield pose the current status calls for, if any.
pub fn shield_pose(f: &Fighter) -> Option<ShieldPose> {
    match f.status.status {
        AnyStatus::Common(Status::Guard | Status::GuardSetOff) => Some(ShieldPose::AllJoints),
        AnyStatus::Common(Status::GuardOn | Status::GuardOff) if f.guard.is_shield => {
            Some(ShieldPose::ShieldJoint)
        }
        _ => None,
    }
}

/// `ftCommonGuardCheckScheduleRelease` @ `ftcommonguard1.c:25`: the shield
/// button coming up schedules the release; it does not drop the shield
/// itself, which is [`guard_update_shield_vars`]'s job.
pub fn guard_check_schedule_release(f: &mut Fighter) {
    if !f.input.buttons.contains(ssb_engine::input::N64Buttons::Z) {
        f.guard.is_release = true;
    }
}

/// `ftCommonGuardUpdateShieldVars` @ `ftcommonguard1.c:72`: while the
/// bubble is up it decays one point every 16 frames, and once the button is
/// up and `release_lag` has run out the bubble drops (`is_shield = FALSE`).
/// Yoshi's egg takes its hurtboxes back when it drops.
pub fn guard_update_shield_vars(f: &mut Fighter) {
    if !f.guard.is_shield {
        return;
    }
    let mut lag_end = false;
    let mut lag_decrement = true;
    if f.guard.decay_wait != 0 {
        f.guard.decay_wait -= 1;
        if f.guard.decay_wait == 0 {
            f.guard.shield_health -= 1.0;
            if f.guard.shield_health > 0.0 {
                f.guard.decay_wait = GUARD_DECAY_INT;
            } else {
                lag_end = true;
                lag_decrement = false;
            }
        }
    }
    if lag_decrement {
        if f.guard.release_lag != 0 {
            f.guard.release_lag -= 1;
        }
        lag_end = f.guard.release_lag == 0 && f.guard.is_release;
    }
    if lag_end {
        if f.kind == crate::fighter::FighterKind::Yoshi {
            // The port's raised egg shield is the live attachment (RE-418).
            // `ftCommonGuardUpdateShieldVars` places shell fragments at YRotN.
            f.model_parts.reset_all();
            crate::hurtbox::set_hit_status_part_all(f, crate::combat::HitStatus::Normal);
            let pos = f.joint_query(3, ssb_engine::math::Vec3::ZERO);
            f.effects.push(crate::fteffect::FighterEffect::At {
                kind: crate::fteffect::kind::EGG_BREAK,
                pos,
            });
        }
        f.guard.is_shield = false;
    }
}

/// `ftCommonGuardOnSetHitStatusYoshi` / `ftCommonGuardSetHitStatusYoshi`:
/// Yoshi's egg shield is his hurtboxes, invincible while it forms, then all
/// but his root intangible.
fn guard_yoshi_hit_status(f: &mut Fighter, forming: bool) {
    use crate::combat::HitStatus;
    for joint in [5, 6, 7, 15, 11, 16, 12, 27, 22, 28, 23] {
        let status = if forming {
            HitStatus::Invincible
        } else if joint == 5 {
            HitStatus::Normal
        } else {
            HitStatus::Intangible
        };
        crate::hurtbox::set_hit_status_part_id(f, joint, status);
    }
}

fn guard_timing(f: &Fighter, status: Status) -> StatusTiming {
    match crate::motion::anim_length(f.kind, status.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    }
}

/// `ftCommonGuardOnSetStatus` @ `ftcommonguard1.c:415`. The caller passes
/// `slide_tics` (only item throws read it): `0` from
/// [`check_guard_on`], the dash's `20 - anim_frame` or the run's `4` from
/// [`check_guard_on_dash_run`].
pub fn set_guard_on(f: &mut Fighter, slide_tics: i32) {
    let t = guard_timing(f, Status::GuardOn);
    set_status(f, Status::GuardOn, 0.0, t);
    play_anim_events(f);
    if f.guard.shield_health > 0.0 {
        if f.kind == crate::fighter::FighterKind::Yoshi {
            guard_yoshi_hit_status(f, true);
        } else {
            f.guard.is_shield = true;
        }
    }
    guard_update_joints(f);
    f.guard.release_lag = GUARD_RELEASE_LAG;
    f.guard.decay_wait = GUARD_DECAY_INT;
    f.guard.is_release = false;
    f.guard.is_setoff = false;
    f.guard.slide_tics = slide_tics;
    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMGuardOn);
}

/// `ftCommonGuardOnCheckInterruptCommon` @ `ftcommonguard1.c:460`. Sits
/// exactly where `ftCommonGroundCheckInterrupt` (`fighter.h`) puts it: right
/// after `Attack1`, before every other ground check.
pub fn check_guard_on(f: &mut Fighter) -> bool {
    check_guard_on_dash_run(f, 0)
}

/// `ftCommonGuardOnCheckInterruptDashRun` @ `ftcommonguard1.c:466` (and
/// `ftCommonGuardOnCheckInterruptSuccess`): the dash's early branch passes
/// `20.0F - anim_frame` (`ftcommondash.c:61`), the run `4`
/// (`ftcommonrun.c:17`).
pub fn check_guard_on_dash_run(f: &mut Fighter, slide_tics: i32) -> bool {
    if f.input.buttons.contains(ssb_engine::input::N64Buttons::Z) && f.guard.shield_health > 0.0 {
        set_guard_on(f, slide_tics);
        return true;
    }
    false
}

/// `ftCommonGuardSetStatus` @ `ftcommonguard1.c:491`.
pub fn set_guard(f: &mut Fighter) {
    let t = guard_timing(f, Status::Guard);
    set_any_status_preserve(f, Status::Guard.into(), 0.0, t, Preserve::HITSTATUS);
    guard_init_joints(f);
    f.guard.is_shield = true;
}

/// `ftCommonGuardUpdateJoints`' gameplay half: the angle, while the shield
/// is up. The pose itself is the renderer's ([`shield_pose`]).
fn guard_update_joints(f: &mut Fighter) {
    if f.guard.is_shield {
        guard_update_shield_angle(f);
    }
}

/// `ftCommonGuardInitJoints`' gameplay half: `GuardSetOff` keeps the angle
/// it was hit at. `lbCommonAddDObjAnimJointAll(XRotN, shield_anim_joints
/// [angle_i], angle_f)` sets `gobj->anim_frame` to `angle_f`, and the
/// `ftMainPlayAnimEventsAll` after it leaves it there: the figatree clock
/// reads the degrees into the sector (RE-474). The status clock, which the
/// drawn pose follows, is untouched.
fn guard_init_joints(f: &mut Fighter) {
    if f.status.status != Status::GuardSetOff {
        guard_update_shield_angle(f);
    }
    f.status.anim_frame = f.guard.angle_f;
}

/// `ftCommonGuardOffSetStatus` @ `ftcommonguard2.c:78`: the bubble stays up
/// until `ftCommonGuardUpdateShieldVars` drops it.
pub fn set_guard_off(f: &mut Fighter) {
    let flag = f.guard.is_shield;
    let t = guard_timing(f, Status::GuardOff);
    set_any_status_preserve(f, Status::GuardOff.into(), 0.0, t, Preserve::HITSTATUS);
    play_anim_events(f);
    f.guard.is_shield = flag;
    guard_update_joints(f);
    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMGuardOff);
}

/// `ftCommonGuardSetStatusFromEscape` / `ftCommonGuardCheckInterruptEscape`:
/// Yoshi can keep shielding out of a roll.
pub fn check_guard_from_escape(f: &mut Fighter) -> bool {
    if !(f.input.buttons.contains(ssb_engine::input::N64Buttons::Z) && f.guard.shield_health > 0.0)
    {
        return false;
    }
    let t = guard_timing(f, Status::GuardOn);
    set_status(f, Status::GuardOn, 0.0, t);
    play_anim_events(f);
    if f.kind == crate::fighter::FighterKind::Yoshi {
        guard_yoshi_hit_status(f, false);
    }
    if f.guard.shield_health > 0.0 {
        f.guard.is_shield = true;
    }
    guard_update_joints(f);
    f.guard.release_lag = GUARD_RELEASE_LAG;
    f.guard.decay_wait = GUARD_DECAY_INT;
    f.guard.is_release = false;
    f.guard.slide_tics = 0;
    f.guard.is_setoff = false;
    set_guard(f);
    true
}

/// `ftCommonGuardCommonProcInterrupt`: [`guard_interrupt`], else a pipe.
fn guard_common_interrupt(f: &mut Fighter) -> bool {
    guard_interrupt(f) || crate::dokan::check(f)
}

/// `ftCommonGuardCheckInterrupt`: item throw, roll, grab, jump or drop through.
fn guard_interrupt(f: &mut Fighter) -> bool {
    crate::item_throw::check_guard(f)
        || crate::reaction::check_escape_guard(f)
        || crate::grab::check_catch_guard(f)
        || check_guard_kneebend(f)
        || check_guard_pass(f)
}

/// `ftCommonGuardKneeBendCheckInterruptGuard`: a jump input while Z is held.
fn check_guard_kneebend(f: &mut Fighter) -> bool {
    let input = jump_input_type(f, KNEEBEND_STICK_MIN);
    if input != JumpInput::None && f.input.buttons.contains(N64Buttons::Z) {
        set_kneebend_status(f, Status::GuardKneeBend, input);
        return true;
    }
    false
}

/// `ftCommonGuardPassCheckInterruptGuard`.
fn check_guard_pass(f: &mut Fighter) -> bool {
    let passable = f.floor.map(|s| s.passable()).unwrap_or(false);
    if f.stick.y as i32 <= PASS_STICK_MIN
        && f.stick.tap_y < PASS_BUFFER_TICS_MAX
        && passable
        && f.input.buttons.contains(N64Buttons::Z)
    {
        set_pass_status(f, Status::GuardPass);
        return true;
    }
    false
}

/// `ftCommonShieldBreakFlyCommonSetStatus`: the break's effect, the 1P
/// stats, then [`crate::reaction`] runs the chain.
pub fn set_shield_break_fly(f: &mut Fighter) {
    use crate::fteffect::{kind, FighterEffect};
    if f.kind == crate::fighter::FighterKind::Yoshi {
        // `efManagerYoshiEggExplodeMakeEffect` and `efManagerEggBreakMakeEffect`
        // at TopN's translation, as the egg's escape makes them.
        let pos = Vec3::new(f.pos.x, f.pos.y, 0.0);
        f.effects.push(FighterEffect::YoshiEggExplode { pos });
        f.effects.push(FighterEffect::At {
            kind: kind::EGG_BREAK,
            pos,
        });
    } else {
        // `efManagerShieldBreakMakeEffect` at YRotN
        // (`gmCollisionGetFighterPartsWorldPosition`).
        let pos = f.joint_query(crate::yoshi::EGGTHROW_JOINT, Vec3::ZERO);
        f.effects.push(FighterEffect::ShieldBreak { pos });
    }
    crate::combat::record_shield_break(f);
    crate::reaction::set_shield_break_fly(f);
}

/// `FTCOMMON_FURASLEEP_BREAKOUT_WAIT_DEFAULT` and the US
/// `FTCOMMON_FURASLEEP_BREAKOUT_WAIT_MIN`.
pub const FURASLEEP_BREAKOUT_WAIT_DEFAULT: i32 = 300;
pub const FURASLEEP_BREAKOUT_WAIT_MIN: i32 = 75;

/// `ftCommonFuraSleepSetStatus`: Sing's target sleeps for longer the less
/// damage it has taken, and mashes out through the capture breakout.
pub fn set_fura_sleep(f: &mut Fighter) {
    set_status(f, Status::FuraSleep, 0.0, StatusTiming::unknown());
    let wait = (FURASLEEP_BREAKOUT_WAIT_DEFAULT - i32::from(f.damage)).max(0)
        + FURASLEEP_BREAKOUT_WAIT_MIN;
    crate::grab::init_breakout(f, wait);
    crate::colanim::check_set(f, crate::colanim::ColAnimId::FIGHTER_FURA_SLEEP, 0);
}

/// `ftCommonGuardSetOffSetStatus` @ `ftcommonguard2.c:113`: a hit landing on
/// a shielding fighter pushes them back instead of dealing damage/hitstun —
/// [`crate::combat::proc_params`] calls this instead of the Damage-family
/// entry when the frame's hits met the shield.
///
/// `shield_lr`/`fp->lr` decide the pushback's direction: away from the
/// fighter's own facing when the hit came from the side already faced (the
/// ordinary case), toward it otherwise. Ground-only: shields are a grounded
/// status, so this only ever writes `vel_ground`, matching the original's
/// `fp->physics.vel_ground.x` write.
pub fn set_guard_set_off(f: &mut Fighter, hit_damage: f32, shield_lr: f32) {
    let t = guard_timing(f, Status::GuardSetOff);
    set_any_status_preserve(f, Status::GuardSetOff.into(), 0.0, t, Preserve::HITSTATUS);
    f.guard.shield_damage = hit_damage;
    let setoff_frames = hit_damage * GUARD_SETOFF_MUL + GUARD_SETOFF_ADD;
    f.guard.setoff_frames = setoff_frames;
    let lr = f.facing.sign();
    let dir = if lr == shield_lr { -1.0 } else { 1.0 };
    // `vel_ground.x` is facing-relative in the original.
    f.physics.vel_ground.x = lr * dir * setoff_frames * GUARD_VEL_MUL;
    // The effect is up whenever a shield takes a hit.
    f.guard.is_damage_shield = true;
    f.guard.is_shield = true;
    f.guard.is_setoff = true;
}

// ---------------------------------------------------------------------------
// KO / death / respawn: the statuses live in `crate::dead`.
// ---------------------------------------------------------------------------

/// A stage's blast-zone extents — `MPGroundData.map_bound_*`
/// (`ssb_rom::pack::StageDesc::bounds`). Passed in by the caller (mirroring
/// how [`Fighter::tick`] takes its floors) so Layer A stays free of the pack
/// format.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BlastZone {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

// ---------------------------------------------------------------------------
// Fastfall / FallSpecial
// ---------------------------------------------------------------------------

/// `FTCOMMON_FASTFALL_STICK_RANGE_MIN`/`_BUFFER_TICS_MAX` — `ft/ftcommon.h`.
pub const FASTFALL_STICK_RANGE_MIN: i32 = -53;
pub const FASTFALL_BUFFER_TICS_MAX: u8 = 4;

/// `ftPhysicsCheckSetFastFall` @ `ftphysics.c:231`, with its white
/// `FastFall` flash (run at once when it starts). A one-shot
/// per-airtime latch — `is_fastfall` only clears again on landing
/// (`Fighter::land`) — so this only ever fires once per fall. Was
/// previously never called from anywhere in this codebase: `Fighter::tick_air`
/// read `physics.is_fastfall` but nothing ever set it from a real input,
/// so a downward flick while falling did nothing. Now called from
/// `air_physics` for the statuses whose `proc_physics` reaches it
/// (`ftPhysicsApplyAirVelDriftFastFall` and a few own callbacks); the
/// `ftPhysicsApplyAirVelDrift`/`Friction` ones go through [`generic_air_vel`].
pub fn check_set_fast_fall(f: &mut Fighter) {
    if !f.physics.is_fastfall
        && f.physics.vel_air.y < 0.0
        && (f.stick.y as i32) <= FASTFALL_STICK_RANGE_MIN
        && f.stick.tap_y < FASTFALL_BUFFER_TICS_MAX
    {
        f.physics.is_fastfall = true;
        f.stick.tap_y = STICKBUFFER_MAX;
        if crate::colanim::check_set(f, crate::colanim::ColAnimId::FIGHTER_FAST_FALL, 0) {
            crate::colanim::run_update(f);
        }
    }
}

/// `ftCommonFallSpecialSetStatus`/status_vars, including its pass callback.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FallSpecialState {
    pub is_allow_pass: bool,
    /// Air-drift clamp for this particular use, already multiplied by
    /// `attr.air_speed_max_x` — a recovery move's own drift multiplier,
    /// not the fighter's normal one.
    pub drift: f32,
    pub is_goto_landing: bool,
    pub landing_lag: f32,
    pub is_allow_interrupt: bool,
    /// `false` selects the terminal-velocity-clamped fall
    /// `ftCommonFallSpecialProcPhysics` uses by default; `true` selects
    /// plain default gravity instead (used by moves that keep accelerating
    /// rather than settling immediately).
    pub is_fall_accelerate: bool,
    /// `status_vars.common.landing.is_allow_interrupt` of the
    /// `LandingFallSpecial` that follows.
    pub landing_allow_interrupt: bool,
}

/// Motion-script state used by `ftMarioSpecialHiProcInterrupt`. The script's
/// flag 2 is a one-shot: it selects Mario's launch-facing direction once, at
/// the same frame flag 1 enables TransN motion.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MarioSpecialHiState {
    pub launch_started: bool,
}

/// `ftMarioSpecialNInitStatusVars`: the accessory callback consumes motion
/// script flag 0 once, so a ground/air map transition must preserve this flag
/// rather than creating another Fireball at the same animation frame.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct MarioSpecialNState {
    pub spawned: bool,
}

/// Persistent charge and per-status flags from `FTDonkeyStatusVars::specialn`
/// and `FTPassiveVars::donkey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DonkeySpecialNState {
    pub charge_level: u8,
    pub attack_charge: u8,
    pub release: bool,
    pub charging: bool,
    pub cancel: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DonkeySpecialLwState {
    pub loop_requested: bool,
}

/// Fox's Blaster event flags: each status entry fires once, then B can
/// restart the move after the source script's flag-1 gate.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoxSpecialNState {
    pub spawned: bool,
}

/// `ftFoxSpecialHiStatusVars`, retained across ground/air switches.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FoxSpecialHiState {
    pub pass_timer: u8,
    pub gravity_delay: u8,
    pub launch_delay: u8,
    pub travel_frames: u8,
    pub decelerate_wait: u8,
    pub angle: f32,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct FoxSpecialLwState {
    pub release_lag: u8,
    pub released: bool,
    pub gravity_delay: u8,
    pub turn_frames: u8,
    pub turned: bool,
    /// TopN's `rotate.y` while turning: `lr * 90°` from `ftMainSetStatus`,
    /// stepped by [`fox_reflector_turn_dec_frames`]. Read through
    /// [`fox_reflector_model_yaw`].
    pub yaw: f32,
    /// `status_vars.fox.speciallw.effect_gobj`. Presentation only; read it
    /// through [`fox_reflector_effect`].
    pub effect: Option<FoxReflectorEffect>,
}

/// The Reflector's hexagon (`efManagerFoxReflectorMakeEffect`): how many
/// times `efManagerFoxReflectorProcUpdate` has run, and the last animation
/// `ftFoxSpecialLwUpdateEffect` handed it. The process plays the current
/// table, moves Start and Hit on to Loop and ejects the effect when End
/// ends, then applies a pending request (`efManagerFoxReflectorSetAnimID`:
/// add the table and play it once). A request replaces the whole table, so
/// the last one and the runs since it give the effect's state.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct FoxReflectorEffect {
    /// Process runs, the one on the frame it was made included.
    pub ticks: u16,
    /// `(run, dEFManagerFoxReflectorAnimJointOffsets index)` of the last
    /// request: 1 Loop, 2 Hit, 3 End.
    pub request: Option<(u16, u8)>,
}

/// `ftMarioSpecialLwStatusVars` plus the persistent tornado-rise expenditure.
/// Flag 3 gates B-tap rises; flag 1 starts reducing the horizontal clamp at
/// the finisher; flag 2 in the air spends the aerial rise
/// (`passive_vars.mario.is_expend_tornado`, `ftmariospeciallw.c:41`) until
/// the next landing or ledge catch clears it
/// (`mpCommonSetFighterLandingParams`, `mpcommon.c:442-457`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarioSpecialLwState {
    pub friction: f32,
    pub rise_enabled: bool,
    pub rise_exhausted: bool,
    /// `status_vars.mario.speciallw.dust_effect_int`.
    pub dust_effect_int: i32,
}

impl Default for MarioSpecialLwState {
    fn default() -> Self {
        MarioSpecialLwState {
            friction: 0.0,
            rise_enabled: false,
            rise_exhausted: false,
            dust_effect_int: 0,
        }
    }
}

/// `FTCOMMON_FALLSPECIAL_SKIPLANDING_VEL_Y_MAX` — `ft/ftcommon.h`.
pub const FALLSPECIAL_SKIPLANDING_VEL_Y_MAX: f32 = -20.0;

/// `ftCommonFallSpecialSetStatus` @ `ftcommonfallspecial.c:72`, minus the
/// collision-animation/rumble side effects.
/// This is the shared "helpless fall" a recovery move lands in after its own
/// launch phase — every fighter's up-special that has one calls into this
/// same status rather than defining its own.
pub fn set_fall_special(
    f: &mut Fighter,
    drift_mul: f32,
    is_fall_accelerate: bool,
    is_goto_landing: bool,
    landing_lag: f32,
    is_allow_interrupt: bool,
) {
    let drift = f.attributes.air_speed_max_x * drift_mul;
    set_any_status_preserve(
        f,
        Status::FallSpecial.into(),
        0.0,
        StatusTiming::unknown(),
        Preserve::FASTFALL,
    );
    physics::clamp_air_vel_x(&mut f.physics, drift);
    f.physics.jumps_used = f.attributes.jumps_max;
    f.fall_special = FallSpecialState {
        is_allow_pass: true,
        drift,
        is_goto_landing,
        landing_lag,
        is_allow_interrupt,
        is_fall_accelerate,
        landing_allow_interrupt: false,
    };
    crate::colanim::check_set(f, crate::colanim::ColAnimId::FIGHTER_FALL_SPECIAL, 0);
    crate::public::try_play_fall_special_react(f.port, f.pos.y);
    f.is_special_interrupt = true;
}

/// `ftMarioSpecialNSetStatus` @ 0x80156014.
pub fn set_mario_special_n(f: &mut Fighter) {
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialN),
        0.0,
        StatusTiming::frames(MARIO_FIREBALL_LENGTH_FRAMES),
    );
    // The setter plays the first frame (RE-468).
    play_anim_events(f);
    f.mario_special_n = MarioSpecialNState::default();
}

/// `ftMarioSpecialAirNSetStatus` @ 0x80156054.
pub fn set_mario_special_air_n(f: &mut Fighter) {
    set_any_status_preserve(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirN),
        0.0,
        StatusTiming::frames(MARIO_FIREBALL_LENGTH_FRAMES),
        Preserve::FASTFALL,
    );
    play_anim_events(f);
    f.mario_special_n = MarioSpecialNState::default();
}

/// `ftFoxSpecialNSetStatus` / `ftFoxSpecialAirNSetStatus`; durations from
/// US ROM figatree files 779 and 780.
pub fn set_fox_special_n(f: &mut Fighter) {
    let (status, length) = if f.situation == Situation::Ground {
        (FoxStatus::SpecialN, 55.0)
    } else {
        (FoxStatus::SpecialAirN, 45.0)
    };
    // `ftFoxSpecialAirNSetStatus` keeps `is_fastfall`.
    let preserve = if status == FoxStatus::SpecialAirN {
        Preserve::FASTFALL
    } else {
        Preserve::NONE
    };
    set_any_status_preserve(
        f,
        AnyStatus::Fox(status),
        0.0,
        StatusTiming::frames(length),
        preserve,
    );
    // The setter plays the first frame (RE-468: the opening's Fox shows
    // `anim_frame` 1 on the N64's first frame).
    play_anim_events(f);
    f.fox_special_n = FoxSpecialNState::default();
    // `ftFoxSpecialNProcUpdate`'s repeat path calls `ftParamSetMotionID`, so
    // every blaster shot is a new motion.
    f.set_motion_id(crate::stale::MotionAttackId::SpecialN);
}

/// `ftFoxSpecialLwStartSetStatus` and aerial counterpart.
pub fn set_fox_special_lw_start(f: &mut Fighter) {
    let ground = f.situation == Situation::Ground;
    let status = if ground {
        FoxStatus::SpecialLwStart
    } else {
        FoxStatus::SpecialAirLwStart
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::frames(4.0));
    // The setter plays the first frame (RE-473: the N64's Reflector start
    // shows `anim_frame` 1 and loops 3 frames on, on the ground and in the
    // air).
    play_anim_events(f);
    // `ftFoxSpecialLwStartInitStatusVars`, after the first frame's events:
    // flag 2 = 4 is "no request", and the hexagon is made, its own process
    // running once this frame.
    f.motion_script.flags[2] = 4;
    f.fox_special_lw = FoxSpecialLwState {
        release_lag: 18,
        gravity_delay: 4,
        effect: Some(FoxReflectorEffect {
            ticks: 1,
            request: None,
        }),
        ..Default::default()
    };
    if !ground {
        f.physics.vel_air.y = 0.0;
        f.physics.vel_air.x /= 2.0;
    }
}

fn set_fox_special_lw_phase(f: &mut Fighter, phase: u8) {
    let ground = f.situation == Situation::Ground;
    let (status, timing) = match (phase, ground) {
        (0, true) => (FoxStatus::SpecialLwLoop, StatusTiming::unknown()),
        (0, false) => (FoxStatus::SpecialAirLwLoop, StatusTiming::unknown()),
        (1, true) => (FoxStatus::SpecialLwTurn, StatusTiming::unknown()),
        (1, false) => (FoxStatus::SpecialAirLwTurn, StatusTiming::unknown()),
        (2, true) => (FoxStatus::SpecialLwEnd, StatusTiming::frames(18.0)),
        (_, false) => (FoxStatus::SpecialAirLwEnd, StatusTiming::frames(18.0)),
        _ => unreachable!(),
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, timing);
    if phase == 1 {
        // `ftFoxSpecialLwTurnInitStatusVars` (ftfoxspeciallw.c:208-217):
        // the setter runs the first turn step itself, so the status lasts
        // three updates and `lr` flips in the setter.
        f.fox_special_lw.turn_frames = FOX_REFLECTOR_TURN_FRAMES;
        f.fox_special_lw.turned = false;
        f.fox_special_lw.yaw = f.topn_lr * f_clc_dtor32(90.0);
        fox_reflector_turn_dec_frames(f);
    }
}

/// `FTFOX_REFLECTOR_TURN_FRAMES` (ftfox.h:23).
const FOX_REFLECTOR_TURN_FRAMES: u8 = 4;

/// `ftFoxSpecialLwTurnDecTurnFrames` @ 0x8015CF50 (ftfoxspeciallw.c:175-189).
fn fox_reflector_turn_dec_frames(f: &mut Fighter) {
    f.fox_special_lw.turn_frames = f.fox_special_lw.turn_frames.saturating_sub(1);
    if !f.fox_special_lw.turned && f.fox_special_lw.turn_frames <= FOX_REFLECTOR_TURN_FRAMES {
        f.fox_special_lw.turned = true;
        // Writes `lr` alone.
        set_lr(f, f.facing.flipped());
    }
    f.fox_special_lw.yaw += f_clc_dtor32(-(180.0 / FOX_REFLECTOR_TURN_FRAMES as f32));
}

/// TopN's yaw while the Reflector turns (`ftFoxSpecialLwTurnDecTurnFrames`
/// steps it from the `lr * 90°` `ftMainSetStatus` wrote).
pub fn fox_reflector_model_yaw(f: &Fighter) -> Option<f32> {
    matches!(
        f.status.status,
        AnyStatus::Fox(FoxStatus::SpecialLwTurn | FoxStatus::SpecialAirLwTurn)
    )
    .then_some(f.fox_special_lw.yaw)
}

/// The Reflector's hexagon while it exists: every Reflector status passes
/// `FTSTATUS_PRESERVE_EFFECT` to the next; any other status stops it.
pub fn fox_reflector_effect(f: &Fighter) -> Option<FoxReflectorEffect> {
    f.fox_special_lw.effect.filter(|_| {
        matches!(
            f.status.status,
            AnyStatus::Fox(
                FoxStatus::SpecialLwStart
                    | FoxStatus::SpecialLwLoop
                    | FoxStatus::SpecialLwTurn
                    | FoxStatus::SpecialLwHit
                    | FoxStatus::SpecialLwEnd
                    | FoxStatus::SpecialAirLwStart
                    | FoxStatus::SpecialAirLwLoop
                    | FoxStatus::SpecialAirLwTurn
                    | FoxStatus::SpecialAirLwHit
                    | FoxStatus::SpecialAirLwEnd
            )
        )
    })
}

/// `efManagerFoxReflectorProcUpdate`'s run this frame. The effect has no
/// `proc_lagstart` pause, so this also runs in hitlag.
pub fn tick_fox_reflector_effect(f: &mut Fighter) {
    if fox_reflector_effect(f).is_some() {
        if let Some(e) = f.fox_special_lw.effect.as_mut() {
            e.ticks = e.ticks.saturating_add(1);
        }
    }
}

/// `ftFoxSpecialLwUpdateEffect`, first in every Reflector `proc_update`:
/// hand the motion script's flag 2 to the hexagon, which applies it in
/// this frame's run.
fn update_fox_reflector_effect(f: &mut Fighter) {
    tick_fox_reflector_effect(f);
    let flag = f.motion_script.flags[2];
    if flag != 4 {
        if let Some(e) = f.fox_special_lw.effect.as_mut() {
            e.request = Some((e.ticks, flag as u8));
        }
        f.motion_script.flags[2] = 4;
    }
}

/// Reflector's hit response, entered by the match weapon collision pass.
pub fn set_fox_special_lw_hit(f: &mut Fighter) {
    let status = if f.situation == Situation::Ground {
        FoxStatus::SpecialLwHit
    } else {
        FoxStatus::SpecialAirLwHit
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::frames(6.0));
}

/// `ftFoxSpecialAirLwCommonProcPhysics`.
pub fn apply_fox_special_lw_air_physics(f: &mut Fighter) {
    if f.fox_special_lw.gravity_delay > 0 {
        f.fox_special_lw.gravity_delay -= 1;
    } else {
        physics::apply_gravity_clamp_tvel(&mut f.physics, 0.8, f.attributes.tvel_base);
    }
    if !physics::check_clamp_air_vel_x_dec(&mut f.physics, f.attributes.air_speed_max_x) {
        physics::apply_air_friction(&mut f.physics, &f.attributes);
    }
}

/// `ftFoxSpecialHiStartSetStatus` and aerial counterpart.
pub fn set_fox_special_hi_start(f: &mut Fighter) {
    let ground = f.situation == Situation::Ground;
    let status = if ground {
        FoxStatus::SpecialHiStart
    } else {
        FoxStatus::SpecialAirHiStart
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::frames(8.0));
    // The setter plays the first frame (RE-473: the N64's Fire Fox start
    // shows `anim_frame` 1 and holds 7 frames on).
    play_anim_events(f);
    f.fox_special_hi = FoxSpecialHiState {
        gravity_delay: 15,
        ..Default::default()
    };
    if ground {
        f.physics.vel_ground.x /= 2.0;
    } else {
        f.physics.vel_air.y = 0.0;
        f.physics.vel_air.x /= 2.0;
    }
}

fn set_fox_special_hi_hold(f: &mut Fighter) {
    let status = if f.situation == Situation::Ground {
        FoxStatus::SpecialHiHold
    } else {
        FoxStatus::SpecialAirHiHold
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::unknown());
    // `ftFoxSpecialHiHoldSetStatus` plays the first frame (RE-473).
    play_anim_events(f);
    f.fox_special_hi.launch_delay = 35;
}

/// `FTFOX_FIREFOX_BOUND_ANGLE` (`ftfox.h`): `F_CLC_DTOR32(20.0F)`, how far
/// past parallel a Fire Fox may meet a surface and slide along it
/// (`lbCommonCheckAdjustSim2D`).
pub(crate) const FIREFOX_BOUND_ANGLE: f32 = f_clc_dtor32(20.0);

fn set_fox_special_hi_travel(f: &mut Fighter) {
    let x = f.stick.x as f32;
    let y = f.stick.y as f32;
    let angled = x.abs() + y.abs() >= 45.0;
    // A flag and a defined floor: the gate must never read a `None`'s
    // unwritten payload (RE-531).
    let (on_floor, floor) = ssb_engine::math::defined_or(f.floor, crate::ground::Standing::NONE);
    let ground_normal = if on_floor {
        floor.normal
    } else {
        Vec2::new(0.0, 1.0)
    };
    // `ftFoxSpecialHiDecideSetStatus`: the ground branch needs a solid floor
    // (not `MAP_VERTEX_COLL_PASS`) and the stick at least 90 degrees from
    // its normal (`syVectorAngleDiff3D(floor_angle, stick) < F_CST_DTOR32(90)`
    // goes to `setair`).
    let on_ground = f.situation == Situation::Ground
        && angled
        && !floor.passable()
        && ssb_engine::math::sy_vector_angle_diff_3d(
            Vec3::new(ground_normal.x, ground_normal.y, 0.0),
            Vec3::new(x, y, 0.0),
        ) >= ssb_engine::math::f_cst_dtor32(90.0);
    // `ftParamSetStickLR`: unconditional on the ground path
    // (`ftFoxSpecialHiDecideSetStatus`), behind the 11-unit model threshold
    // in the air (`ftFoxSpecialAirHiSetStatusFromGround`).
    if on_ground || (angled && x.abs() >= 11.0) {
        f.facing = if x < 0.0 { Facing::Left } else { Facing::Right };
    }
    let angle = if on_ground {
        ssb_engine::math::sy_arc_tan2(-ground_normal.x * f.facing.sign(), ground_normal.y)
    } else if angled {
        ssb_engine::math::sy_arc_tan2(y, x * f.facing.sign())
    } else {
        core::f32::consts::FRAC_PI_2
    };
    let status = if on_ground {
        FoxStatus::SpecialHi
    } else {
        FoxStatus::SpecialAirHi
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::unknown());
    f.fox_special_hi.angle = angle;
    f.fox_special_hi.travel_frames = 30;
    f.fox_special_hi.pass_timer = 0;
    f.fox_special_hi.decelerate_wait = 0;
    if on_ground {
        f.physics.vel_ground.x = 115.0 * f.facing.sign();
    } else {
        let (sin, cos) = ssb_engine::math::sin_cos(angle);
        f.physics.vel_air.x = cos * 115.0 * f.facing.sign();
        f.physics.vel_air.y = sin * 115.0;
        // `ftFoxSpecialAirHiSetStatusFromGround` pitches the model last;
        // the grounded `ftFoxSpecialHiDecideSetStatus` does not.
        crate::model_pitch::special_hi(f);
        f.physics.jumps_used = f.attributes.jumps_max;
    }
}

fn set_fox_special_hi_end(f: &mut Fighter) {
    let status = if f.situation == Situation::Ground {
        FoxStatus::SpecialHiEnd
    } else {
        FoxStatus::SpecialAirHiEnd
    };
    let length = if f.situation == Situation::Ground {
        29.0
    } else {
        20.0
    };
    set_any_status(f, AnyStatus::Fox(status), 0.0, StatusTiming::frames(length));
}

/// Floor-only portion of `ftFoxSpecialAirHiProcMap`. The source redirects a
/// newly acquired shallow collision along the surface and keeps travel airborne.
/// Steeper contact enters bound if its approach exceeds 110 degrees from the
/// surface normal; other contacts finish on the ground.
pub fn fox_fire_fox_floor_contact(f: &mut Fighter, normal: Vec2, floor_y: f32) -> bool {
    if f.status.status != AnyStatus::Fox(FoxStatus::SpecialAirHi) {
        return false;
    }
    let floor_angle = Vec3::new(normal.x, normal.y, 0.0);
    if !f.map_contacts_prev.floor
        && ssb_engine::math::lb_common_check_adjust_sim_2d(
            &mut f.physics.vel_air,
            floor_angle,
            FIREFOX_BOUND_ANGLE,
        )
    {
        f.facing = if f.physics.vel_air.x >= 0.0 {
            Facing::Right
        } else {
            Facing::Left
        };
        // `fp->joints[nFTPartsJointTopN]->rotate.vec.f.y = lr * 90°`.
        f.topn_lr = f.facing.sign();
        f.fox_special_hi.angle = ssb_engine::math::sy_arc_tan2(
            f.physics.vel_air.y,
            f.physics.vel_air.x * f.facing.sign(),
        );
        // `coll_end`: `ftFoxSpecialHiUpdateModelPitch` (`ftfoxspecialhi.c:266`).
        crate::model_pitch::special_hi(f);
        f.pos.y = floor_y;
        return true;
    }
    if ssb_engine::math::sy_vector_angle_diff_3d(floor_angle, f.physics.vel_air)
        > ssb_engine::math::f_cst_dtor32(110.0)
    {
        // `mpProcessSetLandingFloor` and `mpCommonSetFighterLandingParams`
        // only: `ftFoxSpecialAirHiBoundSetStatus` keeps `ga` airborne, with
        // its velocity and jumps (`ftfoxspecialhi.c:459`).
        f.pos.y = floor_y;
        f.landing_params();
        set_any_status(
            f,
            AnyStatus::Fox(FoxStatus::SpecialAirHiBound),
            0.0,
            StatusTiming::frames(20.0),
        );
        f.motion_script.flags[1] = 0;
    } else {
        f.land(floor_y);
        set_fox_special_hi_end(f);
    }
    true
}

/// Fire Fox's own physics callbacks; the launched phase has no normal gravity.
pub fn apply_fox_special_hi_air_physics(f: &mut Fighter) {
    match f.status.status {
        AnyStatus::Fox(FoxStatus::SpecialAirHiStart | FoxStatus::SpecialAirHiHold) => {
            if f.fox_special_hi.gravity_delay > 0 {
                f.fox_special_hi.gravity_delay -= 1;
            } else {
                physics::apply_gravity_clamp_tvel(&mut f.physics, 0.5, f.attributes.tvel_base);
            }
            if !physics::check_clamp_air_vel_x_dec(&mut f.physics, f.attributes.air_speed_max_x) {
                physics::apply_air_friction(&mut f.physics, &f.attributes);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialAirHi) => {
            f.fox_special_hi.decelerate_wait = f.fox_special_hi.decelerate_wait.saturating_add(1);
            if f.fox_special_hi.decelerate_wait >= 2 {
                let (sin, cos) = ssb_engine::math::sin_cos(f.fox_special_hi.angle);
                f.physics.vel_air.x -= 3.035_714_4 * cos * f.facing.sign();
                f.physics.vel_air.y -= 3.035_714_4 * sin;
            }
        }
        // `ftPhysicsApplyAirVelDrift` (`ftfoxstatus.h:304`): the stick
        // drifts the fall, with no fast-fall check of its own (RE-503
        // measured the drift on the N64).
        AnyStatus::Fox(FoxStatus::SpecialAirHiEnd) => {
            if f.physics.is_fastfall {
                physics::apply_fast_fall(&mut f.physics, &f.attributes);
            } else {
                physics::apply_gravity_default(&mut f.physics, &f.attributes);
            }
            physics::apply_air_drift(&mut f.physics, &f.attributes, f.input.stick_x);
        }
        // `ftFoxSpecialAirHiBoundProcPhysics` (`ftfoxspecialhi.c:422`), its
        // airborne half: `ftPhysicsApplyAirVelTransNYZ`, then the air
        // friction, with no gravity. The grounded half is the default
        // `ftPhysicsApplyGroundVelFriction`.
        AnyStatus::Fox(FoxStatus::SpecialAirHiBound) => {
            let mut transn = f.physics;
            physics::apply_air_vel_transn_all(
                &mut transn,
                f.root_motion,
                f.facing.sign(),
                f.attributes.size,
            );
            f.physics.vel_air.y = transn.vel_air.y;
            f.physics.vel_air.z = transn.vel_air.z;
            if !physics::check_clamp_air_vel_x_dec(&mut f.physics, f.attributes.air_speed_max_x) {
                physics::apply_air_friction(&mut f.physics, &f.attributes);
            }
        }
        _ => {}
    }
}

pub fn apply_fox_special_hi_ground_physics(f: &mut Fighter) {
    if f.status.status == AnyStatus::Fox(FoxStatus::SpecialHi) {
        f.fox_special_hi.decelerate_wait = f.fox_special_hi.decelerate_wait.saturating_add(1);
        if f.fox_special_hi.decelerate_wait >= 2 {
            physics::apply_ground_friction(&mut f.physics, 3.035_714_4, f.facing.sign());
        }
    } else {
        physics::apply_ground_friction(&mut f.physics, 1.5, f.facing.sign());
    }
}

/// Ground-to-air map callback for Fire Fox's corresponding phases.
pub fn switch_fox_special_hi_air(f: &mut Fighter) {
    let (status, timing) = match f.status.status {
        AnyStatus::Fox(FoxStatus::SpecialHiStart) => {
            (FoxStatus::SpecialAirHiStart, StatusTiming::frames(8.0))
        }
        AnyStatus::Fox(FoxStatus::SpecialHiHold) => {
            (FoxStatus::SpecialAirHiHold, StatusTiming::unknown())
        }
        AnyStatus::Fox(FoxStatus::SpecialHi) => (FoxStatus::SpecialAirHi, StatusTiming::unknown()),
        _ => return,
    };
    // `mpCommonSetFighterAir` first in each switch (`ftfoxspecialhi.c:59`,
    // `:105`, `ftFoxSpecialAirHiSetStatus` `:271`).
    f.set_fighter_air();
    set_any_status(f, AnyStatus::Fox(status), f.status.anim_frame, timing);
    if status == FoxStatus::SpecialAirHi {
        f.physics.jumps_used = f.attributes.jumps_max;
    } else {
        physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
    }
}

/// `ftMarioSpecialAirNSwitchStatusGround` @ 0x80155F4C.
pub fn switch_mario_fireball_ground(f: &mut Fighter) {
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialN),
        f.status.anim_frame,
        StatusTiming::frames(MARIO_FIREBALL_LENGTH_FRAMES),
    );
}

/// `ftMarioSpecialNSwitchStatusAir` @ 0x80155FA0.
pub fn switch_mario_fireball_air(f: &mut Fighter) {
    f.become_airborne();
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirN),
        f.status.anim_frame,
        StatusTiming::frames(MARIO_FIREBALL_LENGTH_FRAMES),
    );
    physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
}

/// `ftDonkeySpecialNStartSetStatus` and its aerial counterpart: the setter
/// plays the first frame, then `ftDonkeySpecialNInitStatusVars`.
pub fn set_donkey_special_n(f: &mut Fighter) {
    let status = if f.is_grounded() {
        DonkeyStatus::SpecialNStart
    } else {
        DonkeyStatus::SpecialAirNStart
    };
    set_any_status_preserve(
        f,
        AnyStatus::Donkey(status),
        0.0,
        StatusTiming::frames(8.0),
        donkey_special_n_preserve(f),
    );
    play_anim_events(f);
    let charge = f.donkey_special_n.charge_level;
    f.donkey_special_n.release = charge == DONKEY_GIANTPUNCH_CHARGE_MAX;
    f.donkey_special_n.charging = false;
    f.donkey_special_n.cancel = false;
}

/// `FTDONKEY_GIANTPUNCH_CHARGE_MAX`.
const DONKEY_GIANTPUNCH_CHARGE_MAX: u8 = 10;
/// `FTDONKEY_GIANTPUNCH_CHRAGE_ANIM_SPEED`: a full charge's loop plays at
/// double speed.
const DONKEY_GIANTPUNCH_CHARGE_ANIM_SPEED: f32 = 2.0;
/// The charge loop's figatree (`DonkeySpecialNLoop`) wraps every 12 frames
/// (the ROM test `donkey_giant_punch_loop_is_12_frames`).
pub const DONKEY_SPECIAL_N_LOOP_FRAMES: f32 = 12.0;

/// The charge loop's timing: looping, at double speed once full
/// (`ftDonkeySpecialNLoopSetProcDamageAnimSpeed`).
fn donkey_charge_loop_timing(f: &Fighter) -> StatusTiming {
    StatusTiming {
        anim_length: Some(DONKEY_SPECIAL_N_LOOP_FRAMES),
        anim_speed: if f.donkey_special_n.charge_level == DONKEY_GIANTPUNCH_CHARGE_MAX {
            DONKEY_GIANTPUNCH_CHARGE_ANIM_SPEED
        } else {
            1.0
        },
        looping: true,
    }
}

/// `ftDonkeySpecialNLoopSetStatus` / `ftDonkeySpecialAirNLoopSetStatus`.
fn donkey_charge_loop(f: &mut Fighter) {
    let status = if f.is_grounded() {
        DonkeyStatus::SpecialNLoop
    } else {
        DonkeyStatus::SpecialAirNLoop
    };
    let timing = donkey_charge_loop_timing(f);
    set_any_status_preserve(
        f,
        AnyStatus::Donkey(status),
        0.0,
        timing,
        donkey_special_n_preserve(f),
    );
}

/// The aerial Giant Punch setters keep `is_fastfall`
/// (`FTSTATUS_PRESERVE_FASTFALL`); the grounded ones have none to keep.
fn donkey_special_n_preserve(f: &Fighter) -> Preserve {
    if f.is_grounded() {
        Preserve::NONE
    } else {
        Preserve::FASTFALL
    }
}

/// `ftDonkeySpecialNLoopProcInterrupt`: on the ground a roll leaves the
/// charge; A or B releases it, Z cancels it.
fn donkey_charge_loop_interrupt(f: &mut Fighter) {
    if f.is_grounded() {
        if let Some(status) = crate::reaction::escape_status(f) {
            crate::reaction::set_escape(f, status);
            return;
        }
    }
    let taps = f.button_tap();
    if taps.contains(N64Buttons::A) || taps.contains(N64Buttons::B) {
        f.donkey_special_n.release = true;
    }
    if taps.contains(N64Buttons::Z) {
        f.donkey_special_n.cancel = true;
    }
}

/// `FTDONKEY_GIANTPUNCH_CHARGE_DAMAGE_MUL`.
const DONKEY_GIANTPUNCH_CHARGE_DAMAGE_MUL: i32 = 2;

fn donkey_charge_release(f: &mut Fighter) {
    let full = f.donkey_special_n.charge_level == 10;
    let status = match (f.is_grounded(), full) {
        (true, false) => DonkeyStatus::SpecialNEnd,
        (false, false) => DonkeyStatus::SpecialAirNEnd,
        (true, true) => DonkeyStatus::SpecialNFull,
        (false, true) => DonkeyStatus::SpecialAirNFull,
    };
    let charge = f.donkey_special_n.charge_level;
    let len = crate::motion::anim_length(f.kind, AnyStatus::Donkey(status)).unwrap_or(80.0);
    let preserve = donkey_special_n_preserve(f);
    set_any_status_preserve(
        f,
        AnyStatus::Donkey(status),
        0.0,
        StatusTiming::frames(len),
        preserve,
    );
    // `ftDonkeySpecialNGetStatusChargeLevelReset`, after the status change.
    f.donkey_special_n.attack_charge = charge;
    f.donkey_special_n.charge_level = 0;
    if f.is_grounded() {
        f.physics.vel_ground.x = f32::from(charge) * 8.0 * f.facing.sign();
    }
}

/// `ftDonkeySpecialHiSetStatus` / `ftDonkeySpecialAirHiSetStatus`.
pub fn set_donkey_special_hi(f: &mut Fighter) {
    let ground = f.is_grounded();
    let status = if ground {
        DonkeyStatus::SpecialHi
    } else {
        DonkeyStatus::SpecialAirHi
    };
    set_any_status(
        f,
        AnyStatus::Donkey(status),
        0.0,
        StatusTiming::frames(100.0),
    );
    // `ftDonkeySpecialHiSetStatusFlagGA` plays the first frame (RE-474).
    play_anim_events(f);
    f.physics.jumps_used = f.attributes.jumps_max;
    if ground {
        f.physics.vel_air.y = 0.0;
    } else {
        f.physics.vel_air.y = 20.3;
    }
    physics::clamp_air_vel_x(&mut f.physics, 38.0);
}

pub fn set_donkey_special_lw(f: &mut Fighter) {
    set_any_status(
        f,
        AnyStatus::Donkey(DonkeyStatus::SpecialLwStart),
        0.0,
        StatusTiming::frames(3.0),
    );
    play_anim_events(f);
    f.donkey_special_lw.loop_requested = false;
}

/// The Hand Slap loop's figatree (`DonkeySpecialLwLoop`) wraps every 34
/// frames (RE-468; the ROM test `donkey_hand_slap_loop_is_34_frames`).
pub const DONKEY_SPECIAL_LW_LOOP_FRAMES: f32 = 34.0;

/// `ftDonkeySpecialLwLoopProcInterrupt`: a B tap asks for another slap.
fn donkey_special_lw_loop_interrupt(f: &mut Fighter) {
    if f.button_tap().contains(N64Buttons::B) {
        f.donkey_special_lw.loop_requested = true;
    }
}

pub fn apply_donkey_special_hi_ground_physics(f: &mut Fighter) {
    physics::apply_clamp_ground_vel_stick_range(&mut f.physics, f.input.stick_x, 0, 0.025, 26.0);
}

pub fn apply_donkey_special_hi_air_physics(f: &mut Fighter) {
    // The aerial tail's first eight-frame loop sets motion flag1 at frame 57.
    let gravity_mul = if f.status.clock >= 57.0 { 1.0 } else { 0.07 };
    physics::apply_gravity_clamp_tvel(
        &mut f.physics,
        f.attributes.gravity * gravity_mul,
        f.attributes.tvel_base,
    );
    physics::clamp_air_vel_x_stick_range(&mut f.physics, f.input.stick_x, 0, 0.05, 38.0);
}

pub fn switch_donkey_special_air(f: &mut Fighter) {
    let status = match f.status.status {
        AnyStatus::Donkey(DonkeyStatus::SpecialNStart) => DonkeyStatus::SpecialAirNStart,
        AnyStatus::Donkey(DonkeyStatus::SpecialNLoop) => DonkeyStatus::SpecialAirNLoop,
        AnyStatus::Donkey(DonkeyStatus::SpecialHi) => DonkeyStatus::SpecialAirHi,
        // `SpecialNEnd`/`SpecialNFull`: `mpCommonSetFighterFallOnEdgeBreak`.
        _ => {
            f.become_airborne();
            set_fall(f);
            return;
        }
    };
    f.become_airborne();
    set_any_status(
        f,
        AnyStatus::Donkey(status),
        f.status.anim_frame,
        f.status.timing,
    );
    physics::clamp_air_vel_x(
        &mut f.physics,
        if status == DonkeyStatus::SpecialAirHi {
            38.0
        } else {
            f.attributes.air_speed_max_x
        },
    );
}

pub fn switch_donkey_special_ground(f: &mut Fighter) {
    let status = match f.status.status {
        AnyStatus::Donkey(DonkeyStatus::SpecialAirNStart) => DonkeyStatus::SpecialNStart,
        AnyStatus::Donkey(DonkeyStatus::SpecialAirNLoop) => DonkeyStatus::SpecialNLoop,
        AnyStatus::Donkey(DonkeyStatus::SpecialAirNEnd) => DonkeyStatus::SpecialNEnd,
        AnyStatus::Donkey(DonkeyStatus::SpecialAirNFull) => DonkeyStatus::SpecialNFull,
        AnyStatus::Donkey(DonkeyStatus::SpecialAirHi) => DonkeyStatus::SpecialHi,
        _ => return,
    };
    // `ftDonkeySpecialAirNEndSwitchStatusGround`: `FTSTATUS_PRESERVE_HIT`.
    let hit = matches!(
        status,
        DonkeyStatus::SpecialNEnd | DonkeyStatus::SpecialNFull
    );
    set_any_status_preserve(
        f,
        AnyStatus::Donkey(status),
        f.status.anim_frame,
        f.status.timing,
        Preserve {
            hit,
            ..Preserve::NONE
        },
    );
    if status == DonkeyStatus::SpecialHi {
        physics::clamp_ground_vel(&mut f.physics, 26.0);
    }
}

/// `ftCommonSpecialNCheckInterruptCommon` @ 0x80151098 for Mario and Fox.
/// Neutral B is strictly between the up/down-special thresholds.
pub fn check_special_n(f: &mut Fighter) -> bool {
    // `attr->is_have_special*`; the special statuses are the character's
    // (`dFTMainSpecialStatusDescs`).
    if !f.kind.has_specials()
        || !matches!(
            f.kind.character(),
            crate::fighter::FighterKind::Mario
                | crate::fighter::FighterKind::Fox
                | crate::fighter::FighterKind::Donkey
                | crate::fighter::FighterKind::Samus
                | crate::fighter::FighterKind::Luigi
                | crate::fighter::FighterKind::Link
                | crate::fighter::FighterKind::Yoshi
                | crate::fighter::FighterKind::Captain
                | crate::fighter::FighterKind::Kirby
                | crate::fighter::FighterKind::Pikachu
                | crate::fighter::FighterKind::Purin
                | crate::fighter::FighterKind::Ness
        )
        || !f.button_tap().contains(N64Buttons::B)
        || !(SPECIALLW_STICK_MIN < f.stick.y as i32 && (f.stick.y as i32) < SPECIALHI_STICK_MIN)
    {
        return false;
    }
    if f.stick.forward(f.facing) < SPECIALN_TURN_STICK_MIN {
        // `ftParamSetStickLR` writes `lr` alone: the original's
        // facing-relative `vel_ground` now points the other way in the
        // world, so the port's world one turns with it.
        f.facing = f.facing.flipped();
        f.physics.vel_ground.x = -f.physics.vel_ground.x;
    }
    match f.kind.character() {
        // Luigi runs Mario's special statuses (`dFTLuigiSpecialStatusDescs`).
        crate::fighter::FighterKind::Mario | crate::fighter::FighterKind::Luigi => {
            if f.situation == Situation::Ground {
                set_mario_special_n(f);
            } else {
                set_mario_special_air_n(f);
            }
        }
        crate::fighter::FighterKind::Fox => set_fox_special_n(f),
        crate::fighter::FighterKind::Donkey => set_donkey_special_n(f),
        crate::fighter::FighterKind::Samus => crate::samus::set_special_n(f),
        crate::fighter::FighterKind::Link => {
            if f.situation == Situation::Ground {
                crate::link::set_special_n(f);
            } else {
                crate::link::set_special_air_n(f);
            }
        }
        crate::fighter::FighterKind::Yoshi => {
            if f.situation == Situation::Ground {
                crate::yoshi::set_special_n(f);
            } else {
                crate::yoshi::set_special_air_n(f);
            }
        }
        crate::fighter::FighterKind::Captain => {
            if f.is_grounded() {
                crate::captain::set_special_n(f);
            } else {
                crate::captain::set_special_air_n(f);
            }
        }
        crate::fighter::FighterKind::Kirby => crate::kirby::set_special_n(f),
        crate::fighter::FighterKind::Pikachu => crate::pikachu::set_special_n(f),
        crate::fighter::FighterKind::Purin => crate::purin::set_special_n(f),
        crate::fighter::FighterKind::Ness => crate::ness::set_special_n(f),
        _ => unreachable!(),
    }
    true
}

/// `ftMarioSpecialHiSetStatus` @ 0x80156428.
pub fn set_mario_special_hi(f: &mut Fighter) {
    // `ftMarioSpecialHiInitStatusVars`: motion flags 1 and 2 down.
    f.motion_script.flags[1] = 0;
    f.motion_script.flags[2] = 0;
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialHi),
        0.0,
        StatusTiming::frames(MARIO_SUPERJUMP_LENGTH_FRAMES),
    );
    f.mario_special_hi = MarioSpecialHiState::default();
    // The setter plays the first frame (RE-468).
    play_anim_events(f);
}

/// `ftMarioSpecialAirHiSetStatus` @ 0x80156478.
pub fn set_mario_special_air_hi(f: &mut Fighter) {
    // `ftMarioSpecialHiInitStatusVars`: motion flags 1 and 2 down.
    f.motion_script.flags[1] = 0;
    f.motion_script.flags[2] = 0;
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirHi),
        0.0,
        StatusTiming::frames(MARIO_SUPERJUMP_LENGTH_FRAMES),
    );
    f.mario_special_hi = MarioSpecialHiState::default();
    f.physics.vel_air.y = 0.0;
    f.physics.vel_air.x /= 1.5;
    // The setter plays the first frame (RE-468: Mario's recovery in How
    // to Play launched a frame late).
    play_anim_events(f);
}

/// `ftCommonSpecialHiCheckInterruptCommon` @ 0x80151160: B edge plus an
/// upward stick, into the character's up special.
pub fn check_special_hi(f: &mut Fighter) -> bool {
    // `attr->is_have_special*`; the special statuses are the character's
    // (`dFTMainSpecialStatusDescs`).
    if !f.kind.has_specials()
        || !matches!(
            f.kind.character(),
            crate::fighter::FighterKind::Mario
                | crate::fighter::FighterKind::Fox
                | crate::fighter::FighterKind::Donkey
                | crate::fighter::FighterKind::Samus
                | crate::fighter::FighterKind::Luigi
                | crate::fighter::FighterKind::Link
                | crate::fighter::FighterKind::Yoshi
                | crate::fighter::FighterKind::Captain
                | crate::fighter::FighterKind::Kirby
                | crate::fighter::FighterKind::Pikachu
                | crate::fighter::FighterKind::Purin
                | crate::fighter::FighterKind::Ness
        )
        || !f.button_tap().contains(N64Buttons::B)
        || (f.stick.y as i32) < SPECIALHI_STICK_MIN
    {
        return false;
    }
    if f.kind.character() == crate::fighter::FighterKind::Ness {
        crate::ness::set_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Pikachu {
        crate::pikachu::set_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Purin {
        crate::purin::set_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Kirby {
        crate::kirby::set_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Captain {
        crate::captain::set_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Yoshi {
        if f.is_grounded() {
            crate::yoshi::set_special_hi(f);
        } else {
            crate::yoshi::set_special_air_hi(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Link {
        if f.is_grounded() {
            crate::link::set_special_hi(f);
        } else {
            crate::link::set_special_air_hi(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Samus {
        if f.is_grounded() {
            crate::samus::set_special_hi(f);
        } else {
            crate::samus::set_special_air_hi(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Donkey {
        set_donkey_special_hi(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Fox {
        set_fox_special_hi_start(f);
    } else if f.situation == Situation::Ground {
        set_mario_special_hi(f);
    } else {
        set_mario_special_air_hi(f);
    }
    true
}

/// `ftMarioSpecialHiProcPhysics` @ 0x80156240, aerial branch. Before the
/// motion script raises flag 1 the move uses capped gravity and normal air
/// friction; from then on it consumes TransN and damps all axes (RE-468:
/// the flag, not a fixed frame — Mario's comes on frame 6).
pub fn apply_mario_special_air_hi_physics(f: &mut Fighter) {
    if f.motion_script.flags[1] != 0 {
        physics::apply_air_vel_transn_all(
            &mut f.physics,
            f.root_motion,
            f.facing.sign(),
            f.attributes.size,
        );
        f.physics.vel_air *= 0.95;
    } else {
        physics::apply_gravity_clamp_tvel(&mut f.physics, 0.5, f.attributes.tvel_base);
        if !physics::check_clamp_air_vel_x_dec(&mut f.physics, f.attributes.air_speed_max_x) {
            physics::apply_air_friction(&mut f.physics, &f.attributes);
        }
    }
}

/// `ftMarioSpecialHiProcInterrupt` @ `ftmariospecialhi.c:64`. Before launch,
/// a strong horizontal stick may increase the TransN root's Z rotation; at
/// launch, flag 2 selects the facing direction exactly once. The runtime
/// supplies the sampled root motion, while this portable callback preserves
/// the original's player-input semantics.
pub fn apply_mario_special_hi_interrupt(f: &mut Fighter) {
    let stick_x = f.stick.x as i32;
    // Until motion flag 1: a stick past 50 tilts TransN.
    if f.motion_script.flags[1] == 0 && stick_x.abs() > MARIO_SUPERJUMP_TURN_STICK_MIN {
        let clamped = stick_x.signum() * MARIO_SUPERJUMP_TURN_STICK_MIN;
        let desired_rotation =
            -((stick_x - clamped) as f32 * MARIO_SUPERJUMP_AIR_DRIFT * core::f32::consts::PI
                / 180.0);
        if f.root_motion.rotate_z.abs() < desired_rotation.abs() {
            // A DObj write: TransN keeps it on later frames (the clip has
            // no TransN roll track), so the launch frame's
            // `ftPhysicsGetAirVelTransN` still turns by it.
            f.root_motion.rotate_z = desired_rotation;
            f.pose_writes.transn_rotate_z = Some(desired_rotation);
        }
    }
    // Motion flag 2, once: a stick past 20 picks the facing
    // (`ftParamSetStickLR`) and turns TopN.
    if f.motion_script.flags[2] != 0 {
        f.motion_script.flags[2] = 0;
        f.mario_special_hi.launch_started = true;
        if stick_x.abs() > MARIO_SUPERJUMP_FACING_STICK_MIN {
            set_stick_lr(f);
            f.topn_lr = f.facing.sign();
        }
    }
}

fn init_mario_tornado_status(f: &mut Fighter) {
    f.mario_special_lw.friction = 0.0;
    // `ftMarioSpecialLwInitStatusVars`.
    f.mario_special_lw.dust_effect_int = 5;
    // Both source motion scripts run SetFlag3(1) at frame zero. A ground ↔
    // air map transition deliberately does not call this helper, preserving
    // `ftMarioSpecialAirLwSetDisableRise`'s one-way gate.
    f.mario_special_lw.rise_enabled = true;
}

/// `ftMarioSpecialLwSetStatus` @ 0x8015688C. Counterintuitively, a grounded
/// down-B begins in the aerial Tornado status with its sourced -7 Y velocity;
/// the ground status is selected only when the move subsequently lands.
pub fn set_mario_special_lw(f: &mut Fighter) {
    f.become_airborne();
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirLw),
        0.0,
        StatusTiming::frames(MARIO_TORNADO_AIR_LENGTH_FRAMES),
    );
    play_anim_events(f);
    f.physics.vel_air.y = -7.0;
    physics::clamp_air_vel_x(&mut f.physics, MARIO_TORNADO_VEL_X_CLAMP);
    init_mario_tornado_status(f);
}

/// `ftMarioSpecialAirLwSetStatus` @ 0x80156910.
pub fn set_mario_special_air_lw(f: &mut Fighter) {
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirLw),
        0.0,
        StatusTiming::frames(MARIO_TORNADO_AIR_LENGTH_FRAMES),
    );
    play_anim_events(f);
    f.physics.vel_air.y = MARIO_TORNADO_VEL_Y_BASE
        - if f.mario_special_lw.rise_exhausted {
            0.0
        } else {
            MARIO_TORNADO_VEL_Y_TAP
        };
    physics::clamp_air_vel_x(&mut f.physics, MARIO_TORNADO_VEL_X_CLAMP);
    init_mario_tornado_status(f);
}

/// `ftMarioSpecialAirLwSwitchStatusGround` @ 0x801567B0. Keep the current
/// animation frame while replacing the aerial figatree with the ground one.
pub fn switch_mario_tornado_ground(f: &mut Fighter) {
    f.mario_special_lw.rise_enabled = false;
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialLw),
        f.status.anim_frame,
        StatusTiming::frames(MARIO_TORNADO_GROUND_LENGTH_FRAMES),
    );
    physics::clamp_ground_vel(&mut f.physics, MARIO_TORNADO_VEL_X_CLAMP);
}

/// `ftMarioSpecialLwSwitchStatusAir` @ 0x80156808.
pub fn switch_mario_tornado_air(f: &mut Fighter) {
    f.mario_special_lw.rise_enabled = false;
    // `mpCommonSetFighterAir`: the ground jump counts as spent.
    f.set_fighter_air();
    set_any_status(
        f,
        AnyStatus::Mario(MarioStatus::SpecialAirLw),
        f.status.anim_frame,
        StatusTiming::frames(MARIO_TORNADO_AIR_LENGTH_FRAMES),
    );
    f.physics.vel_air.y = f.physics.vel_air.y.min(MARIO_TORNADO_VEL_Y_CLAMP);
    physics::clamp_air_vel_x(&mut f.physics, MARIO_TORNADO_VEL_X_CLAMP);
}

/// `ftCommonSpecialLwCheckInterruptCommon`, restricted to Mario.
pub fn check_special_lw(f: &mut Fighter) -> bool {
    // `attr->is_have_special*`; the special statuses are the character's
    // (`dFTMainSpecialStatusDescs`).
    if !f.kind.has_specials()
        || !matches!(
            f.kind.character(),
            crate::fighter::FighterKind::Mario
                | crate::fighter::FighterKind::Fox
                | crate::fighter::FighterKind::Donkey
                | crate::fighter::FighterKind::Samus
                | crate::fighter::FighterKind::Luigi
                | crate::fighter::FighterKind::Link
                | crate::fighter::FighterKind::Yoshi
                | crate::fighter::FighterKind::Captain
                | crate::fighter::FighterKind::Kirby
                | crate::fighter::FighterKind::Pikachu
                | crate::fighter::FighterKind::Purin
                | crate::fighter::FighterKind::Ness
        )
        || !f.button_tap().contains(N64Buttons::B)
        || (f.stick.y as i32) > SPECIALLW_STICK_MIN
    {
        return false;
    }
    if f.kind.character() == crate::fighter::FighterKind::Ness {
        crate::ness::set_special_lw(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Pikachu {
        crate::pikachu::set_special_lw(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Purin {
        crate::purin::set_special_lw(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Kirby {
        crate::kirby::set_special_lw(f);
    } else if f.kind.character() == crate::fighter::FighterKind::Captain {
        if f.is_grounded() {
            crate::captain::set_special_lw(f);
        } else {
            crate::captain::set_special_air_lw(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Yoshi {
        if f.is_grounded() {
            crate::yoshi::set_special_lw_start(f);
        } else {
            crate::yoshi::set_special_air_lw_start(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Link {
        if f.is_grounded() {
            crate::link::set_special_lw(f);
        } else {
            crate::link::set_special_air_lw(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Samus {
        if f.is_grounded() {
            crate::samus::set_special_lw(f);
        } else {
            crate::samus::set_special_air_lw(f);
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Donkey {
        if f.is_grounded() {
            set_donkey_special_lw(f);
        } else {
            return false;
        }
    } else if f.kind.character() == crate::fighter::FighterKind::Fox {
        set_fox_special_lw_start(f);
    } else if f.situation == Situation::Ground {
        set_mario_special_lw(f);
    } else {
        set_mario_special_air_lw(f);
    }
    true
}

fn mario_tornado_clamp(f: &mut Fighter) -> f32 {
    let mut clamp = MARIO_TORNADO_VEL_X_CLAMP;
    if f.status.clock >= MARIO_TORNADO_FINISH_FRAME {
        f.mario_special_lw.friction -= 2.0;
        clamp += f.mario_special_lw.friction;
    }
    clamp.max(0.0)
}

/// `ftMarioSpecialLwProcPhysics` @ 0x80156630. Returns true when a sourced
/// B-tap transitions from the ground phase to the aerial phase this tick.
pub fn apply_mario_special_lw_ground_physics(
    f: &mut Fighter,
    floor_normal: ssb_engine::math::Vec2,
) -> bool {
    let clamp = mario_tornado_clamp(f);
    physics::apply_clamp_ground_vel_stick_range(
        &mut f.physics,
        f.input.stick_x,
        0,
        MARIO_TORNADO_VEL_X_GROUND,
        clamp,
    );
    if f.mario_special_lw.rise_enabled && f.button_tap().contains(N64Buttons::B) {
        // `ftPhysicsSetGroundVelTransferAir` runs before the tap; staying
        // grounded, the caller's common transfer does the same. Depth is
        // moot: `mpCommonSetFighterAir` zeroes it.
        f.physics.vel_air.x = f.physics.vel_ground.x * floor_normal.y + f.physics.vel_jostle_x;
        f.physics.vel_air.y = -floor_normal.x * f.physics.vel_ground.x;
        f.physics.vel_air.y += MARIO_TORNADO_VEL_Y_TAP;
        switch_mario_tornado_air(f);
        true
    } else {
        false
    }
}

/// `ftMarioSpecialAirLwProcPhysics` @ 0x801566C4.
pub fn apply_mario_special_lw_air_physics(f: &mut Fighter) {
    if !f.mario_special_lw.rise_exhausted
        && f.mario_special_lw.rise_enabled
        && f.button_tap().contains(N64Buttons::B)
    {
        f.physics.vel_air.y =
            (f.physics.vel_air.y + MARIO_TORNADO_VEL_Y_TAP).min(MARIO_TORNADO_VEL_Y_CLAMP);
    }
    physics::apply_gravity_default(&mut f.physics, &f.attributes);
    let clamp = mario_tornado_clamp(f);
    physics::clamp_air_vel_x_stick_range(
        &mut f.physics,
        f.input.stick_x,
        0,
        MARIO_TORNADO_VEL_X_AIR,
        clamp,
    );
}

/// `ftCommonLandingFallSpecialSetStatus` @ `ftcommonlanding.c:89`: the
/// helpless landing's figatree at `anim_speed` (the move's landing lag, so
/// 0.28 stretches it to 1 / 0.28 of its length), then `Wait`; the landing
/// interrupts only when `is_allow_interrupt` (RE-468: it ended at once).
pub fn set_landing_fall_special(f: &mut Fighter, is_allow_interrupt: bool, anim_speed: f32) {
    let timing = match crate::motion::anim_length(f.kind, Status::LandingFallSpecial.into()) {
        Some(len) => StatusTiming::at_speed(len, anim_speed),
        None => StatusTiming {
            anim_speed,
            ..StatusTiming::unknown()
        },
    };
    set_status(f, Status::LandingFallSpecial, 0.0, timing);
    f.fall_special.landing_allow_interrupt = is_allow_interrupt;
}

/// `ftMarioSpecialHiProcMap`'s floor contact: before motion flag 1 or
/// while rising the jump only projects (`mpCommonCheckFighterProject`);
/// falling after launch it lands helpless (RE-468).
pub fn mario_special_hi_on_landing(f: &mut Fighter, floor_y: f32) -> bool {
    if !matches!(
        f.status.status,
        AnyStatus::Mario(MarioStatus::SpecialHi | MarioStatus::SpecialAirHi)
    ) {
        return false;
    }
    if f.motion_script.flags[1] == 0 || f.physics.vel_air.y >= 0.0 {
        f.floor = None;
        f.pos.y = floor_y;
        return true;
    }
    f.land(floor_y);
    set_landing_fall_special(f, false, MARIO_SUPERJUMP_LANDING_LAG);
    true
}

// ---------------------------------------------------------------------------
// Jab combo
// ---------------------------------------------------------------------------

/// `FTCOMMON_ATTACK1_FOLLOWUP_FRAMES_DEFAULT` — `ft/ftcommon.h`. `Attack12`
/// reloads it for the fighters [`set_attack12`] lists; `Attack11` reads the
/// fighter's own attribute (`Fighter::attack1_followup_frames`).
pub const ATTACK1_FOLLOWUP_FRAMES_DEFAULT: f32 = 24.0;

/// `FTStruct::attack1_followup_frames`/`status_vars.common.attack1.is_goto_followup`.
///
/// The original tests these across two separate callbacks per frame
/// (`ftCommonAttack11ProcUpdate` then `ftCommonAttack11ProcInterrupt` →
/// `ftCommonAttack12CheckGoto`): a tap while the window is open either
/// chains immediately (if the current hit's animation has already ended —
/// the motion script's own `SetFlag1(1)`) or sets `is_goto_followup` so the
/// very next frame that ends the animation chains instead of going to
/// `Wait`. Since `Jab1`/`Jab2`'s `SetFlag1(1)` always lands exactly at the
/// script's own total length (`crate::attack::MARIO_JAB2`'s doc comment),
/// `StatusState::animation_ended` already *is* that flag — no separate one
/// is needed, and `update`'s `Attack11` arm collapses both original
/// callbacks into a single per-frame check without changing the outcome in
/// any case that isn't a same-frame status-transition race neither engine's
/// callback order is possible to fully pin down without the original binary
/// running.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Attack1State {
    pub followup_frames: f32,
    pub is_goto_followup: bool,
    /// Fox rapid-jab input count. Source counts both A taps and releases.
    pub rapid_input_count: u8,
    pub rapid_requested: bool,
    /// Fox's `status_vars.common.attack100.is_anim_end` and `.is_goto_loop`.
    pub rapid_is_anim_end: bool,
    pub rapid_is_goto_loop: bool,
    /// `attack1_status_id`: the last jab of the chain, which a tap during
    /// `followup_frames` continues from `Wait`.
    pub status_id: Option<AnyStatus>,
}

// ---------------------------------------------------------------------------
// Ledges
// ---------------------------------------------------------------------------

/// `FTCOMMON_CLIFF_*` — `ft/ftcommon.h`.
pub const CLIFF_CATCH_WAIT: u16 = 30;
pub const CLIFF_DAMAGE_HIGH: u16 = 100;
pub const CLIFF_FALL_WAIT_DAMAGE_LOW: i32 = 1080;
pub const CLIFF_FALL_WAIT_DAMAGE_HIGH: i32 = 480;
pub const CLIFF_MOTION_STICK_RANGE_MIN: i32 = 20;

/// `FTStruct::status_vars.common.cliffwait`/`cliffmotion`, plus which floor
/// line's edge is held (`coll_data.cliff_id`).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CliffState {
    pub line: u16,
    pub corner: Vec2,
    pub action: u8,
    pub place_phase2: bool,
    pub release_previous: Option<Vec3>,
    /// Frames left before letting go automatically —
    /// `ftCommonCliffWaitSetStatus`'s damage-dependent `fall_wait`.
    pub fall_wait: i32,
    /// A climb/drop input only counts once the stick has passed back through
    /// neutral since the catch — `ftCommonCliffClimbOrFallCheckInterruptCommon`'s
    /// own `is_allow_interrupt` latch.
    pub is_allow_interrupt: bool,
}

/// Zero-reach compatibility query for floor-only host callers. Fighter ticks
/// use [`crate::map::cliff`] with the packed hand reach and match occupancy.
pub fn cliff_catch_candidate<I, F>(
    facing: Facing,
    cliffcatch_wait: u16,
    from: Vec3,
    to: Vec3,
    floors: F,
) -> Option<(u16, Vec2)>
where
    F: Fn() -> I,
    I: IntoIterator<Item = (u16, Segment)>,
{
    crate::map::cliff(
        || floors().into_iter().map(crate::map::floor_surface),
        facing.sign(),
        cliffcatch_wait,
        Vec2::ZERO,
        from,
        to,
    )
}

/// `ftCommonCliffCatchSetStatus`. The runtime supplies the authored TransN
/// pose; physics anchors it to the current ledge endpoint each frame.
pub fn set_cliff_catch(f: &mut Fighter, line: u16, corner: Vec2) {
    f.cliff.line = line;
    f.cliff.corner = corner;
    f.cliff.release_previous = None;
    f.floor = None;
    f.pos = Vec3::new(corner.x, corner.y, f.pos.z);
    f.situation = Situation::Air;
    f.physics = crate::physics::PhysicsState::default();
    set_status(
        f,
        Status::CliffCatch,
        0.0,
        guard_timing(f, Status::CliffCatch),
    );
    play_anim_events(f);
    // `mpCommonSetFighterGround` then, after the status, `mpCommonSetFighterAir`
    // (`ftcommoncliffcatchwait.c:44-47`): the hanger has its aerial jump back
    // (`jumps_used` 0 then 1) and TopN's depth returns to 0.
    f.set_fighter_air();
    // `efManagerFlashMiddleMakeEffect` at the floor's edge.
    f.effects.push(crate::fteffect::FighterEffect::At {
        kind: crate::fteffect::kind::FLASH_MIDDLE,
        pos: Vec3::new(corner.x, corner.y, 0.0),
    });
    // `ftParamSetCaptureImmuneMask(fp, FTCATCHKIND_MASK_TARUCANN)`: only the
    // Barrel Cannon misses a ledge hanger; a grab still takes it.
    f.grab.capture_immune_mask = crate::grab::catch_kind::TARU_CANN;
}

/// `ftCommonCliffWaitSetStatus` @ `ftcommoncliffcatchwait.c:98`.
pub fn set_cliff_wait(f: &mut Fighter) {
    set_status(f, Status::CliffWait, 0.0, StatusTiming::unknown());
    f.interface.tag_wait = 120;
    f.cliff.is_allow_interrupt = false;
    f.cliff.fall_wait = if f.damage < CLIFF_DAMAGE_HIGH {
        CLIFF_FALL_WAIT_DAMAGE_LOW
    } else {
        CLIFF_FALL_WAIT_DAMAGE_HIGH
    };
    // `ftParamSetCaptureImmuneMask(fp, FTCATCHKIND_MASK_TARUCANN)`.
    f.grab.capture_immune_mask = crate::grab::catch_kind::TARU_CANN;
}

/// `ftCommonCliffQuickOrSlowSetStatus`: select the damage-dependent dispatch
/// clip, and queue climb (0), attack (1), or escape (2).
fn set_cliff_action(f: &mut Fighter, quick1: Status) {
    f.cliff.action = match quick1 {
        Status::CliffAttackQuick1 => 1,
        Status::CliffEscapeQuick1 => 2,
        _ => 0,
    };
    let status = if f.damage < CLIFF_DAMAGE_HIGH {
        Status::CliffQuick
    } else {
        Status::CliffSlow
    };
    set_status(f, status, 0.0, guard_timing(f, status));
    play_anim_events(f);
}

/// `ftCommonCliffClimbOrFallCheckInterruptCommon` @ `ftcommoncliffclimb.c:84`.
fn check_cliff_climb_or_fall(f: &mut Fighter) -> bool {
    let x = f.stick.x as f32;
    let y = f.stick.y as f32;
    if x.abs() < CLIFF_MOTION_STICK_RANGE_MIN as f32
        && y.abs() < CLIFF_MOTION_STICK_RANGE_MIN as f32
    {
        f.cliff.is_allow_interrupt = true;
        return false;
    }
    if !f.cliff.is_allow_interrupt {
        return false;
    }
    let angle = stick_angle(f);
    let forward = x * f.facing.sign() >= 0.0;
    if angle > STICK_ANGLE_50 || (angle > -STICK_ANGLE_50 && forward) {
        set_cliff_action(f, Status::CliffClimbQuick1);
    } else {
        // Holding away and down lets go outright — `ftCommonFallSetStatus`,
        // not `DamageFall`; that one is only the wait-timeout's exit.
        f.cliffcatch_wait = CLIFF_CATCH_WAIT;
        cliff_release_position(f);
        set_fall(f);
    }
    true
}

/// `ftCommonCliffWaitProcInterrupt` @ `ftcommoncliffcatchwait.c:89`, in the
/// original's own priority order: attack, then escape, then climb-or-fall,
/// then the auto-release timeout ([`ftCommonCliffWaitCheckFall`]).
fn update_cliff_wait(f: &mut Fighter) {
    let tapped = f.button_tap();
    if tapped.contains(N64Buttons::A | N64Buttons::B) {
        set_cliff_action(f, Status::CliffAttackQuick1);
    } else if tapped.contains(N64Buttons::Z) {
        set_cliff_action(f, Status::CliffEscapeQuick1);
    } else if !check_cliff_climb_or_fall(f) {
        f.cliff.fall_wait -= 1;
        if f.cliff.fall_wait <= 0 {
            f.cliffcatch_wait = CLIFF_CATCH_WAIT;
            cliff_release_position(f);
            crate::reaction::set_damage_fall_from_cliff_wait(f);
        }
    }
}

/// Phase-one callbacks enter their corresponding phase two at clip end.
fn cliff_phase1_to_2(status: Status) -> Status {
    match status {
        Status::CliffClimbQuick1 => Status::CliffClimbQuick2,
        Status::CliffClimbSlow1 => Status::CliffClimbSlow2,
        Status::CliffAttackQuick1 => Status::CliffAttackQuick2,
        Status::CliffAttackSlow1 => Status::CliffAttackSlow2,
        Status::CliffEscapeQuick1 => Status::CliffEscapeQuick2,
        Status::CliffEscapeSlow1 => Status::CliffEscapeSlow2,
        _ => unreachable!("only called with a cliff phase-1 status"),
    }
}

/// `ftCommonCliffCommonProcDamage`: move the collision diamond outside the
/// corner as the previous sweep origin before a drop or hit. The live
/// hanging pose remains the target of the default collision callback.
pub fn cliff_release_position(f: &mut Fighter) {
    f.cliff.release_previous = Some(Vec3::new(
        f.cliff.corner.x - (f.coll.width + 30.0) * f.facing.sign(),
        f.cliff.corner.y - f.coll.center,
        f.pos.z,
    ));
}

/// `ftCommonCliffCommon2ProcUpdate`: `ftAnimEndCheckSetStatus` with
/// `mpCommonSetFighterWaitOrFall`, from `proc_update`.
fn end_cliff_recovery(f: &mut Fighter) {
    anim_end_set_wait_or_fall(f);
}

// ---------------------------------------------------------------------------
// Status entry
// ---------------------------------------------------------------------------

/// `ftMainSetStatus` @ 0x800D9314, reduced to what the ported statuses need.
///
/// Entering a status always resets the animation clock; the one caller that
/// does not want that is walk-to-walk, which passes a computed
/// `anim_frame_begin` to keep the legs in phase.
pub fn set_status(f: &mut Fighter, status: Status, anim_frame_begin: f32, timing: StatusTiming) {
    set_any_status(f, AnyStatus::Common(status), anim_frame_begin, timing);
}

/// [`set_status`], generalized to also accept an extended
/// ([`AnyStatus::Mario`]-style) status — see [`AnyStatus`]'s docs.
pub fn set_any_status(
    f: &mut Fighter,
    status: AnyStatus,
    anim_frame_begin: f32,
    timing: StatusTiming,
) {
    set_any_status_preserve(f, status, anim_frame_begin, timing, Preserve::NONE);
}

/// `ftMainSetStatus`'s `FTSTATUS_PRESERVE_*` flags that gameplay reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Preserve {
    /// `FTSTATUS_PRESERVE_HIT`: keep the attack collisions.
    pub hit: bool,
    /// `FTSTATUS_PRESERVE_THROWPOINTER`.
    pub throw_pointer: bool,
    /// `FTSTATUS_PRESERVE_HITSTATUS`: keep intangibility/invincibility.
    pub hitstatus: bool,
    /// `FTSTATUS_PRESERVE_DAMAGEPLAYER`: a grounded status keeps
    /// `damage_player`.
    pub damage_player: bool,
    /// `FTSTATUS_PRESERVE_COLANIM`: keep the colour animation.
    pub colanim: bool,
    pub playertag: bool,
    /// `FTSTATUS_PRESERVE_FASTFALL`: keep `is_fastfall`, which every other
    /// status change clears (RE-468).
    pub fastfall: bool,
    /// `FTSTATUS_PRESERVE_LOOPSFX`: keep the loop sound playing
    /// (`ftParamStopLoopSFX` otherwise).
    pub loop_sfx: bool,
    /// `FTSTATUS_PRESERVE_SLOPECONTOUR`: keep `slope_contour`.
    pub slope_contour: bool,
    /// `FTSTATUS_PRESERVE_RUMBLE`: keep rumble 7 running.
    pub rumble: bool,
    /// `FTSTATUS_PRESERVE_SHUFFLETIME`: keep the hit shake running
    /// (`shuffle_tics`).
    pub shuffle_time: bool,
}

impl Preserve {
    pub const NONE: Preserve = Preserve {
        hit: false,
        throw_pointer: false,
        hitstatus: false,
        damage_player: false,
        colanim: false,
        playertag: false,
        fastfall: false,
        loop_sfx: false,
        slope_contour: false,
        rumble: false,
        shuffle_time: false,
    };
    pub const SLOPE_CONTOUR: Preserve = Preserve {
        slope_contour: true,
        ..Preserve::NONE
    };
    pub const FASTFALL: Preserve = Preserve {
        fastfall: true,
        ..Preserve::NONE
    };
    pub const HIT: Preserve = Preserve {
        hit: true,
        ..Preserve::NONE
    };
    pub const HITSTATUS: Preserve = Preserve {
        hitstatus: true,
        ..Preserve::NONE
    };
    pub const DAMAGE_PLAYER: Preserve = Preserve {
        damage_player: true,
        ..Preserve::NONE
    };
}

/// `ftMainPlayAnimEventsAll` outside the frame's own: one more frame of
/// animation and motion script, as several setters run right after
/// `ftMainSetStatus`.
pub fn play_anim_events(f: &mut Fighter) {
    play_anim(f);
    crate::motion::advance(f);
}

/// `ftMainPlayAnim`'s clocks: the status clock and the figatree's
/// (`ftAnimParseDObjFigatree`). A looping [`StatusTiming`] wraps both at
/// its own length, which also resumes a paused script.
pub fn play_anim(f: &mut Fighter) {
    // `ftParamsUpdateFighterPartsTransform(TopN)` (RE-509).
    f.clear_joint_queries();
    let speed = f.status.timing.anim_speed;
    let s = &mut f.status;
    s.clock += speed;
    if let (true, Some(len)) = (s.timing.looping, s.timing.anim_length) {
        if len > 0.0 && s.clock >= len {
            s.clock -= len;
        }
        s.anim_frame = s.clock;
        return;
    }
    if core::mem::take(&mut s.clip_changed) {
        // Another figatree: its own countdown, which nothing walked.
        s.end_count = None;
        s.clip_restarts = s.clip_restarts.wrapping_add(1);
        return;
    }
    if !s.clip_paused && s.clip != Clip::Stopped {
        s.anim_frame += speed;
        match s.end_count.as_mut() {
            // `End`: `anim_frame = gobj->anim_frame = anim_wait`.
            Some(c) => {
                if c.play(speed) {
                    s.anim_frame = c.wait;
                    s.clip = Clip::Stopped;
                }
            }
            None => s.clip.settle(&mut s.anim_frame),
        }
    }
}

/// [`set_any_status`] with preserve flags.
pub fn set_any_status_preserve(
    f: &mut Fighter,
    status: AnyStatus,
    anim_frame_begin: f32,
    timing: StatusTiming,
    preserve: Preserve,
) {
    // `ftMainSetStatus` opens by making the old status's pending effects
    // while the frame's passes run, on its own clock
    // (`ftMainUpdateMotionEventsForwardEffect`).
    if f.motion_script.is_events_forward {
        crate::motion::forward_effect(f);
        // ... then runs the old status's `proc_accessory`: a Fire Flower or
        // Ray Gun shot switching ground and air counts its flame clock
        // twice that frame (RE-472).
        if matches!(
            f.status.status,
            AnyStatus::Common(
                Status::FireFlowerShoot
                    | Status::FireFlowerShootAir
                    | Status::LGunShoot
                    | Status::LGunShootAir
            )
        ) {
            crate::item_use::status_accessory(f);
        }
    }
    // The old status's makers: an accessory one makes its weapon now, an
    // update one has read this status's play.
    crate::spawn_pose::on_set(f);
    // `fp->joints[nFTPartsJointTopN]->rotate.vec.f.y = fp->lr * 90°`;
    // `rotate.x = rotate.z = 0` drops a slope tilt and a floor roll.
    f.topn_lr = f.facing.sign();
    f.topn_rotate_x = 0.0;
    f.topn_rotate_z = 0.0;
    // `fp->physics.vel_ground.z = 0.0F` (ftmain.c:4484, non-Demo only): the
    // TransN depth step stops with its status.
    if !f.is_demo {
        f.physics.vel_ground.z = 0.0;
    }
    if !preserve.hit {
        crate::combat::clear_attack_colls(f);
    }
    if !preserve.throw_pointer {
        f.thrown.owner = None;
    }
    crate::hurtbox::on_set_status(f, preserve.hitstatus);
    let keep_colanim =
        preserve.colanim || crate::colanim::preserved(f.kind, f.status.status, status);
    crate::colanim::on_set_status(f, keep_colanim);
    crate::modelpart::on_set_status(f, status);
    crate::fteffect::on_set_status(f, status);
    f.interface.tag_hide = false;
    if !preserve.playertag {
        f.interface.tag_wait = 0;
    }
    // ftmain.c:4525.
    if !preserve.shuffle_time {
        f.shuffle.tics = 0;
    }
    if !preserve.loop_sfx {
        crate::fighter_sound::stop_loop_sfx(f);
    }
    f.damage_knockback_stack = 0.0;
    f.is_hitstun = false;

    f.damage_mul = 1.0;
    f.damage_e_status = None;
    f.reaction.is_passive_invincible = false;
    // `ftMainSetStatus`: `is_shield = FALSE`; the guard setters raise it.
    f.guard.is_shield = false;
    // `ftMainSetStatus`: `is_fastfall = FALSE` unless the setter keeps it
    // (RE-468: Luigi's aerial jump out of a fast-falling DamageFall rose
    // on the N64 and fell on the port).
    if !preserve.fastfall {
        f.physics.is_fastfall = false;
    }
    // `ftMainSetStatus` (ftmain.c:4468-4476): a non-Demo fighter stops its
    // port's rumbles 2 and 3, and 7 unless `FTSTATUS_PRESERVE_RUMBLE`.
    crate::rumble::stop(f, 2);
    crate::rumble::stop(f, 3);
    if !(preserve.rumble || crate::rumble::preserved(f.kind, f.status.status, status)) {
        crate::rumble::stop(f, 7);
    }
    if !preserve.slope_contour {
        f.slope_contour = 0;
    }
    // `ftMainSetStatus`: `is_item_show = TRUE`; the sword trail stops
    // (no status passes `FTSTATUS_PRESERVE_AFTERIMAGE`).
    // `ftMainSetStatus` forgets the platform being dropped through; only
    // `ftCommonPassSetStatusParam` sets it again, after the change (RE-524:
    // Fox jumping out of a Pass lands on the same platform).
    f.ignore_line = None;
    f.is_item_show = true;
    f.afterimage.drawstatus = -1;
    f.is_smash_di = false;
    // `attack1_followup_frames` survives only into Wait and the walks.
    if !matches!(
        status,
        AnyStatus::Common(Status::Wait | Status::WalkSlow | Status::WalkMiddle | Status::WalkFast)
    ) {
        f.attack1.followup_frames = 0.0;
    }
    // `mpCommonSetFighterGround` / `...Air`: the situation follows the status,
    // and leaving the ground has to move the velocity across.
    // The two stage captors are listed as grounded but never touch `ga`
    // (`ftCommonTwisterSetStatus` leaves the air itself beforehand).
    let keeps_situation = matches!(status, AnyStatus::Common(s) if s.keeps_situation())
        || crate::hazard::is_captured(status)
        || crate::item_throw::is_donkey_throw(status)
        || crate::dead::keeps_situation(status);
    match (f.situation, status.is_grounded()) {
        _ if keeps_situation => {}
        (Situation::Ground, false) => f.become_airborne(),
        (Situation::Air, true) => {
            // `vel_air` waits for the next ground transfer (RE-503).
            f.situation = Situation::Ground;
            f.physics.vel_ground.x = f.physics.vel_air.x;
            f.physics.is_fastfall = false;
            // No `charge_recoil` reset: `mpCommonSetFighterGround`
            // (`mpcommon.c:882`) has none; landings and ledge catches clear
            // it (`Fighter::landing_params`).
        }
        _ => {}
    }
    // `ftMainSetStatus`: a grounded fighter forgets who hit it last.
    if f.situation == Situation::Ground && !preserve.damage_player {
        f.damage_player = None;
    }
    f.status.status = status;
    // `ftMainSetStatus` clears it; the setters that allow a boomerang catch
    // set it again afterwards.
    f.is_special_interrupt = false;
    // `ftMainSetStatus`: `ftParamSetCaptureImmuneMask(fp, NONE)` and
    // `is_catchstatus = FALSE` (ftmain.c:4505, 4522). The catch and held
    // setters set them again after this call. A catch status left any other
    // way (hit out of, off an edge) must not keep skipping the fighter's own
    // attacks, nor a knockdown keep refusing grabs.
    f.grab.capture_immune_mask = crate::grab::catch_kind::NONE;
    f.grab.is_catchstatus = false;
    // `ftMainSetStatus` resets `knockback_resist_status`; Yoshi's aerial
    // jump sets it again.
    f.knockback_resist = 0.0;
    // `ftMainSetStatus` clears `is_damage_resist`; Stone's setters restore it.
    f.kirby.is_damage_resist = false;
    crate::stale::on_set_status(f, status);
    crate::spgame::live::on_set_status(f, status);
    // `ftCommonEntry`, `ftCommonDead`, `ftCommonRebirth`, and sleep each
    // toggle `FTStruct::is_shadow_hide`. Keep the source-owned flag portable
    // so rendering has one display gate and capture systems can use it too.
    f.is_shadow_hidden = crate::shadow::status_hides_shadow(status);
    f.is_invisible = false;
    crate::dead::on_set_status(f);
    crate::dokan::on_set_status(f);
    f.interface.tag_hide = matches!(
        status,
        AnyStatus::Common(
            Status::Entry
                | Status::EntryNull
                | Status::DeadDown
                | Status::DeadLeftRight
                | Status::Sleep
                | Status::DokanWait
        )
    );
    // `lbCommonAddFighterPartsFigatree` starts a figatree of the status's
    // own at `frame_begin`; its first parse (`AOBJ_ANIM_CHANGED`) reaches
    // an `End` or `Loop` there already when `frame_begin` is past it
    // (RebirthDown's). Without one the old figatree plays on (RE-474).
    if crate::motion::sets_motion(f.kind, status) {
        f.clear_joint_queries();
    }
    f.status.end_count = None;
    match crate::motion::clip_on_set_status(f.kind, status) {
        ClipStart::Restart(clip) => {
            // The status ends with its own figatree's last scripted joint
            // (`ftAnimEndCheckSetStatus`) when it lasts that figatree.
            if let (Some(blocks), false) =
                (crate::motion::end_blocks(f.kind, status), timing.looping)
            {
                let len: u32 = blocks.iter().map(|&b| u32::from(b)).sum();
                if timing.anim_length == Some(len as f32) {
                    f.status.end_count = Some(EndCount::start(blocks, anim_frame_begin));
                }
            }
            // ... and resets joint 4 on and TransN's `rotate.z` to their
            // `DObjDesc` values (`ftmain.c:4657`): a pose write queued
            // before this status is gone.
            f.pose_writes = crate::model_pitch::PoseWrites::NONE;
            f.status.anim_frame = anim_frame_begin;
            f.status.clip = clip;
            f.status.clip.settle(&mut f.status.anim_frame);
            f.status.clip_paused = false;
        }
        ClipStart::Keep => f.status.clip_paused = false,
        ClipStart::Freeze => f.status.clip_paused = true,
    }
    f.status.clock = anim_frame_begin;
    f.status.clip_changed = false;
    f.status.anim_frame_begin = anim_frame_begin;
    f.status.entry = f.status.entry.wrapping_add(1);
    f.status.total_tics = 0;
    f.status.timing = timing;
    crate::thrown::on_status(f);
    crate::motion::start(f, anim_frame_begin);
}

/// `ftMarioSpecialNProcAccessory`: the Fireball leaves joint 16 as this
/// frame's play and map step left it (RE-472).
pub const MARIO_FIREBALL_POSE: crate::spawn_pose::SpawnPose =
    crate::spawn_pose::SpawnPose::accessory(16, ssb_engine::math::Vec3::ZERO);

/// `ftCommonWaitSetStatus` @ 0x8013E1C8.
pub fn set_wait(f: &mut Fighter) {
    if crate::item_use::holds_hammer(f) {
        crate::item_use::hammer_wait(f);
        return;
    }
    set_status(f, Status::Wait, 0.0, StatusTiming::unknown());
    f.is_special_interrupt = true;
    f.interface.tag_wait = 120;
}

/// `FTCOMMON_OTTOTTO_WALK_STICK_RANGE_MIN`, `FTCOMMON_OTTOTTO_WALK_DIST_X_MIN`.
const OTTOTTO_WALK_STICK_MIN: i32 = 60;
const OTTOTTO_WALK_DIST_X_MIN: f32 = 60.0;

/// The teeters (`ftcommonottotto.c`).
pub fn is_ottotto(s: AnyStatus) -> bool {
    matches!(s, AnyStatus::Common(Status::Ottotto | Status::OttottoWait))
}

fn clip_timing(f: &Fighter, status: Status) -> StatusTiming {
    match crate::motion::anim_length(f.kind, status.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    }
}

/// `ftCommonOttottoSetStatus` @ 0x80142B08: caught at a floor's end
/// (`mpCommonProcFighterOnCliffEdge`), the fighter stops dead and teeters.
pub fn set_ottotto(f: &mut Fighter) {
    let t = clip_timing(f, Status::Ottotto);
    set_status(f, Status::Ottotto, 0.0, t);
    f.physics.vel_air = Vec3::ZERO;
    f.physics.vel_ground.x = 0.0;
    f.is_special_interrupt = true;
}

/// `ftCommonOttottoWaitSetStatus` @ 0x80142AC4.
pub fn set_ottotto_wait(f: &mut Fighter) {
    let t = clip_timing(f, Status::OttottoWait);
    set_status(f, Status::OttottoWait, 0.0, t);
    f.is_special_interrupt = true;
}

/// `ftCommonOttottoProcInterrupt` @ 0x80142874: the ground chain without
/// its walk, which takes a forward push of 60.
fn ottotto_interrupt(f: &mut Fighter) {
    if landing_chain(f) || check_squat(f) || check_turn(f) {
        return;
    }
    if f.stick.forward(f.facing) >= OTTOTTO_WALK_STICK_MIN {
        check_walk(f);
    }
}

/// `ftCommonOttottoProcMap` @ 0x801429F4, once the floor held: a teeter
/// carried more than 60 units from the end it faces stands again.
pub(crate) fn ottotto_proc_map<I, F>(f: &mut Fighter, surfaces: &F)
where
    F: crate::map::SurfaceSet<I>,
    I: IntoIterator<Item = crate::weapon::MapSurface>,
{
    if !is_ottotto(f.status.status) {
        return;
    }
    let Some(standing) = f.floor else { return };
    // `mpCollisionGetFloorEdgeR` facing right, `...L` facing left.
    let Some(edge) = crate::map::floor_edge(surfaces, standing.line, f.facing.sign() > 0.0) else {
        return;
    };
    if (f.pos.x - edge.x).abs() > OTTOTTO_WALK_DIST_X_MIN {
        set_wait(f);
    }
}

/// `ftCommonWalkGetWalkStatus` @ 0x8013E340.
pub fn walk_status_for(stick_x: i8) -> Status {
    let m = (stick_x as i32).abs();
    if m >= WALKFAST_STICK_MIN {
        Status::WalkFast
    } else if m >= WALKMIDDLE_STICK_MIN {
        Status::WalkMiddle
    } else {
        Status::WalkSlow
    }
}

/// `ftCommonWalkGetWalkAnimLength` @ 0x8013E2E0.
pub fn walk_anim_length(attr: &PhysicsAttributes, status: Status) -> f32 {
    match status {
        Status::WalkSlow => attr.walkslow_anim_length,
        Status::WalkMiddle => attr.walkmiddle_anim_length,
        Status::WalkFast => attr.walkfast_anim_length,
        // The original reads uninitialised stack here for any other status;
        // it is only ever called with a walk. Returning slow is the harmless
        // reading rather than a reproduction of undefined behaviour.
        _ => attr.walkslow_anim_length,
    }
}

/// `ftCommonWalkSetStatusParam` @ 0x8013E580.
pub fn set_walk(f: &mut Fighter, anim_frame_begin: f32) {
    let status = walk_status_for(f.input.stick_x);
    let len = walk_anim_length(&f.attributes, status);
    // The walk's figatree loops.
    set_status(f, status, anim_frame_begin, StatusTiming::looping(len));
    play_anim_events(f);
    f.is_special_interrupt = status != Status::WalkFast;
}

/// `ftCommonDashSetStatus` @ 0x8013ED00.
///
/// Dash sets the whole ground velocity at once rather than accelerating into
/// it — the initial burst is `dash_speed` on frame one, and `dash_decel` eats
/// it from frame 7 (`FTCOMMON_DASH_DECELERATE_BEGIN`).
pub fn set_dash(f: &mut Fighter) {
    set_dash_flag(f, 1);
}

/// `ftCommonDashSetStatus`: `flag` is `motion_vars.flags.flag1`, set for a
/// dash from a stick tap (1) rather than out of a turn (0); it opens the
/// first five frames to a smash, roll or shield.
pub fn set_dash_flag(f: &mut Fighter, flag: u32) {
    let len = f.anim.dash;
    set_status(f, Status::Dash, 0.0, StatusTiming::animation(len, 1.0));
    play_anim_events(f);
    f.physics.vel_ground.x = f.attributes.dash_speed * f.facing.sign();
    f.stick.tap_x = STICKBUFFER_MAX;
    f.motion_script.flags[1] = flag;
}

/// `ftCommonRunSetStatus` @ 0x8013EEE8.
pub fn set_run(f: &mut Fighter) {
    set_status(f, Status::Run, 0.0, StatusTiming::unknown());
    f.physics.vel_ground.x = f.attributes.run_speed * f.facing.sign();
}

/// `ftCommonRunBrakeSetStatus` @ 0x8013F05C.
pub fn set_run_brake(f: &mut Fighter) {
    set_run_brake_flag(f, 1);
}

/// `ftCommonRunBrakeSetStatus`: `flag` (`motion_vars.flags.flag1`) is set
/// for a brake out of a run, whose first frames may turn the run; a brake
/// out of a turn-run clears it.
pub fn set_run_brake_flag(f: &mut Fighter, flag: u32) {
    let len = f.anim.run_brake;
    set_status(f, Status::RunBrake, 0.0, StatusTiming::animation(len, 1.0));
    f.motion_script.flags[1] = flag;
}

/// `ftCommonTurnRunSetStatus` @ 0x8013F208.
pub fn set_turn_run(f: &mut Fighter) {
    let t = match crate::motion::anim_length(f.kind, Status::TurnRun.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_status(f, Status::TurnRun, 0.0, t);
    f.motion_script.flags[1] = 0;
    f.motion_script.flags[2] = 0;
}

/// `ftCommonTurnRunCheckInterruptRun` @ 0x8013F248.
pub fn check_turn_run(f: &mut Fighter) -> bool {
    if i32::from(f.stick.x) * lr(f) <= TURNRUN_STICK_MIN {
        set_turn_run(f);
        return true;
    }
    false
}

/// `ftCommonTurnRunProcUpdate` @ 0x8013F170 and `ftCommonTurnRunProcInterrupt`
/// @ 0x8013F1C0: flag 1 flips the facing (the world velocity stays), the
/// animation's end runs the other way, and from flag 2 a released stick
/// brakes.
fn update_turn_run(f: &mut Fighter) {
    if f.motion_script.flags[1] != 0 {
        f.motion_script.flags[1] = 0;
        f.facing = f.facing.flipped();
    }
    if f.status.animation_ended() {
        set_run(f);
        return;
    }
    if !check_kneebend_run(f) && f.motion_script.flags[2] != 0 {
        check_run_brake_turn_run(f);
    }
}

/// `ftCommonRunBrakeCheckInterruptTurnRun` @ 0x8013F0EC, with the US
/// version's cap on the speed carried into the brake.
fn check_run_brake_turn_run(f: &mut Fighter) -> bool {
    if i32::from(f.stick.x).abs() < RUN_STICK_MIN {
        set_run_brake_flag(f, 0);
        let rel = f.physics.vel_ground.x * f.facing.sign();
        if rel > f.attributes.run_speed {
            f.physics.vel_ground.x = f.attributes.run_speed * f.facing.sign();
        }
        return true;
    }
    false
}

/// `ftCommonTurnSetStatus` @ 0x8013E908.
///
/// The facing does not flip here. `ftCommonTurnProcUpdate` flips it on the
/// frame the motion script raises `flag1`, partway through the animation,
/// and only that frame can dash out of the turn (`lr_dash`) or replay the
/// A and B taps buffered before it.
pub fn set_turn_lr(f: &mut Fighter, lr_dash: i32) {
    f.motion_script.flags[1] = 0;
    let len = f.anim.turn;
    set_status(f, Status::Turn, 0.0, StatusTiming::animation(len, 1.0));
    play_anim_events(f);
    f.status.turn = TurnVars {
        is_allow_turn_direction: false,
        is_disable_sa_interrupts: false,
        button_mask: 0,
        lr_dash,
        attacks4_buffer: if lr_dash != 0 { 0 } else { 256 },
        lr_turn: -lr(f),
    };
}

/// `ftCommonTurnSetStatusCenter` @ 0x8013E988: a turn with no dash yet.
pub fn set_turn(f: &mut Fighter) {
    set_turn_lr(f, 0);
}

/// `ftCommonTurnSetStatusInvertLR` @ 0x8013E9A8: a dash input behind the
/// fighter, which dashes out at the pivot.
pub fn set_turn_invert_lr(f: &mut Fighter) {
    let lr_dash = -lr(f);
    set_turn_lr(f, lr_dash);
}

/// `fp->lr` as the original's `s32`.
pub(crate) fn lr(f: &Fighter) -> i32 {
    f.facing.sign() as i32
}

/// `ftCommonSquatSetStatusNoPass` @ 0x80143024.
pub fn set_squat(f: &mut Fighter) {
    set_squat_status(f);
    let flick = f.stick.y as i32 <= SQUAT_STICK_MIN && f.stick.tap_y < SQUAT_BUFFER_TICS_MAX;
    f.status.squat = SquatVars {
        is_allow_pass: false,
        pass_wait: 0,
        lw4_wait: if flick { 3 } else { 0 },
    };
}

/// `ftCommonSquatSetStatusPass` @ 0x801430A8: a flick down on a passable
/// floor crouches for `FTCOMMON_SQUAT_PASS_WAIT` frames, then drops.
pub fn set_squat_pass(f: &mut Fighter) {
    set_squat_status(f);
    f.status.squat = SquatVars {
        is_allow_pass: true,
        pass_wait: SQUAT_PASS_WAIT,
        lw4_wait: 3,
    };
}

fn set_squat_status(f: &mut Fighter) {
    let len = f.anim.squat;
    set_status(f, Status::Squat, 0.0, StatusTiming::animation(len, 1.0));
    play_anim_events(f);
    f.is_special_interrupt = true;
}

/// `ftCommonSquatWaitSetStatus` @ 0x8014329C: the squat's variables carry
/// over.
pub fn set_squat_wait(f: &mut Fighter) {
    set_status(f, Status::SquatWait, 0.0, StatusTiming::unknown());
    f.is_special_interrupt = true;
    f.interface.tag_wait = 120;
}

/// `ftCommonSquatRvSetStatus` @ 0x801434CC.
fn set_squat_rv(f: &mut Fighter) {
    let t = match crate::motion::anim_length(f.kind, Status::SquatRv.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_status(f, Status::SquatRv, 0.0, t);
    play_anim_events(f);
    f.is_special_interrupt = true;
}

/// `ftCommonSquatRvCheckInterruptSquatWait` @ 0x8014351C.
fn check_squat_rv(f: &mut Fighter) -> bool {
    if f.stick.y as i32 >= SQUAT_STICK_MIN + 4 {
        set_squat_rv(f);
        return true;
    }
    false
}

/// `ftCommonSquatCheckGotoPass` @ 0x80142E70: the pass's countdown, and the
/// down-smash window's.
fn check_goto_pass(f: &mut Fighter) -> bool {
    let sq = &mut f.status.squat;
    if sq.is_allow_pass && sq.pass_wait != 0 {
        sq.pass_wait -= 1;
        if sq.pass_wait == 0 {
            set_pass(f);
            return true;
        }
    }
    let sq = &mut f.status.squat;
    if sq.lw4_wait != 0 {
        sq.lw4_wait -= 1;
    }
    false
}

/// `ftCommonPassCheckInterruptSquat` @ 0x80141F0C: a fresh flick down on a
/// passable floor arms the squat's pass.
fn check_pass_squat(f: &mut Fighter) -> bool {
    if !f.status.squat.is_allow_pass && pass_input(f) {
        f.status.squat.is_allow_pass = true;
        f.status.squat.pass_wait = SQUAT_PASS_WAIT;
        return true;
    }
    false
}

/// `ftCommonAttackLw4CheckInterruptSquat`: within the squat's window the
/// down smash needs no fresh flick.
fn check_dsmash_squat(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A)
        || (f.stick.y as i32) > ATTACKLW4_STICK_RANGE_MIN
        || f.status.squat.lw4_wait == 0
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowLw4);
    } else {
        set_dsmash(f);
    }
    true
}

/// The squat chains' shared head (`ftCommonSquatCheckInterrupt` and its
/// SquatWait variant): the down smash through the squat's window.
fn squat_attack_chain(f: &mut Fighter) -> bool {
    check_special_n(f)
        || check_special_hi(f)
        || check_special_lw(f)
        || crate::grab::check_catch_common(f)
        || check_fsmash(f)
        || check_usmash(f)
        || check_dsmash_squat(f)
        || check_ftilt(f)
        || check_utilt(f)
        || check_dtilt(f)
        || check_attack1(f)
        || check_guard_on(f)
        || check_appeal(f)
        || check_kneebend(f)
}

/// `ftCommonSquatProcInterrupt` @ 0x80142EFC.
fn squat_interrupt(f: &mut Fighter) {
    if !(squat_attack_chain(f) || check_pass_squat(f) || crate::dokan::check(f)) {
        check_goto_pass(f);
    }
}

/// `ftCommonSquatWaitProcInterrupt` @ 0x80143154.
fn squat_wait_interrupt(f: &mut Fighter) {
    if !(squat_attack_chain(f)
        || check_dash(f)
        || check_pass_squat(f)
        || crate::dokan::check(f)
        || check_squat_rv(f))
    {
        check_goto_pass(f);
    }
}

/// `ftCommonSquatRvProcInterrupt` @ 0x80143394.
fn squat_rv_interrupt(f: &mut Fighter) {
    if !(landing_chain(f)) {
        check_walk(f);
    }
}

/// `ftCommonKneeBendSetStatusParam` @ 0x8013F3A0.
pub fn set_kneebend(f: &mut Fighter, input: JumpInput) {
    set_kneebend_status(f, Status::KneeBend, input);
}

/// `ftCommonKneeBendSetStatusParam`: `KneeBend`, or `GuardKneeBend` out of
/// a shield.
pub fn set_kneebend_status(f: &mut Fighter, status: Status, input: JumpInput) {
    let len = f.attributes.kneebend_anim_length;
    set_status(f, status, 0.0, StatusTiming::frames(len));
    f.status.jump_input = input;
    // The jumpsquat records the *highest* upward deflection seen while it
    // runs, not the one on the frame it started.
    f.status.jump_force = f.input.stick_y;
    f.status.is_shorthop = false;
    f.is_special_interrupt = true;
}

/// `ftCommonJumpGetJumpForceButton` @ 0x8013F6A0.
///
/// A button jump trades height for horizontal distance on a circle: the more
/// the stick is held sideways, the lower the jump, floored at a per-length
/// minimum and capped at [`KNEEBEND_BUTTON_HEIGHT_CLAMP`].
pub fn jump_force_button(stick_x: i8, is_shorthop: bool) -> (f32, f32) {
    let vel_x = (stick_x as f32).abs();
    let ratio = vel_x / STICK_MAX as f32;
    let root = ssb_engine::math::sqrt((1.0 - ratio * ratio).max(0.0));

    let (force, min) = if is_shorthop {
        (KNEEBEND_BUTTON_SHORT_FORCE, KNEEBEND_BUTTON_SHORT_MIN)
    } else {
        (KNEEBEND_BUTTON_LONG_FORCE, KNEEBEND_BUTTON_LONG_MIN)
    };
    let mut vel_y = force * root + min;

    let max = STICK_MAX as f32;
    if vel_x * vel_x + vel_y * vel_y > max * max {
        vel_y = ssb_engine::math::sqrt((max * max - vel_x * vel_x).max(0.0));
    }
    if vel_y < min {
        vel_y = min;
    }
    if vel_y > KNEEBEND_BUTTON_HEIGHT_CLAMP {
        vel_y = KNEEBEND_BUTTON_HEIGHT_CLAMP;
    }
    let out_x = if stick_x >= 0 { vel_x } else { -vel_x };
    // The C returns both through `s32 *`: the force is truncated toward
    // zero before every caller scales it (RE-524).
    (out_x as i32 as f32, vel_y as i32 as f32)
}

/// `ftCommonJumpSetStatus` @ 0x8013F880.
///
/// Takeoff. Note the jump goes *backward* when the stick is pulled behind the
/// fighter past [`KNEEBEND_JUMP_F_OR_B_RANGE`], which is a small negative
/// number and not zero — drifting slightly back still jumps forward.
pub fn set_jump(f: &mut Fighter) {
    let status = if f.stick.forward(f.facing) > KNEEBEND_JUMP_F_OR_B_RANGE {
        Status::JumpF
    } else {
        Status::JumpB
    };
    // `ftAnimEndSetFall` ends the jump with its figatree.
    let t = match crate::motion::anim_length(f.kind, status.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_status(f, status, 0.0, t);

    let (vel_x, vel_y) = match f.status.jump_input {
        JumpInput::Button => jump_force_button(f.input.stick_x, f.status.is_shorthop),
        // A stick jump's height is the deflection that triggered it, floored
        // at the threshold so a marginal flick is not a marginal jump.
        _ => {
            let force = (f.status.jump_force as i32).max(KNEEBEND_STICK_MIN) as f32;
            (f.input.stick_x as f32, force)
        }
    };
    let attr = f.attributes;
    f.physics.vel_air.y = vel_y * attr.jump_height_mul + attr.jump_height_base;
    f.physics.vel_air.x = vel_x * attr.jump_vel_x;
    // `jumps_used` counts the ground jump too. The original sets it to 1 at
    // takeoff, leaving only `jumps_max - 1` aerial jumps available.
    f.physics.jumps_used = 1;
    f.stick.tap_y = STICKBUFFER_MAX;
    f.is_special_interrupt = true;
}

/// `ftCommonJumpAerialSetStatus` @ 0x8013FD74.
///
/// A midair jump always uses **full** upward deflection regardless of how far
/// the stick was actually pushed — the original comments that the stick-range
/// jump mechanic "would seem to have been considered for double jumps as
/// well" and then hardcodes `I_CONTROLLER_RANGE_MAX`.
pub fn set_jump_aerial(f: &mut Fighter) {
    let status = if f.stick.forward(f.facing) >= KNEEBEND_JUMP_F_OR_B_RANGE {
        Status::JumpAerialF
    } else {
        Status::JumpAerialB
    };
    // `ftCommonJumpAerialProcUpdate`'s `ftAnimEndSetFall` ends it with its
    // figatree.
    let t = match crate::motion::anim_length(f.kind, status.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_any_status_preserve(
        f,
        status.into(),
        0.0,
        t,
        Preserve {
            playertag: true,
            ..Preserve::NONE
        },
    );

    let attr = f.attributes;
    f.physics.vel_air.y =
        (STICK_MAX as f32 * attr.jump_height_mul + attr.jump_height_base) * attr.jumpaerial_height;
    if crate::ness::is_ness(f.kind) {
        f.physics.is_fastfall = false;
        f.ness.jump_velocity_x = f.input.stick_x as f32 * attr.jumpaerial_vel_x;
    } else {
        f.physics.vel_air.x = f.input.stick_x as f32 * attr.jumpaerial_vel_x;
    }
    f.physics.jumps_used += 1;
    f.stick.tap_y = STICKBUFFER_MAX;
    f.is_special_interrupt = true;
    if crate::yoshi::is_yoshi(f.kind) {
        crate::yoshi::set_jump_aerial(f);
    }
    if crate::ness::is_ness(f.kind) {
        f.status.timing = StatusTiming::frames(75.0);
    }
}

/// `ftCommonFallSetStatus` @ 0x8013F9E0.
pub fn set_fall(f: &mut Fighter) {
    if crate::item_use::holds_hammer(f) {
        crate::item_use::hammer_fall(f);
        return;
    }
    if f.situation == Situation::Ground {
        f.set_fighter_air();
    }
    let status = if f.physics.jumps_used >= f.attributes.jumps_max {
        Status::FallAerial
    } else {
        Status::Fall
    };
    set_any_status_preserve(
        f,
        status.into(),
        0.0,
        StatusTiming::unknown(),
        Preserve::FASTFALL,
    );
    physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
    f.is_special_interrupt = true;
}

/// `mpCommonSetFighterWaitOrFall`: Wait on the ground, Fall in the air.
pub fn set_wait_or_fall(f: &mut Fighter) {
    if f.is_grounded() {
        set_wait(f);
    } else {
        set_fall(f);
    }
}

/// `ftCommonLandingSetStatus` @ 0x80142D9C.
///
/// A fastfall that was still at terminal velocity on contact gets the heavy
/// landing, whose animation plays at **half speed** — so it is twice as many
/// frames of lag, which is the cost of fastfalling.
pub fn set_landing(f: &mut Fighter) {
    let heavy = f.physics.is_fastfall && f.physics.vel_air.y <= -f.attributes.tvel_fast;
    let (status, speed) = if heavy {
        (Status::LandingHeavy, 0.5)
    } else {
        (Status::LandingLight, 1.0)
    };
    let len = f.anim.landing;
    set_status(f, status, 0.0, StatusTiming::animation(len, speed));
}

/// `ftCommonLandingAirSetStatus`, for a fighter with a dedicated
/// `LandingAirX` motion file for the aerial they landed out of. The status
/// lasts that motion's length (`motion::anim_length`).
fn set_landing_air(f: &mut Fighter, status: Status) {
    let t = match crate::motion::anim_length(f.kind, status.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_status(f, status, 0.0, t);
}

/// `ftCommonLandingAirNullSetStatus`, for a fighter with no dedicated
/// `LandingAirX` motion for the aerial it landed out of: the ordinary
/// landing animation at `F_PCT_TO_DEC(flag1)` speed, so a flag of 50 lasts
/// twice as long.
pub(crate) fn set_landing_air_null(f: &mut Fighter, anim_speed: f32) {
    let len = f.anim.landing;
    set_status(
        f,
        Status::LandingAirNull,
        0.0,
        StatusTiming::at_speed(len, anim_speed),
    );
}

/// The playback rate the fighter's current clip starts at. This is
/// [`AnyStatus::anim_speed`], except for [`Status::LandingAirNull`] and
/// [`Status::LandingFallSpecial`], whose rate is the landing lag and so
/// lives only in the timing [`set_landing_air_null`] and
/// [`set_landing_fall_special`] stored.
pub fn clip_speed(f: &Fighter) -> f32 {
    // `gcSetAnimSpeed` on the fighter mid-status: the Fire Flower's hold
    // (`ftCommonFireFlowerShootProcAccessory`) and the Giant Punch's full
    // charge change the figatree's own rate, which the status clock
    // mirrors (RE-472).
    // `ftCommonLandingFallSpecialSetStatus` passes the move's landing lag
    // as the figatree's rate too (RE-503). The Barrel has no motion: it
    // keeps the previous clip's rate (`hazard::set_tarucann`).
    if f.status.status == Status::LandingAirNull
        || f.status.status == Status::LandingFallSpecial
        || matches!(
            f.status.status,
            AnyStatus::Common(
                Status::FireFlowerShoot | Status::FireFlowerShootAir | Status::TaruCann
            ) | AnyStatus::Donkey(DonkeyStatus::SpecialNLoop | DonkeyStatus::SpecialAirNLoop)
        )
    {
        f.status.timing.anim_speed
    } else {
        f.status.status.anim_speed()
    }
}

/// The landing callback for every airborne status that lands into a
/// grounded one: Fox's and Mario's special switches, then
/// `ftCommonAttackAirProcMap` @ `ftcommonattackair.c:50` for aerials and
/// `ftCommonFallSpecialProcMap` for helpless falls, else the plain
/// [`set_landing`].
pub fn set_landing_or_landing_air(f: &mut Fighter) {
    // The aerial Reflector statuses' `proc_map` is
    // `mpCommonProcFighterWaitOrLanding` (`ftfoxstatus.h:446-526`): landing
    // ends the Reflector (`mpCommonSetFighterWaitOrLanding`,
    // `mpcommon.c:673`); there is no grounded counterpart switch.
    if matches!(
        f.status.status,
        AnyStatus::Fox(
            FoxStatus::SpecialAirLwStart
                | FoxStatus::SpecialAirLwLoop
                | FoxStatus::SpecialAirLwHit
                | FoxStatus::SpecialAirLwEnd
                | FoxStatus::SpecialAirLwTurn
        )
    ) {
        if f.physics.vel_air.y > ATTACKAIR_SKIPLANDING_VEL_Y_MAX {
            set_wait(f);
        } else {
            set_landing(f);
        }
        return;
    }
    let fox_ground = match f.status.status {
        AnyStatus::Fox(FoxStatus::SpecialAirHiStart) => Some((FoxStatus::SpecialHiStart, 8.0)),
        AnyStatus::Fox(FoxStatus::SpecialAirHiHold) => Some((FoxStatus::SpecialHiHold, 0.0)),
        AnyStatus::Fox(FoxStatus::SpecialAirHiEnd) => Some((FoxStatus::SpecialHiEnd, 29.0)),
        _ => None,
    };
    if let Some((status, length)) = fox_ground {
        let timing = if length == 0.0 {
            StatusTiming::unknown()
        } else {
            StatusTiming::frames(length)
        };
        set_any_status(f, AnyStatus::Fox(status), f.status.anim_frame, timing);
        return;
    }
    if f.status.status == AnyStatus::Fox(FoxStatus::SpecialAirHi) {
        set_any_status(
            f,
            AnyStatus::Fox(FoxStatus::SpecialHiEnd),
            0.0,
            StatusTiming::frames(29.0),
        );
        return;
    }
    if f.status.status == AnyStatus::Mario(MarioStatus::SpecialAirN) {
        return switch_mario_fireball_ground(f);
    }
    if f.status.status == AnyStatus::Mario(MarioStatus::SpecialAirLw) {
        return switch_mario_tornado_ground(f);
    }
    let AnyStatus::Common(current) = f.status.status else {
        return set_landing(f);
    };
    match current {
        s if crate::item_throw::is_throw(s) => {
            if f.physics.vel_air.y > ATTACKAIR_SKIPLANDING_VEL_Y_MAX {
                set_wait(f);
            } else {
                set_landing(f);
            }
        }
        // `ftCommonAttackAirProcMap` @ `ftcommonattackair.c:50`: while the
        // script's flag 1 holds a landing-lag speed and Z was not tapped in
        // the last 10 frames (no smooth landing), the aerial's own
        // `LandingAirX` plays — or, for a fighter without one, the common
        // landing at `flag1`% speed (`LandingAirNull`). Otherwise a slow
        // descent skips landing and a fast one takes the ordinary landing.
        Status::AttackAirN
        | Status::AttackAirF
        | Status::AttackAirB
        | Status::AttackAirHi
        | Status::AttackAirLw => {
            let flag1 = f.motion_script.flags[1];
            if flag1 != 0 && f.tics_since_last_z > ATTACKAIR_SMOOTHLANDING_TICS_MAX {
                let landing = match current {
                    Status::AttackAirN => Status::LandingAirN,
                    Status::AttackAirF => Status::LandingAirF,
                    Status::AttackAirB => Status::LandingAirB,
                    Status::AttackAirHi => Status::LandingAirHi,
                    _ => Status::LandingAirLw,
                };
                match crate::motion::motion_desc(f.kind, landing.into()) {
                    Some(desc) if desc.anim_length != 0 => set_landing_air(f, landing),
                    _ => set_landing_air_null(f, flag1 as f32 * 0.01),
                }
            } else if f.physics.vel_air.y > ATTACKAIR_SKIPLANDING_VEL_Y_MAX {
                set_wait(f);
            } else {
                set_landing(f);
            }
        }
        // `mpCommonProcFighterCliffFloorCeil`'s `mpCommonSetFighterWaitOrLanding`
        // (`ftcommonstatus.h`): a jump, fall or pass meeting a floor slower
        // than 20 skips the landing (RE-524: Fox's jump onto a platform at
        // its apex lands in Wait).
        Status::JumpF
        | Status::JumpB
        | Status::JumpAerialF
        | Status::JumpAerialB
        | Status::Fall
        | Status::FallAerial
        | Status::Pass
        | Status::GuardPass
        | Status::StopCeil => {
            if f.physics.vel_air.y > ATTACKAIR_SKIPLANDING_VEL_Y_MAX {
                set_wait(f);
            } else {
                set_landing(f);
            }
        }
        // `ftCommonFallSpecialProcMap`: the shared map solver handles pass
        // and cliff checks before dispatching this landing branch.
        Status::FallSpecial => {
            if f.fall_special.is_goto_landing
                || f.physics.vel_air.y < FALLSPECIAL_SKIPLANDING_VEL_Y_MAX
            {
                let (interrupt, lag) = (
                    f.fall_special.is_allow_interrupt,
                    f.fall_special.landing_lag,
                );
                set_landing_fall_special(f, interrupt, lag);
            } else {
                set_wait(f);
            }
        }
        _ => set_landing(f),
    }
}

/// `ftCommonPassSetStatusParam` @ 0x80141DA0.
///
/// Dropping through: the fighter goes airborne with its vertical velocity
/// *zeroed*, and the floor it was on becomes the ignored line so the very
/// next collision test does not immediately put it back.
pub fn set_pass(f: &mut Fighter) {
    set_pass_status(f, Status::Pass);
}

/// `ftCommonPassSetStatusParam`: `Pass`, or `GuardPass` out of a shield.
pub fn set_pass_status(f: &mut Fighter, status: Status) {
    let line = f.floor.map(|s| s.line);
    f.set_fighter_air();
    let len = f.anim.pass;
    // `ftCommonSquatProcInterrupt` and `ftCommonGuardPassSetStatus` both
    // pass `frame_begin` 1.
    set_status(f, status, 1.0, StatusTiming::animation(len, 1.0));
    f.ignore_line = line;
    physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
    f.physics.vel_air.y = 0.0;
    f.stick.tap_y = STICKBUFFER_MAX;
}

/// `ftCommonAttack11SetStatus` @ `ftcommonattack1.c:127`, reduced to the
/// no-item case. Chains into `Attack12` on a well-timed repeated tap (see
/// [`Attack1State`] and `update`'s `Attack11` arm), and `Attack12` into the
/// character's `Attack13` ([`attack13_status`]).
pub fn set_attack11(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    set_status(
        f,
        Status::Attack11,
        0.0,
        StatusTiming::frames(attack_length(f, Status::Attack11)),
    );
    play_anim_events(f);
    f.motion_script.flags[1] = 0;
    f.attack1 = Attack1State {
        // `fp->attack1_followup_frames = attr->attack1_followup_frames`
        // (`ftcommonattack1.c:147`): the pack's `FTAttributes` value.
        followup_frames: f.attack1_followup_frames,
        is_goto_followup: false,
        status_id: Some(Status::Attack11.into()),
        ..Attack1State::default()
    };
}

/// `ftCommonAttack12SetStatus` @ `ftcommonattack1.c:152`, reduced to the
/// no-item case. Its `fkind` switch (`:167-194`) reloads
/// `attack1_followup_frames` with [`ATTACK1_FOLLOWUP_FRAMES_DEFAULT`] only
/// for Mario, Metal Mario, Luigi, Captain Falcon, Link, Ness and their
/// Polygons; everyone else keeps the `0.0` that `ftMainSetStatus` wrote
/// (`ftmain.c:4540-4542`), so their jab has no `Attack12` followup window.
pub fn set_attack12(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    if crate::grab::base_kind(f.kind) == crate::fighter::FighterKind::Pikachu {
        return set_attack11(f);
    }
    let len = attack_length(f, Status::Attack12);
    set_status(f, Status::Attack12, 0.0, StatusTiming::frames(len));
    play_anim_events(f);
    f.motion_script.flags[1] = 0;
    let rapid_input_count = f.attack1.rapid_input_count;
    let rapid_requested = f.attack1.rapid_requested;
    use crate::fighter::FighterKind;
    let followup_frames = match f.kind.character() {
        FighterKind::Mario
        | FighterKind::Luigi
        | FighterKind::Captain
        | FighterKind::Link
        | FighterKind::Ness => ATTACK1_FOLLOWUP_FRAMES_DEFAULT,
        // `set_status` has already zeroed it, as `ftMainSetStatus` does.
        _ => f.attack1.followup_frames,
    };
    f.attack1 = Attack1State {
        followup_frames,
        is_goto_followup: false,
        rapid_input_count,
        rapid_requested,
        rapid_is_anim_end: false,
        rapid_is_goto_loop: false,
        status_id: Some(Status::Attack12.into()),
    };
}

/// `ftCommonAttack100StartCheckInterruptCommon`'s `inputs_min` for the
/// fighters this codebase ports: `None` when the fighter has no `Attack100`.
fn rapid_inputs_min(kind: crate::fighter::FighterKind) -> Option<u8> {
    // `ftCommonAttack100StartCheckInterruptCommon` lists each with its
    // Polygon.
    match kind.character() {
        crate::fighter::FighterKind::Fox => Some(4),
        crate::fighter::FighterKind::Link => Some(5),
        crate::fighter::FighterKind::Captain => Some(6),
        crate::fighter::FighterKind::Kirby => Some(4),
        // Counted, but `Jab2` never sets flag 1, so the loop never starts
        // (`crate::purin`'s module docs).
        crate::fighter::FighterKind::Purin => Some(4),
        _ => None,
    }
}

/// The counting half of `ftCommonAttack100StartCheckInterruptCommon`: both
/// A taps and A releases count. Returns whether the count has reached the
/// fighter's minimum.
pub(crate) fn rapid_input(f: &mut Fighter) -> bool {
    let Some(min) = rapid_inputs_min(f.kind) else {
        return false;
    };
    if f.button_tap().contains(N64Buttons::A) || f.button_release().contains(N64Buttons::A) {
        f.attack1.rapid_input_count = f.attack1.rapid_input_count.saturating_add(1);
        if f.attack1.rapid_input_count >= min {
            f.attack1.rapid_requested = true;
            return true;
        }
    }
    false
}

/// `ftCommonAttack11ProcUpdate`, then `ftCommonAttack11ProcInterrupt`, in
/// source order, for a jab whose flag 1 lands mid-animation.
fn update_attack11_flagged(f: &mut Fighter) {
    let flag1 = f.motion_script.flags[1] != 0;
    if flag1 && f.attack1.is_goto_followup {
        set_attack12(f);
        // `ftMainProcUpdateInterrupt` reads `proc_interrupt` after
        // `proc_update`: the new `Attack12` runs its interrupt this frame,
        // so this frame's A release counts toward the rapid jab (RE-457).
        if f.status.status == Status::Attack12 {
            interrupt_attack12(f);
        }
        return;
    }
    if f.status.animation_ended() {
        return anim_end_set_wait(f);
    }
    if f.status.clock <= 2.0 && crate::grab::check_catch_attack11(f) {
        return;
    }
    // `ftCommonAttack100StartCheckInterruptCommon` cannot start the loop
    // from `Attack11`; it only records the request.
    rapid_input(f);
    // `ftCommonAttack12CheckGoto`.
    if f.attack1.followup_frames > 0.0 {
        f.attack1.followup_frames -= f.status.timing.anim_speed;
        if f.button_tap().contains(N64Buttons::A) {
            if flag1 {
                return set_attack12(f);
            }
            f.attack1.is_goto_followup = true;
        }
    }
}

/// `ftCommonAttack12ProcUpdate`, then `ftCommonAttack12ProcInterrupt`
/// (`ftCommonAttack13CheckGoto`, then
/// `ftCommonAttack100StartCheckInterruptCommon`), in source order.
fn update_attack12_flagged(f: &mut Fighter) {
    let flag1 = f.motion_script.flags[1] != 0;
    if flag1
        && f.attack1.rapid_requested
        && f.kind.character() != crate::fighter::FighterKind::Captain
    {
        return set_rapid_start(f);
    }
    if flag1 && f.attack1.is_goto_followup {
        if let Some(status) = attack13_status(f.kind) {
            return set_attack13(f, status);
        }
    }
    if f.status.animation_ended() {
        return anim_end_set_wait(f);
    }
    interrupt_attack12(f);
}

/// `ftCommonAttack12ProcInterrupt`: `ftCommonAttack13CheckGoto`, then
/// `ftCommonAttack100StartCheckInterruptCommon`.
fn interrupt_attack12(f: &mut Fighter) {
    let flag1 = f.motion_script.flags[1] != 0;
    if f.attack1.followup_frames > 0.0 && attack13_status(f.kind).is_some() {
        f.attack1.followup_frames -= f.status.timing.anim_speed;
        if f.button_tap().contains(N64Buttons::A) {
            if flag1 {
                let status = attack13_status(f.kind).expect("checked above");
                return set_attack13(f, status);
            }
            f.attack1.is_goto_followup = true;
        }
    }
    if rapid_input(f) && flag1 && f.kind.character() != crate::fighter::FighterKind::Captain {
        set_rapid_start(f);
    }
}

/// `ftCommonAttack100StartSetStatus` for the fighters with their own
/// `Attack100` statuses.
fn set_rapid_start(f: &mut Fighter) {
    match f.kind.character() {
        crate::fighter::FighterKind::Fox => set_fox_rapid_start(f),
        crate::fighter::FighterKind::Link => crate::link::set_attack100_start(f),
        crate::fighter::FighterKind::Captain => crate::captain::set_attack100_start(f),
        crate::fighter::FighterKind::Kirby => crate::kirby::set_attack100_start(f),
        _ => unreachable!("no Attack100 for this fighter"),
    }
}

fn set_fox_rapid_start(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    // ROM figatree file 753, `FTFoxAnimJabLoopStart`: 8 frames.
    set_any_status(
        f,
        AnyStatus::Fox(FoxStatus::Attack100Start),
        0.0,
        StatusTiming::frames(8.0),
    );
    // `ftCommonAttack100StartSetStatus` plays the first frame (RE-474).
    play_anim_events(f);
    f.attack1.rapid_is_anim_end = false;
    f.attack1.rapid_is_goto_loop = false;
}

/// `FTFoxAnimJabLoop`'s cycle: the N64 trace's `anim_frame` runs 0..37 and
/// wraps on the 38th update (RE-511).
const FOX_RAPID_LOOP_LENGTH: f32 = 38.0;
/// Where the loop's motion script sets flag 1: each pulse's end, and the
/// wrap, where the paused script resumes.
const FOX_RAPID_FLAG1_FRAMES: [f32; 6] = [4.0, 11.0, 18.0, 25.0, 32.0, FOX_RAPID_LOOP_LENGTH];

/// `ftCommonAttack100LoopSetStatus`. The vars carry over.
fn set_fox_rapid_loop(f: &mut Fighter) {
    set_any_status(
        f,
        AnyStatus::Fox(FoxStatus::Attack100Loop),
        0.0,
        StatusTiming::frames(FOX_RAPID_LOOP_LENGTH),
    );
    // `ftCommonAttack100LoopProcUpdate` calls `ftParamSetMotionID` at the
    // start of every loop, so each cycle is a new motion.
    f.set_motion_id(crate::stale::MotionAttackId::Attack100);
    f.stats.restart();
}

fn set_fox_rapid_end(f: &mut Fighter) {
    // ROM figatree file 755, `FTFoxAnimJabLoopEnd`: 8 frames.
    set_any_status(
        f,
        AnyStatus::Fox(FoxStatus::Attack100End),
        0.0,
        StatusTiming::frames(8.0),
    );
}

/// An attack's status length: its figatree's (`ftAnimEndSetWait`).
fn attack_length(f: &Fighter, status: Status) -> f32 {
    crate::motion::anim_length(f.kind, status.into()).unwrap_or(0.0)
}

/// `ftCommonAttackDashSetStatus` @ `ftcommonattackdash.c:10`.
pub fn set_dash_attack(f: &mut Fighter) {
    let len = attack_length(f, Status::AttackDash);
    set_status(f, Status::AttackDash, 0.0, StatusTiming::frames(len));
}

/// How many angled variants of a forward tilt or forward smash a fighter's
/// motion table carries. `ftCommonAttackS3SetStatus` and
/// `ftCommonAttackS4SetStatus` test `motion_desc[...HiS].anim_file_id` for
/// the five-angle branch, then `motion_desc[...Hi]` for the three-angle one;
/// a fighter with neither always gets the straight move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AngleVariants {
    One,
    Three,
    Five,
}

/// Read from each fighter's `dFT<Name>MotionDescs`.
pub(crate) fn ftilt_variants(kind: crate::fighter::FighterKind) -> AngleVariants {
    use crate::fighter::FighterKind;
    match crate::grab::base_kind(kind) {
        FighterKind::Fox | FighterKind::Samus | FighterKind::Captain => AngleVariants::Five,
        FighterKind::Link => AngleVariants::One,
        _ => AngleVariants::Three,
    }
}

pub(crate) fn fsmash_variants(kind: crate::fighter::FighterKind) -> AngleVariants {
    use crate::fighter::FighterKind;
    match kind.character() {
        FighterKind::Fox
        | FighterKind::Link
        | FighterKind::Kirby
        | FighterKind::Pikachu
        | FighterKind::Purin
        | FighterKind::Ness => AngleVariants::One,
        FighterKind::Yoshi | FighterKind::Captain => AngleVariants::Three,
        _ => AngleVariants::Five,
    }
}

/// `ftParamGetStickAngleRads` (`ftparam.c:245`): the stick's angle above
/// horizontal, `syUtilsArcTan2(stick.y, ABS(stick.x))`, in `[-π/2, π/2]`.
/// Every stick-direction gate compares this angle, never a slope.
pub(crate) fn stick_angle(f: &Fighter) -> f32 {
    ssb_engine::math::sy_arc_tan2(f32::from(f.stick.y), f32::from(f.stick.x).abs())
}

/// `ftCommonAttackS3SetStatus`'s angle split, on [`stick_angle`].
pub(crate) fn ftilt_status(variants: AngleVariants, angle: f32) -> Status {
    match variants {
        AngleVariants::Five if angle > ATTACKS3_5ANGLE_HI_MIN => Status::AttackS3Hi,
        AngleVariants::Five if angle > ATTACKS3_5ANGLE_HIS_MIN => Status::AttackS3HiS,
        AngleVariants::Five if angle < ATTACKS3_5ANGLE_LW_MIN => Status::AttackS3Lw,
        AngleVariants::Five if angle < ATTACKS3_5ANGLE_LWS_MIN => Status::AttackS3LwS,
        AngleVariants::Three if angle > ATTACKS3_3ANGLE_HI_MIN => Status::AttackS3Hi,
        AngleVariants::Three if angle < ATTACKS3_3ANGLE_LW_MIN => Status::AttackS3Lw,
        _ => Status::AttackS3,
    }
}

/// `ftCommonAttackS3SetStatus` @ `ftcommonattacks3.c:11`.
pub fn set_ftilt(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    let status = ftilt_status(ftilt_variants(f.kind), stick_angle(f));
    let len = attack_length(f, status);
    set_status(f, status, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
}

/// `ftCommonAttackHi3SetStatus` @ `ftcommonattackhi3.c:10`. Its
/// `AttackHi3F`/`AttackHi3B` split (`syUtilsArcTan2(y, x * lr)` against
/// `F_CLC_DTOR32(77)`/`F_CLC_DTOR32(103)`) runs only for a fighter with an
/// `AttackHi3F` motion file, and no fighter has one
/// (`stick_gate_tests::angled_move_variants_match_the_motion_tables`).
pub fn set_utilt(f: &mut Fighter) {
    let len = attack_length(f, Status::AttackHi3);
    set_status(f, Status::AttackHi3, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
}

/// `ftCommonAttackLw3SetStatus` @ `ftcommonattacklw3.c:59`.
pub fn set_dtilt(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    // `ftCommonAttackLw3InitStatusVars`, the status's `proc_status`.
    f.ness.dtilt_requested = false;
    f.motion_script.flags[1] = 0;
    let len = attack_length(f, Status::AttackLw3);
    set_status(f, Status::AttackLw3, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
}

/// The status-setting half of `ftCommonAttackAirCheckInterruptCommon` @
/// `ftcommonattackair.c:71` (the direction dispatch lives in
/// [`check_attack_air`]) — `ftMainSetStatus(..., FTSTATUS_PRESERVE_FASTFALL)`
/// needs no explicit handling here: an already-airborne fighter entering
/// another airborne status is a no-op for [`set_status`]'s own ground/air
/// transfer, which is the only thing that ever touches `is_fastfall`.
pub fn set_air_attack(f: &mut Fighter, status: Status) {
    // `fp->motion_vars.flags.flag1 = 0` (`ftcommonattackair.c:189`): the
    // smooth-landing flag of an earlier aerial does not carry over.
    f.motion_script.flags[1] = 0;
    let len = attack_length(f, status);
    // `ftCommonAttackAirCheckInterruptCommon`: `FTSTATUS_PRESERVE_FASTFALL`.
    set_any_status_preserve(
        f,
        status.into(),
        0.0,
        StatusTiming::frames(len),
        Preserve::FASTFALL,
    );
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
    f.link.dair_rehit_timer = 0;
    f.link.dair_cleared = false;
    // `fp->tics_since_last_z = FTINPUT_ZTRIGLAST_TICS_MAX`
    // (`ftcommonattackair.c:202`): only a Z tap during the aerial L-cancels.
    f.tics_since_last_z = ZTRIGLAST_TICS_MAX;
}

/// `ftCommonAttackS4SetStatus` @ `ftcommonattacks4.c:70`. The three-angle
/// branch uses the forward tilt's 17-degree split
/// (`FTCOMMON_ATTACKS4_3ANGLE_{HI,LW}_MIN`).
pub fn set_fsmash(f: &mut Fighter) {
    let status = fsmash_status(fsmash_variants(f.kind), stick_angle(f));
    // `ftMainSetStatus` keeps the motion flags: Pikachu's spark flags and
    // Ness's reflector flag start clear.
    let base = crate::grab::base_kind(f.kind);
    match base {
        crate::fighter::FighterKind::Pikachu => {
            f.motion_script.flags[2] = 0;
            f.motion_script.flags[1] = 0;
        }
        crate::fighter::FighterKind::Ness => f.motion_script.flags[1] = 0,
        _ => {}
    }
    let len = attack_length(f, status);
    set_status(f, status, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
    if base == crate::fighter::FighterKind::Pikachu {
        f.pikachu.thunder_shock_gfx = 0;
        crate::fteffect::set_lag_pauses_effects(f);
    }
}

/// `ftCommonAttackS4SetStatus`'s angle split, on [`stick_angle`].
pub(crate) fn fsmash_status(variants: AngleVariants, angle: f32) -> Status {
    match variants {
        AngleVariants::Five if angle > ATTACKS4_5ANGLE_HI_MIN => Status::AttackS4Hi,
        AngleVariants::Five if angle > ATTACKS4_5ANGLE_HIS_MIN => Status::AttackS4HiS,
        AngleVariants::Five if angle < ATTACKS4_5ANGLE_LW_MIN => Status::AttackS4Lw,
        AngleVariants::Five if angle < ATTACKS4_5ANGLE_LWS_MIN => Status::AttackS4LwS,
        AngleVariants::Three if angle > ATTACKS3_3ANGLE_HI_MIN => Status::AttackS4Hi,
        AngleVariants::Three if angle < ATTACKS3_3ANGLE_LW_MIN => Status::AttackS4Lw,
        _ => Status::AttackS4,
    }
}

/// `ftCommonAttackHi4SetStatus` @ `ftcommonattackhi4.c:10`.
pub fn set_usmash(f: &mut Fighter) {
    let len = attack_length(f, Status::AttackHi4);
    set_status(f, Status::AttackHi4, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
}

/// `ftCommonAttackLw4SetStatus` @ `ftcommonattacklw4.c:10`.
pub fn set_dsmash(f: &mut Fighter) {
    let len = attack_length(f, Status::AttackLw4);
    set_status(f, Status::AttackLw4, 0.0, StatusTiming::frames(len));
    // The setter plays the first frame (`ftMainPlayAnimEventsAll`).
    play_anim_events(f);
}

/// `ftCommonDamageFallSetStatusFromDamage` @ `ftcommondamagefall.c:53`,
/// reduced to the status change: hitstun over an airborne Damage/Fly status
/// ends into `DamageFall`, a plain fall the fighter is not yet fighting out
/// of — this is what [`update`]'s airborne-Damage arm calls.
pub fn set_damage_fall(f: &mut Fighter) {
    crate::reaction::set_damage_fall(f);
}

// ---------------------------------------------------------------------------
// Interrupt checks
// ---------------------------------------------------------------------------

/// `ftCommonKneeBendGetInputTypeCommon` @ 0x8013F474.
pub(crate) fn jump_input_type(f: &Fighter, stick_min: i32) -> JumpInput {
    if f.stick.y as i32 >= stick_min && f.stick.tap_y <= KNEEBEND_BUFFER_TICS_MAX {
        JumpInput::Stick
    } else if f.stick.jump_tapped {
        JumpInput::Button
    } else {
        JumpInput::None
    }
}

/// `ftCommonKneeBendCheckInterruptCommon` @ 0x8013F4D0.
pub fn check_kneebend(f: &mut Fighter) -> bool {
    match jump_input_type(f, KNEEBEND_STICK_MIN) {
        JumpInput::None => false,
        input => {
            set_kneebend(f, input);
            true
        }
    }
}

/// `ftCommonKneeBendCheckInterruptRun` @ 0x8013F598. A running fighter jumps
/// off a lower stick threshold — and off `>`, not `>=`.
pub fn check_kneebend_run(f: &mut Fighter) -> bool {
    let stick =
        if f.stick.y as i32 > KNEEBEND_RUN_STICK_MIN && f.stick.tap_y <= KNEEBEND_BUFFER_TICS_MAX {
            JumpInput::Stick
        } else if f.stick.jump_tapped {
            JumpInput::Button
        } else {
            JumpInput::None
        };
    match stick {
        JumpInput::None => false,
        input => {
            set_kneebend(f, input);
            true
        }
    }
}

/// `ftCommonDashCheckInterruptCommon` @ 0x8013ED64.
///
/// A dash input pointed *behind* the fighter turns instead of dashing, which
/// is what makes a dash-dance a sequence of turns rather than of dashes.
pub fn check_dash(f: &mut Fighter) -> bool {
    if (f.stick.x as i32).abs() < DASH_STICK_MIN || f.stick.tap_x >= DASH_BUFFER_TICS_MAX {
        return false;
    }
    if f.stick.forward(f.facing) < 0 {
        set_turn_invert_lr(f);
        return true;
    }
    // `ftParamSetStickLR`: face the way the stick points before dashing.
    f.facing = if f.stick.x >= 0 {
        Facing::Right
    } else {
        Facing::Left
    };
    set_dash(f);
    true
}

/// `ftCommonPassCheckInputSuccess` @ 0x80141E60 — needs the floor to actually
/// be passable, so holding down on solid ground squats instead.
pub fn check_pass(f: &mut Fighter) -> bool {
    // `ftCommonPassCheckInterruptCommon`: the drop goes through a squat
    // (`ftCommonPassSetStatusSquat`).
    if pass_input(f) {
        set_squat_pass(f);
        return true;
    }
    false
}

/// `ftCommonPassCheckInputSuccess` @ 0x80141E60.
fn pass_input(f: &Fighter) -> bool {
    let passable = f.floor.map(|s| s.passable()).unwrap_or(false);
    f.stick.y as i32 <= PASS_STICK_MIN && f.stick.tap_y < PASS_BUFFER_TICS_MAX && passable
}

/// `ftCommonAttackDashCheckInterruptCommon` @ `ftcommonattackdash.c:24`.
/// Held swing items use their dash swing; throwables use `LightThrowDash`.
pub fn check_attack_dash(f: &mut Fighter) -> bool {
    if f.button_tap().contains(N64Buttons::A) {
        if crate::item_throw::check_item_type_throw(f) {
            crate::item_throw::set_item_throw(f, Status::LightThrowDash);
            return true;
        }
        if f.items
            .held
            .is_some_and(|i| i.ty == crate::item::ItemType::Swing)
            && crate::item_use::check(f, 3, false)
        {
            return true;
        }
        set_dash_attack(f);
        return true;
    }
    false
}

/// `ftCommonAttackS4CheckInterruptCommon` @ `ftcommonattacks4.c:216`.
pub fn check_fsmash(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if (f.stick.x as i32).abs() < ATTACKS4_STICK_RANGE_MIN
        || f.stick.tap_x >= ATTACKS4_BUFFER_TICS_MAX
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f)
        || f.items
            .held
            .is_some_and(|i| i.ty == crate::item::ItemType::Shoot && f.items.held_multi == 0)
    {
        let s = if f.stick.x as f32 * f.facing.sign() >= 0.0 {
            Status::LightThrowF4
        } else {
            Status::LightThrowB4
        };
        crate::item_throw::set_item_throw(f, s);
    } else {
        // `ftParamSetStickLR` before the swing, the shot and the smash
        // alike (RE-468: Luigi's forward smash the other way from Wait).
        set_stick_lr(f);
        if f.items.held.is_some_and(|i| {
            matches!(
                i.ty,
                crate::item::ItemType::Swing | crate::item::ItemType::Shoot
            )
        }) && crate::item_use::check(f, 2, false)
        {
            return true;
        }
        set_fsmash(f);
    }
    true
}

/// `ftCommonAttackHi4CheckInterruptCommon` @ `ftcommonattackhi4.c:60`.
pub fn check_usmash(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if (f.stick.y as i32) < ATTACKHI4_STICK_RANGE_MIN || f.stick.tap_y >= ATTACKHI4_BUFFER_TICS_MAX
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowHi4);
    } else {
        set_usmash(f);
    }
    true
}

/// `ftCommonAttackLw4CheckInterruptCommon` @ `ftcommonattacklw4.c:60`.
pub fn check_dsmash(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if (f.stick.y as i32) > ATTACKLW4_STICK_RANGE_MIN || f.stick.tap_y >= ATTACKLW4_BUFFER_TICS_MAX
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowLw4);
    } else {
        set_dsmash(f);
    }
    true
}

/// `ftCommonAttackS3CheckInterruptCommon` @ `ftcommonattacks3.c:45`.
///
/// The decomp's `attr->is_have_attacks3` gate (and `is_have_attackhi3`,
/// `is_have_attacklw3` in the two below and in `AttackLw3`'s self
/// interrupt) is set for all 27 fighters' attributes
/// ([`CombatAttrs::is_have_tilts`](crate::motion::CombatAttrs), pinned by
/// `every_fighter_has_the_three_tilts`), so these checks leave it out.
pub fn check_ftilt(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    let x = f.stick.x as f32;
    if x * f.facing.sign() < ATTACKS3_STICK_RANGE_MIN as f32 {
        return false;
    }
    let angle = stick_angle(f);
    if (if angle < 0.0 { -angle } else { angle }) > STICK_ANGLE_50 {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowF);
    } else {
        if crate::item_use::check(f, 1, false) {
            return true;
        }
        set_ftilt(f);
    }
    true
}

/// `ftCommonAttackHi3CheckInterruptCommon` @ `ftcommonattackhi3.c:29`.
pub fn check_utilt(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if (f.stick.y as i32) < ATTACKHI3_STICK_RANGE_MIN {
        return false;
    }
    if stick_angle(f) <= STICK_ANGLE_50 {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowHi);
    } else {
        set_utilt(f);
    }
    true
}

/// `ftCommonAttackLw3CheckInterruptCommon` @ `ftcommonattacklw3.c:70`.
pub fn check_dtilt(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if (f.stick.y as i32) > ATTACKLW3_STICK_RANGE_MIN {
        return false;
    }
    if stick_angle(f) >= -STICK_ANGLE_50 {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowLw);
    } else {
        set_dtilt(f);
    }
    true
}

/// `ftCommonAttackAirCheckInterruptCommon` @ `ftcommonattackair.c:71`.
/// Held throwable items use the light-air-throw branch. Neutral normals
/// (both axes under the range minimum)
/// goes to `AttackAirN`; otherwise the same `tan(50°)` angle split as the
/// ground tilts picks up/down, and forward-relative-to-facing picks
/// forward/back.
pub fn check_attack_air(f: &mut Fighter) -> bool {
    if crate::item_use::holds_hammer(f) {
        return false;
    }
    if !f.button_tap().contains(N64Buttons::A) {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        return crate::item_throw::check_air(f);
    }
    let x = f.stick.x as f32;
    let y = f.stick.y as f32;
    let status = if x.abs() < ATTACKAIR_DIRECTION_STICK_RANGE_MIN as f32
        && y.abs() < ATTACKAIR_DIRECTION_STICK_RANGE_MIN as f32
    {
        Status::AttackAirN
    } else if stick_angle(f) > STICK_ANGLE_50 {
        Status::AttackAirHi
    } else if stick_angle(f) < -STICK_ANGLE_50 {
        Status::AttackAirLw
    } else if x * f.facing.sign() >= 0.0 {
        Status::AttackAirF
    } else {
        Status::AttackAirB
    };
    if matches!(status, Status::AttackAirN | Status::AttackAirF)
        && crate::item_use::check(f, 0, true)
    {
        return true;
    }
    if crate::motion::fighter_scripts(f.kind).is_none() {
        return false;
    }
    set_air_attack(f, status);
    true
}

/// `ftCommonAttack1CheckInterruptCommon` @ `ftcommonattack1.c:244`:
/// held throwables precede the normal jab and its followups.
pub fn check_attack1(f: &mut Fighter) -> bool {
    if f.button_tap().contains(N64Buttons::A) {
        if let Some(i) = f.items.held {
            if i.ty == crate::item::ItemType::Throw {
                crate::item_throw::set_item_throw(f, Status::LightThrowF);
                return true;
            }
            if f.input.buttons.contains(N64Buttons::Z) {
                crate::item_throw::set_item_throw(f, Status::LightThrowDrop);
                return true;
            }
        }
        if crate::item_use::check(f, 0, false) {
            return true;
        }
        if f.attack1.followup_frames != 0.0 {
            match f.attack1.status_id {
                Some(AnyStatus::Common(Status::Attack11)) => {
                    // Pikachu's `Attack11` again lives inside `set_attack12`.
                    set_attack12(f);
                    // `fp->attack1_input_count++` (`ftcommonattack1.c:287/297`).
                    f.attack1.rapid_input_count = f.attack1.rapid_input_count.saturating_add(1);
                    return true;
                }
                Some(AnyStatus::Common(Status::Attack12)) => {
                    if let Some(status) = attack13_status(f.kind) {
                        set_attack13(f, status);
                        return true;
                    }
                }
                _ => {}
            }
        } else {
            set_attack11(f);
            return true;
        }
    }
    if f.attack1.followup_frames != 0.0 {
        f.attack1.followup_frames -= f.status.timing.anim_speed;
    }
    false
}

/// `ftCommonSquatCheckInterruptCommon` @ 0x8014310C.
///
/// Two units below the pass threshold — the pass check runs first, so squat
/// takes over only for a hold that is not a fresh flick down.
pub fn check_squat(f: &mut Fighter) -> bool {
    if f.stick.y as i32 <= SQUAT_STICK_MIN - 2 {
        set_squat(f);
        return true;
    }
    false
}

/// `ftCommonTurnCheckInputSuccess` @ 0x8013ED90.
pub fn check_turn(f: &mut Fighter) -> bool {
    if f.stick.forward(f.facing) <= TURN_STICK_MIN {
        set_turn(f);
        return true;
    }
    false
}

/// `ftCommonWalkCheckInterruptCommon` @ 0x8013E648.
pub fn check_walk(f: &mut Fighter) -> bool {
    if f.stick.forward(f.facing) >= 8 {
        set_walk(f, 0.0);
        return true;
    }
    false
}

/// `ftCommonWaitCheckInterruptCommon` @ 0x8013E2A0.
pub fn check_wait(f: &mut Fighter) -> bool {
    if f.stick.forward(f.facing) < 0 || (f.stick.x as i32).abs() < 8 {
        set_wait(f);
        return true;
    }
    false
}

/// `ftCommonJumpAerialCheckInterruptCommon` @ 0x8014019C.
pub fn check_jump_aerial(f: &mut Fighter) -> bool {
    if crate::kirby::is_kirby(f.kind) {
        return crate::kirby::check_jump_aerial(f);
    }
    if crate::purin::is_purin(f.kind) {
        return crate::purin::check_jump_aerial(f);
    }
    if f.physics.jumps_used >= f.attributes.jumps_max {
        return false;
    }
    match jump_input_type(f, KNEEBEND_STICK_MIN) {
        JumpInput::None => false,
        _ => {
            set_jump_aerial(f);
            true
        }
    }
}

/// `ftCommonRunBrakeCheckInterruptRun` @ 0x8013F0A0.
pub fn check_run_brake(f: &mut Fighter) -> bool {
    if f.stick.forward(f.facing) < RUN_STICK_MIN {
        set_run_brake(f);
        return true;
    }
    false
}

/// The ground interrupt chain — `ftCommonGroundCheckInterrupt` in
/// `src/ft/fighter.h`, Wait's `proc_interrupt`: the landing chain (specials,
/// grab, smashes, tilts, jab, shield, taunt, jump, dash, pass, pipe), then
/// the squat, turn and walk, in the original's order. Returns whether any
/// check took the frame.
pub fn ground_interrupt(f: &mut Fighter) -> bool {
    landing_chain(f) || check_squat(f) || check_turn(f) || check_walk(f)
}

/// `FTCOMMON_LANDING_INTERRUPT_BEGIN`.
const LANDING_INTERRUPT_BEGIN: f32 = 4.0;

/// `ftCommonLandingProcInterrupt` @ 0x80142B70 for a landing that allows
/// interrupts: nothing for four frames; then on that frame a held-down
/// stick crouches straight into `SquatWait`, later into `Squat`, and the
/// chain ends in a turn or a walk.
fn landing_interrupt(f: &mut Fighter) {
    let frame = f.status.anim_frame;
    if frame < LANDING_INTERRUPT_BEGIN || landing_chain(f) {
        return;
    }
    if frame < LANDING_INTERRUPT_BEGIN + f.status.timing.anim_speed {
        if check_squat_wait_landing(f) {
            return;
        }
    } else if check_squat(f) {
        return;
    }
    if !check_turn(f) {
        check_walk(f);
    }
}

/// `ftCommonSquatWaitCheckInterruptLanding` @ 0x80143354.
fn check_squat_wait_landing(f: &mut Fighter) -> bool {
    if f.stick.y as i32 <= SQUAT_STICK_MIN - 2 {
        // `ftCommonSquatWaitSetStatusNoPass` (`ftcommonsquat.c:195-208`):
        // the squat vars restart; the plain `SquatWait` setter keeps them.
        set_status(f, Status::SquatWait, 0.0, StatusTiming::unknown());
        f.is_special_interrupt = true;
        f.interface.tag_wait = 120;
        f.status.squat = SquatVars {
            is_allow_pass: false,
            pass_wait: 0,
            lw4_wait: 0,
        };
        return true;
    }
    false
}

/// `ftCommonLandingCheckInterrupt`, the common prefix of the ground chains
/// (`ftCommonGroundCheckInterrupt` adds the squat, turn and walk).
fn landing_chain(f: &mut Fighter) -> bool {
    check_special_n(f)
        || check_special_hi(f)
        || check_special_lw(f)
        || crate::grab::check_catch_common(f)
        || check_fsmash(f)
        || check_usmash(f)
        || check_dsmash(f)
        || check_ftilt(f)
        || check_utilt(f)
        || check_dtilt(f)
        || check_attack1(f)
        || check_guard_on(f)
        || check_appeal(f)
        || check_kneebend(f)
        || check_dash(f)
        || check_pass(f)
        || (checks_dokan(f.status.status) && crate::dokan::check(f))
}

/// The statuses whose interrupt chain ends in
/// `ftCommonDokanStartCheckInterruptCommon` right after the pass check:
/// `Wait` (`ftCommonGroundCheckInterrupt`), the squats, the landings and the
/// teeters (`ftcommonsquat.c`, `ftcommonlanding.c`, `ftcommonottotto.c`).
/// The walks do not.
fn checks_dokan(s: AnyStatus) -> bool {
    matches!(
        s,
        AnyStatus::Common(
            Status::Wait
                | Status::Squat
                | Status::SquatWait
                | Status::SquatRv
                | Status::LandingLight
                | Status::LandingHeavy
                | Status::LandingFallSpecial
                | Status::OttottoWait
                | Status::Ottotto
        )
    )
}

/// A walking fighter's interrupt chain — the `ftCommonWalkCheckInterrupt`
/// macro at the top of `ftcommonwalk.c`.
///
/// Two differences from [`ground_interrupt`], both deliberate in the original:
///
/// * It ends in **Wait**, not Walk. A walk does not re-enter itself; changing
///   walk speed is handled after this returns false, by phase-matching the
///   animation rather than by starting a new status. Ending in Walk here would
///   reset the leg animation to frame zero every frame the stick moved.
/// * There is **no Turn**. Pushing the stick behind you while walking passes
///   `ftCommonWaitCheckInputSuccess` (which tests `stick * lr < 0`) and so
///   goes to Wait; Wait's chain then turns on the following frame. A walking
///   turnaround therefore costs one frame of standing that a standing
///   turnaround does not.
///
/// `check_attack1`/the tilt checks were missing here before the base-moveset
/// batch even though `ftCommonWalkCheckInterrupt`'s real macro has the same
/// attack prefix `ftCommonGroundCheckInterrupt` does — a real gap (attacking
/// out of a walk did nothing), not a deliberate original difference, now
/// closed alongside adding the tilts themselves.
pub fn walk_interrupt(f: &mut Fighter) -> bool {
    check_special_n(f)
        || check_special_hi(f)
        || check_special_lw(f)
        || crate::grab::check_catch_common(f)
        || check_fsmash(f)
        || check_usmash(f)
        || check_dsmash(f)
        || check_ftilt(f)
        || check_utilt(f)
        || check_dtilt(f)
        || check_attack1(f)
        || check_guard_on(f)
        || check_appeal(f)
        || check_kneebend(f)
        || check_dash(f)
        || check_squat(f)
        || check_wait(f)
}

// ---------------------------------------------------------------------------
// Per-status update
// ---------------------------------------------------------------------------

/// Runs one frame of the current status: its update, then its interrupts.
///
/// Split from the physics deliberately, matching the original's callback
/// order — `proc_update` can end the status, `proc_interrupt` can replace it,
/// and only then does `proc_physics` run on whatever status is now current.
pub fn update(f: &mut Fighter) {
    // `ftMainPlayAnimEventsAll`: the animation advances and the motion
    // script runs to the new frame before `proc_update`. A looping figatree
    // wraps its clock, which also resumes a paused script.
    play_anim(f);
    crate::motion::advance(f);
    // `ftMainRunUpdateColAnim`, then the hit-status timers' end.
    crate::colanim::run_update_interrupt(f);
    // `proc_passive` (`ftmain.c:1489`), after the frame's play: an electric
    // hit's `DamageE` hands over to the real damage status once hitlag is
    // over, and that status's first frame is the setter's own play.
    crate::attack::update_damage_e(f);
    crate::reaction::check_set_invincible(f);

    // Every extended (`AnyStatus::Mario`-style) status is handled
    // separately, in `update_extended` — unwrapping to a bare `Status` here
    // means the common-table match below needs no changes at all to stay
    // exactly what it was before `AnyStatus` existed.
    if crate::item_use::update(f) {
        return;
    }
    if crate::item_throw::update(f) {
        return;
    }
    if crate::grab::update(f) {
        return;
    }
    // The stars' `proc_update` only makes their effect
    // (`ftCommonThrownKirbyStarMakeEffect`): once, while none is attached.
    if crate::capture_kirby::is_star(f.status.status) {
        let queued = f
            .effects
            .iter()
            .any(|e| matches!(e, crate::fteffect::FighterEffect::CaptureKirbyStar));
        if !f.is_effect_attach && !queued {
            f.effects
                .push(crate::fteffect::FighterEffect::CaptureKirbyStar);
        }
        return;
    }
    let AnyStatus::Common(current) = f.status.status else {
        update_extended(f);
        return;
    };

    if crate::reaction::update(f, current) {
        return;
    }
    if crate::hazard::update(f, current) {
        return;
    }
    if crate::dokan::update(f, current) {
        return;
    }
    if crate::dead::update(f, current) {
        return;
    }
    match current {
        Status::KneeBend | Status::GuardKneeBend => update_kneebend(f),
        Status::Dash => update_dash(f),
        // `ftCommonRunProcInterrupt`: runs do not end on their own.
        Status::Run => {
            let _ = check_special_n(f)
                || crate::grab::check_catch_dash_run(f)
                || check_attack_dash(f)
                || check_guard_on_dash_run(f, 4)
                || check_appeal(f)
                || check_kneebend_run(f)
                || check_turn_run(f)
                || check_run_brake(f);
        }
        Status::Turn => update_turn(f),
        Status::TurnRun => update_turn_run(f),
        // `ftCommonSquatProcUpdate` (`ftAnimEndCheckSetStatus` into
        // `SquatWait`), then the current status's interrupt.
        Status::Squat => {
            if f.status.animation_ended() {
                set_squat_wait(f);
                squat_wait_interrupt(f);
            } else {
                squat_interrupt(f);
            }
        }
        Status::SquatWait => squat_wait_interrupt(f),
        // `ftCommonOttottoProcUpdate`, then the interrupt both teeters share.
        Status::Ottotto => {
            if f.status.animation_ended() {
                set_ottotto_wait(f);
            }
            ottotto_interrupt(f);
        }
        Status::OttottoWait => ottotto_interrupt(f),
        Status::SquatRv => {
            if f.status.animation_ended() {
                return anim_end_set_wait(f);
            }
            squat_rv_interrupt(f);
        }
        // `ftCommonFuraSleepProcUpdate`: every mash takes three extra frames
        // off the wait.
        Status::FuraSleep => {
            f.grab.breakout_wait -= 1;
            let before = f.grab.breakout_wait;
            crate::grab::update_breakout(f);
            f.grab.breakout_wait += (f.grab.breakout_wait - before) * 3;
            if f.grab.breakout_wait <= 0 {
                // `proc_update`: Wait's interrupt runs on the same frame.
                anim_end_set_wait(f);
            }
        }
        // `ftAnimEndSetWait`: the whole update function is the animation-end
        // test. Landing is here too, and its heavy variant runs the same
        // animation at half speed, so it takes twice as many frames to reach
        // the same length — the real cost of a fastfall.
        // `ftAnimEndSetWait`, then `ftCommonRunBrakeProcInterrupt`: a
        // jump, or in a brake from a run its first frames turn the run.
        Status::RunBrake => {
            if f.status.animation_ended() {
                return anim_end_set_wait(f);
            }
            if !check_kneebend_run(f) && f.motion_script.flags[1] != 0 && f.status.anim_frame <= 4.0
            {
                check_turn_run(f);
            }
        }
        // `ftCommonAttack11ProcUpdate` @ `ftcommonattack1.c:29`, reduced to
        // its `else` branch: no combo followup is ported (`crate::attack`'s
        // module docs), so the jab always ends in `ftAnimEndSetWait` rather
        // than checking for a buffered second tap.
        // `ftCommonAttack11ProcUpdate` @ `ftcommonattack1.c:31` and
        // `ftCommonAttack11ProcInterrupt` → `ftCommonAttack12CheckGoto` @
        // `ftcommonattack1.c:75,349`, collapsed into one check — see
        // `Attack1State`'s doc comment for why that is safe.
        // `ftCommonAttack11ProcUpdate` / `ProcInterrupt`: the script's flag 1
        // opens the chain into the next hit.
        Status::Attack11 => update_attack11_flagged(f),
        Status::Attack12 => update_attack12_flagged(f),
        // `ftCommonAttackDashProcUpdate`/`AttackS3ProcUpdate`/`AttackHi3ProcUpdate`
        // all reduce to `ftAnimEndSetWait` once combo-followup handling is
        // out of scope (`Attack11`'s own precedent) — none of these three
        // have a followup.
        // `ftCommonAttackS4ProcUpdate` @ `ftcommonattacks4.c:11` also reduces
        // to this for Mario — its Pikachu/Ness-specific reflector handling
        // doesn't apply. `AttackHi4`/`AttackLw4` have no `ProcUpdate`
        // override at all, so the default is the same.
        Status::AttackDash
        | Status::AttackS3Hi
        | Status::AttackS3HiS
        | Status::AttackS3
        | Status::AttackS3LwS
        | Status::AttackS3Lw
        | Status::AttackHi3
        | Status::AttackS4Hi
        | Status::AttackS4HiS
        | Status::AttackS4
        | Status::AttackS4LwS
        | Status::AttackS4Lw
        | Status::AttackHi4
        | Status::AttackLw4 => {
            // `ftCommonAttackS4ProcUpdate`'s Pikachu case; Ness's
            // `is_reflect` follows flag 1 in `combat::reflector`.
            if matches!(
                current,
                Status::AttackS4Hi
                    | Status::AttackS4HiS
                    | Status::AttackS4
                    | Status::AttackS4LwS
                    | Status::AttackS4Lw
            ) && crate::pikachu::is_pikachu(f.kind)
            {
                crate::pikachu::attack_s4_update(f);
            }
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        // `ftAnimEndSetWait`, then `ftCommonAppealProcInterrupt`: from flag 1
        // a grab or a shield ends the taunt.
        Status::Appeal => {
            if f.status.animation_ended() {
                return anim_end_set_wait(f);
            }
            if f.motion_script.flags[1] != 0 && !crate::grab::check_catch_common(f) {
                check_guard_on(f);
            }
        }
        // `ftCommonAttackLw3ProcUpdate` @ `ftcommonattacklw3.c:10`, minus the
        // repeated-tap extension (`is_goto_attacklw3`) — down tilt is
        // performed from a crouch and ends back in it, not in `Wait`.
        // `ftCommonAttackLw3ProcUpdate`: from motion flag 1 a buffered A
        // repeats the down tilt; its end crouches into `SquatWait`, whose
        // interrupt runs this frame. Then `ftCommonAttackLw3ProcInterrupt`.
        Status::AttackLw3 => {
            if f.motion_script.flags[1] != 0 && f.ness.dtilt_requested {
                return set_dtilt(f);
            }
            if f.status.animation_ended() {
                set_squat_wait(f);
                return squat_wait_interrupt(f);
            }
            if f.button_tap().contains(N64Buttons::A) {
                if f.motion_script.flags[1] != 0 {
                    set_dtilt(f);
                } else {
                    f.ness.dtilt_requested = true;
                }
            }
        }
        // `ftAnimEndSetFall` @ ftcommonstatus.h: a drop-through becomes a
        // plain fall once its animation is done.
        // `ftCommonPassProcInterrupt`: a special, an aerial or a jump;
        // after the fall, Fall's own (the same checks).
        Status::Pass | Status::GuardPass => {
            if f.status.animation_ended() {
                set_fall(f);
            }
            crate::reaction::air_interrupt(f);
        }
        // `ftCommonGuardOnProcUpdate` @ `ftcommonguard1.c:362`, minus the
        // Yoshi/effects side (module docs). No animation length is extracted
        // for the shield-raise, so — unlike a real multi-frame startup —
        // `GuardOn` resolves into `Guard` (or straight back out, or into a
        // break) on its very first update tick; see the `GuardState` docs.
        Status::GuardOn => {
            guard_check_schedule_release(f);
            guard_update_shield_vars(f);
            if f.guard.shield_health <= 0.0 {
                set_shield_break_fly(f);
            } else if f.status.animation_ended() {
                if f.guard.is_release {
                    set_guard_off(f);
                } else {
                    if f.kind == crate::fighter::FighterKind::Yoshi {
                        guard_yoshi_hit_status(f, false);
                        f.guard.is_shield = true;
                    }
                    set_guard(f);
                    guard_common_interrupt(f);
                }
            } else {
                guard_update_joints(f);
                guard_common_interrupt(f);
            }
        }
        // `ftCommonGuardProcUpdate` @ `ftcommonguard1.c:472`.
        Status::Guard => {
            guard_check_schedule_release(f);
            guard_update_shield_vars(f);
            if f.guard.shield_health <= 0.0 {
                set_shield_break_fly(f);
            } else if f.guard.is_release || !f.guard.is_shield {
                set_guard_off(f);
            } else {
                guard_init_joints(f);
                guard_common_interrupt(f);
            }
        }
        // `ftCommonGuardOffProcUpdate` @ `ftcommonguard2.c:60`.
        Status::GuardOff => {
            guard_update_shield_vars(f);
            if f.guard.shield_health <= 0.0 {
                set_shield_break_fly(f);
            } else if f.status.animation_ended() {
                anim_end_set_wait(f);
            } else {
                guard_update_joints(f);
            }
        }
        // `ftCommonGuardSetOffProcUpdate` @ `ftcommonguard2.c:93`.
        Status::GuardSetOff => {
            guard_check_schedule_release(f);
            f.guard.setoff_frames -= 1.0;
            if f.guard.setoff_frames <= 0.0 {
                if f.guard.is_release {
                    set_guard_off(f);
                } else {
                    set_guard(f);
                }
            } else {
                guard_init_joints(f);
            }
        }
        // `ftCommonCliffCatchProcUpdate` @ `ftcommoncliffcatchwait.c:10`: see
        // Follow the authored catch, dispatch, and action clocks.
        Status::CliffCatch => {
            if f.status.animation_ended() {
                set_cliff_wait(f);
            }
        }
        Status::CliffWait => update_cliff_wait(f),
        s @ (Status::CliffQuick | Status::CliffSlow) => {
            if f.status.animation_ended() {
                let next = match (s, f.cliff.action) {
                    (Status::CliffQuick, 1) => Status::CliffAttackQuick1,
                    (Status::CliffQuick, 2) => Status::CliffEscapeQuick1,
                    (Status::CliffQuick, _) => Status::CliffClimbQuick1,
                    (_, 1) => Status::CliffAttackSlow1,
                    (_, 2) => Status::CliffEscapeSlow1,
                    _ => Status::CliffClimbSlow1,
                };
                set_status(f, next, 0.0, guard_timing(f, next));
            }
        }
        s @ (Status::CliffClimbQuick1
        | Status::CliffClimbSlow1
        | Status::CliffAttackQuick1
        | Status::CliffAttackSlow1
        | Status::CliffEscapeQuick1
        | Status::CliffEscapeSlow1) => {
            if f.status.animation_ended() {
                let next = cliff_phase1_to_2(s);
                let slow = matches!(
                    s,
                    Status::CliffClimbSlow1 | Status::CliffAttackSlow1 | Status::CliffEscapeSlow1
                );
                let kind = f.cliff.action + if slow { 3 } else { 0 };
                set_status(f, next, 0.0, guard_timing(f, next));
                f.situation = if f.cliff_air_mask & (1 << kind) != 0 {
                    Situation::Air
                } else {
                    Situation::Ground
                };
                // `ftCommonCliffCommon2InitStatusVars`.
                f.dokan.is_jostle_ignore = f.situation == Situation::Ground;
                f.cliff.place_phase2 = true;
            }
        }
        Status::CliffClimbQuick2
        | Status::CliffClimbSlow2
        | Status::CliffAttackQuick2
        | Status::CliffAttackSlow2
        | Status::CliffEscapeQuick2
        | Status::CliffEscapeSlow2 => {
            if f.status.animation_ended() {
                end_cliff_recovery(f);
            }
        }
        Status::LandingLight | Status::LandingHeavy => {
            if f.status.animation_ended() {
                return anim_end_set_wait(f);
            }
            landing_interrupt(f);
        }
        s if s.is_actionable_on_ground() => {
            if s.is_walk() {
                update_walk(f);
            } else {
                ground_interrupt(f);
            }
        }
        // `ftAnimEndSetFall`: an aerial attack that runs out without landing
        // first drops the fighter into a plain fall — landing mid-move is
        // handled separately, in `Fighter::tick_air` via
        // `set_landing_or_landing_air`.
        Status::AttackAirLw if f.kind.character() == crate::fighter::FighterKind::Link => {
            crate::link::update_attack_air_lw(f)
        }
        Status::AttackAirN
        | Status::AttackAirF
        | Status::AttackAirB
        | Status::AttackAirHi
        | Status::AttackAirLw => {
            if f.status.animation_ended() {
                anim_end_set_fall(f);
            }
        }
        // `LandingAirF`/`Hi`/`B`/`Lw` have no extracted animation length
        // (`set_landing_air`'s docs), so they collapse to `Wait` on the tick
        // after they are entered.
        // `ftAnimEndSetWait` with `ftCommonLandingProcInterrupt`'s
        // `is_allow_interrupt` clear (`ftCommonLandingAirSetStatus`).
        Status::LandingAirN
        | Status::LandingAirF
        | Status::LandingAirB
        | Status::LandingAirHi
        | Status::LandingAirLw => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        // `LandingAirNull`'s length is real (`set_landing_air_null`'s docs).
        Status::LandingAirNull => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        // `ftCommonFallSpecialProcInterrupt` @ `ftcommonfallspecial.c:10`:
        // unlike a plain `Fall`, only a jump cancel is checked here — no
        // aerial attack. In practice `check_jump_aerial` never succeeds
        // either, since `set_fall_special` already spends every jump
        // (`jumps_used = jumps_max`), matching the real "helpless" recovery
        // fall. The physics (gravity/drift/fastfall) run in `Fighter::tick_air`,
        // not here — same split as every other status.
        Status::FallSpecial => {
            check_jump_aerial(f);
        }
        // `ftAnimEndSetWait`, then `ftCommonLandingProcInterrupt` when the
        // setter allowed it.
        Status::LandingFallSpecial => {
            if f.status.animation_ended() {
                return anim_end_set_wait(f);
            }
            if f.fall_special.landing_allow_interrupt {
                landing_interrupt(f);
            }
        }
        // `ftCommonFallProcInterrupt` @ `ftcommonfall.c:10`: attack outranks
        // a second jump.
        // `check_attack_air` needs `&mut Fighter`, which a match guard on
        // `f.status.status` can't borrow alongside — clippy's
        // `collapsible_match` suggestion for this doesn't compile.
        #[allow(clippy::collapsible_match)]
        // `ftCommonYoshiEggProcUpdate`; its interrupt only wiggles the
        // effect.
        Status::YoshiEgg => crate::capture_yoshi::update_egg(f),
        // `ftAnimEndSetFall`, then the current status's interrupt (Fall's is
        // the jump's).
        Status::JumpF | Status::JumpB => {
            if f.status.animation_ended() {
                set_fall(f);
            }
            air_interrupt(f);
        }
        s if !s.is_grounded() => {
            // `ftCommonJumpAerialUpdateModelYaw`: only Yoshi sets a turn.
            if matches!(s, Status::JumpAerialF | Status::JumpAerialB) {
                crate::yoshi::update_jump_aerial_turn(f);
                if f.status.animation_ended() {
                    set_fall(f);
                }
            }
            if !check_special_n(f)
                && !check_special_hi(f)
                && !check_special_lw(f)
                && !check_attack_air(f)
            {
                check_jump_aerial(f);
            }
        }
        _ => {}
    }
}

/// The extended-status counterpart of `update`'s common-table match, for
/// whichever fighter-specific status a [`Fighter`] is currently in — see
/// [`AnyStatus`].
fn update_extended(f: &mut Fighter) {
    if crate::appear::slot(f.status.status).is_some() {
        return crate::appear::update(f);
    }
    match f.status.status {
        // The battle entry runs in `crate::appear`.
        AnyStatus::Mario(MarioStatus::AppearR | MarioStatus::AppearL)
        | AnyStatus::Fox(FoxStatus::AppearR | FoxStatus::AppearL)
        | AnyStatus::Donkey(DonkeyStatus::AppearR | DonkeyStatus::AppearL) => {}
        AnyStatus::Samus(_) => crate::samus::update(f),
        AnyStatus::Link(_) => crate::link::update(f),
        AnyStatus::Yoshi(_) => crate::yoshi::update(f),
        AnyStatus::Captain(_) => crate::captain::update(f),
        AnyStatus::Kirby(_) => crate::kirby::update(f),
        AnyStatus::Pikachu(_) => crate::pikachu::update(f),
        AnyStatus::Purin(_) => crate::purin::update(f),
        AnyStatus::Ness(_) => crate::ness::update(f),
        // Master Hand's `proc_update` and `proc_interrupt` read the map, so
        // `Fighter::tick_interrupt` runs them (`crate::boss::update`).
        AnyStatus::Boss(_) => {}
        AnyStatus::Donkey(DonkeyStatus::SpecialNStart | DonkeyStatus::SpecialAirNStart) => {
            if f.status.animation_ended() {
                // `ftAnimEndCheckSetStatus`, then the loop's interrupt on
                // the frame it starts.
                donkey_charge_loop(f);
                donkey_charge_loop_interrupt(f);
            } else {
                // `ftDonkeySpecialNStartProcInterrupt`.
                let taps = f.button_tap();
                if taps.contains(N64Buttons::A) || taps.contains(N64Buttons::B) {
                    f.donkey_special_n.release = true;
                }
            }
        }
        AnyStatus::Donkey(DonkeyStatus::SpecialNLoop | DonkeyStatus::SpecialAirNLoop) => {
            // `ftDonkeySpecialNLoopProcUpdate`: on the frame the looping
            // figatree wraps.
            let anim_frame = f.status.anim_frame;
            if (0.0..f.status.timing.anim_speed).contains(&anim_frame) {
                if f.donkey_special_n.charging
                    && f.donkey_special_n.charge_level < DONKEY_GIANTPUNCH_CHARGE_MAX
                {
                    f.donkey_special_n.charge_level += 1;
                    if f.donkey_special_n.charge_level == DONKEY_GIANTPUNCH_CHARGE_MAX {
                        f.status.timing.anim_speed = DONKEY_GIANTPUNCH_CHARGE_ANIM_SPEED;
                        crate::colanim::check_set(
                            f,
                            crate::colanim::ColAnimId::FIGHTER_COMMON_SPECIAL_N_CHARGE,
                            0,
                        );
                        f.donkey_special_n.cancel = true;
                    }
                }
                if f.donkey_special_n.cancel {
                    // `mpCommonSetFighterWaitOrFall` from `proc_update`:
                    // Wait's or Fall's `proc_interrupt` runs on this frame.
                    anim_end_set_wait_or_fall(f);
                    return;
                } else if f.donkey_special_n.release {
                    donkey_charge_release(f);
                    return;
                }
                f.donkey_special_n.charging = true;
            }
            donkey_charge_loop_interrupt(f);
        }
        AnyStatus::Donkey(
            DonkeyStatus::SpecialNEnd
            | DonkeyStatus::SpecialAirNEnd
            | DonkeyStatus::SpecialNFull
            | DonkeyStatus::SpecialAirNFull,
        ) => {
            // `ftDonkeySpecialNEndProcUpdate`.
            if f.status.animation_ended() {
                if f.is_grounded() {
                    anim_end_set_wait(f);
                } else {
                    anim_end_set_fall(f);
                }
            } else if matches!(
                f.status.status,
                AnyStatus::Donkey(DonkeyStatus::SpecialNEnd | DonkeyStatus::SpecialAirNEnd)
            ) {
                let bonus = i32::from(f.donkey_special_n.attack_charge)
                    * DONKEY_GIANTPUNCH_CHARGE_DAMAGE_MUL;
                for coll in &mut f.attack_colls {
                    if coll.state == crate::combat::AttackState::New {
                        coll.damage += bonus;
                    }
                }
            }
        }
        AnyStatus::Donkey(DonkeyStatus::SpecialHi | DonkeyStatus::SpecialAirHi) => {
            if f.status.animation_ended() {
                if f.is_grounded() {
                    anim_end_set_wait(f);
                } else {
                    // `FTDONKEY_SPINNINGKONG_*`: accelerating, no forced
                    // landing (RE-468).
                    set_fall_special(f, 1.0, true, false, 0.3, true);
                }
            }
        }
        AnyStatus::Donkey(DonkeyStatus::SpecialLwStart) => {
            if f.status.animation_ended() {
                set_any_status(
                    f,
                    AnyStatus::Donkey(DonkeyStatus::SpecialLwLoop),
                    0.0,
                    StatusTiming::looping(DONKEY_SPECIAL_LW_LOOP_FRAMES),
                );
                // `proc_interrupt` is read after `proc_update`: the loop's
                // runs on the frame it starts.
                donkey_special_lw_loop_interrupt(f);
            }
        }
        AnyStatus::Donkey(DonkeyStatus::SpecialLwLoop) => {
            // `ftDonkeySpecialLwLoopProcUpdate`: on the frame the looping
            // figatree wraps (`0 <= anim_frame < anim_speed`) a B tap since
            // the last wrap plays the slap again; otherwise the slap ends.
            let anim_frame = f.status.anim_frame;
            if (0.0..f.status.timing.anim_speed).contains(&anim_frame) {
                if f.donkey_special_lw.loop_requested {
                    f.donkey_special_lw.loop_requested = false;
                } else {
                    set_any_status(
                        f,
                        AnyStatus::Donkey(DonkeyStatus::SpecialLwEnd),
                        0.0,
                        StatusTiming::frames(5.0),
                    );
                    return;
                }
            }
            donkey_special_lw_loop_interrupt(f);
        }
        AnyStatus::Donkey(DonkeyStatus::SpecialLwEnd) => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        // `ftCommonAttack13ProcUpdate` @ `ftcommonattack1.c:63`, minus the
        // Captain-only `Attack100` branch (doesn't apply to Mario).
        AnyStatus::Mario(MarioStatus::Attack13) => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        AnyStatus::Mario(MarioStatus::SpecialN | MarioStatus::SpecialAirN) => {
            // `dMarioMainMotion_0x1688`: WaitAsync(16), then SetFlag0(1).
            // The source accessory callback consumes that flag exactly once
            // and hands weapon creation to `wpManager` after fighter update.
            if f.status.clock >= MARIO_FIREBALL_SPAWN_FRAME && !f.mario_special_n.spawned {
                f.mario_special_n.spawned = true;
                // `ftMarioSpecialNProcAccessory`'s `fkind` switch picks
                // the Fireball attribute row.
                let kind = if f.kind.character() == crate::fighter::FighterKind::Luigi {
                    crate::weapon::WeaponKind::LuigiFireball
                } else {
                    crate::weapon::WeaponKind::MarioFireball
                };
                f.queue_weapon_spawn_posed(
                    crate::weapon::WeaponSpawn {
                        kind,
                        owner_port: f.port,
                        team: f.team,
                        stale: crate::stale::WeaponStale::of(f),
                        // The root until the accessory places it.
                        position: f.pos,
                        facing: f.facing.sign(),
                    },
                    MARIO_FIREBALL_POSE,
                );
            }
            if f.status.animation_ended() {
                if f.situation == Situation::Ground {
                    anim_end_set_wait(f);
                } else {
                    anim_end_set_fall(f);
                }
            }
        }
        AnyStatus::Mario(MarioStatus::SpecialHi | MarioStatus::SpecialAirHi) => {
            if f.status.animation_ended() {
                // (drift, unknown TRUE, is_fall_accelerate FALSE,
                // is_goto_landing TRUE, ...): the terminal-velocity fall
                // (RE-468).
                set_fall_special(
                    f,
                    MARIO_SUPERJUMP_AIR_DRIFT,
                    false,
                    true,
                    MARIO_SUPERJUMP_LANDING_LAG,
                    false,
                );
            } else {
                apply_mario_special_hi_interrupt(f);
            }
        }
        AnyStatus::Mario(MarioStatus::SpecialLw) => {
            // `ftMarioSpecialLwProcUpdate`: a dust cloud behind, then one
            // ahead, every eight frames while flag 3 is up.
            if f.motion_script.flags[3] != 0 {
                f.mario_special_lw.dust_effect_int -= 1;
                let lr = f.facing.sign() as i8;
                use crate::fteffect::{kind, request, EffectRequest};
                if f.mario_special_lw.dust_effect_int == 4 {
                    request(f, EffectRequest::at_joint(kind::DUST_LIGHT, 0, -lr));
                } else if f.mario_special_lw.dust_effect_int == 0 {
                    request(f, EffectRequest::at_joint(kind::DUST_LIGHT, 0, lr));
                    f.mario_special_lw.dust_effect_int = 8;
                }
            }
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        AnyStatus::Mario(MarioStatus::SpecialAirLw) => {
            if f.status.clock >= MARIO_TORNADO_FINISH_FRAME {
                f.mario_special_lw.rise_enabled = false;
                f.mario_special_lw.rise_exhausted = true;
            }
            if f.status.animation_ended() {
                anim_end_set_fall(f);
            }
        }
        AnyStatus::Fox(FoxStatus::Attack100Start) => {
            if f.status.animation_ended() {
                set_fox_rapid_loop(f);
            }
        }
        AnyStatus::Fox(FoxStatus::Attack100Loop) => {
            // `ftCommonAttack100LoopProcUpdate` @ `ftcommonattack100.c:107`:
            // the loop ends on a flag 1 once the animation has wrapped and
            // no A edge came since the previous flag 1.
            let wrapped = f.status.animation_ended();
            if wrapped {
                f.attack1.rapid_is_anim_end = true;
            }
            let clock = f.status.clock;
            let speed = f.status.timing.anim_speed;
            if FOX_RAPID_FLAG1_FRAMES
                .iter()
                .any(|&at| clock >= at && clock - speed < at)
            {
                if f.attack1.rapid_is_anim_end && !f.attack1.rapid_is_goto_loop {
                    set_fox_rapid_end(f);
                    return;
                }
                if crate::item_throw::check_get(f) {
                    return;
                }
                f.attack1.rapid_is_goto_loop = false;
            }
            if wrapped {
                set_fox_rapid_loop(f);
            }
            // `ftCommonAttack100LoopProcInterrupt` records either A edge.
            if f.button_tap().contains(N64Buttons::A) || f.button_release().contains(N64Buttons::A)
            {
                f.attack1.rapid_is_goto_loop = true;
            }
        }
        AnyStatus::Fox(FoxStatus::Attack100End) => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialN | FoxStatus::SpecialAirN) => {
            let spawn_frame = if f.status.status == AnyStatus::Fox(FoxStatus::SpecialN) {
                25.0
            } else {
                15.0
            };
            if f.status.clock >= spawn_frame && !f.fox_special_n.spawned {
                f.fox_special_n.spawned = true;
                // `ftFoxSpecialNProcUpdate` takes joint 17 plus 60 as
                // this frame's play poses it ([`FOX_BLASTER_POSE`]).
                f.queue_weapon_spawn_posed(
                    crate::weapon::WeaponSpawn {
                        kind: crate::weapon::WeaponKind::FoxBlaster,
                        owner_port: f.port,
                        team: f.team,
                        stale: crate::stale::WeaponStale::of(f),
                        position: ssb_engine::math::Vec3::new(
                            f.pos.x + 60.0 * f.facing.sign(),
                            f.pos.y,
                            f.pos.z,
                        ),
                        facing: f.facing.sign(),
                    },
                    FOX_BLASTER_POSE,
                );
            }
            let repeat_frame = if f.status.status == AnyStatus::Fox(FoxStatus::SpecialN) {
                29.0
            } else {
                15.0
            };
            // `ftFoxSpecialNProcUpdate` ends it with
            // `mpCommonSetFighterWaitOrFall`, whose status's `proc_interrupt`
            // then runs on this frame instead of the repeat check
            // (`ftFoxSpecialNProcInterrupt`).
            if f.status.animation_ended() {
                anim_end_set_wait_or_fall(f);
            } else if f.status.clock >= repeat_frame && f.button_tap().contains(N64Buttons::B) {
                set_fox_special_n(f);
                f.stats.restart();
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialHiStart | FoxStatus::SpecialAirHiStart) => {
            if f.status.animation_ended() {
                set_fox_special_hi_hold(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialHiHold | FoxStatus::SpecialAirHiHold) => {
            if f.fox_special_hi.launch_delay > 0 {
                f.fox_special_hi.launch_delay -= 1;
            }
            if f.fox_special_hi.launch_delay == 0 {
                set_fox_special_hi_travel(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialHi | FoxStatus::SpecialAirHi) => {
            if f.fox_special_hi.travel_frames > 0 {
                f.fox_special_hi.travel_frames -= 1;
            }
            if f.fox_special_hi.travel_frames == 0 {
                set_fox_special_hi_end(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialHiEnd) => {
            if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialAirHiEnd) => {
            if f.status.animation_ended() {
                // `FTFOX_FIREFOX_*`: accelerating, no forced landing.
                set_fall_special(f, 1.0, true, false, 0.34, true);
            }
        }
        // `ftFoxSpecialAirHiBoundProcUpdate` (`ftfoxspecialhi.c:402`): the
        // script's flag 1 cuts an airborne bound short; at the end the air
        // falls specially and the ground waits.
        AnyStatus::Fox(FoxStatus::SpecialAirHiBound) => {
            let air = f.situation == Situation::Air;
            if (f.motion_script.flags[1] != 0 && air) || (f.status.animation_ended() && air) {
                set_fall_special(f, 1.0, true, false, 0.34, true);
            } else if f.status.animation_ended() {
                anim_end_set_wait(f);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialLwStart | FoxStatus::SpecialAirLwStart) => {
            update_fox_reflector_effect(f);
            if !f.input.buttons.contains(N64Buttons::B) {
                f.fox_special_lw.released = true;
            }
            if f.status.animation_ended() {
                set_fox_special_lw_phase(f, 0);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialLwLoop | FoxStatus::SpecialAirLwLoop) => {
            update_fox_reflector_effect(f);
            if !f.input.buttons.contains(N64Buttons::B) {
                f.fox_special_lw.released = true;
            }
            f.fox_special_lw.release_lag = f.fox_special_lw.release_lag.saturating_sub(1);
            if f.fox_special_lw.released && f.fox_special_lw.release_lag == 0 {
                set_fox_special_lw_phase(f, 2);
            } else if f.stick.forward(f.facing) <= TURN_STICK_MIN {
                set_fox_special_lw_phase(f, 1);
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialLwTurn | FoxStatus::SpecialAirLwTurn) => {
            update_fox_reflector_effect(f);
            if !f.input.buttons.contains(N64Buttons::B) {
                f.fox_special_lw.released = true;
            }
            f.fox_special_lw.release_lag = f.fox_special_lw.release_lag.saturating_sub(1);
            fox_reflector_turn_dec_frames(f);
            if f.fox_special_lw.turn_frames == 0 {
                if f.fox_special_lw.released && f.fox_special_lw.release_lag == 0 {
                    set_fox_special_lw_phase(f, 2);
                } else {
                    set_fox_special_lw_phase(f, 0);
                }
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialLwHit | FoxStatus::SpecialAirLwHit) => {
            update_fox_reflector_effect(f);
            if !f.input.buttons.contains(N64Buttons::B) {
                f.fox_special_lw.released = true;
            }
            f.fox_special_lw.release_lag = f.fox_special_lw.release_lag.saturating_sub(1);
            if f.status.animation_ended() {
                set_fox_special_lw_phase(
                    f,
                    if f.fox_special_lw.released && f.fox_special_lw.release_lag == 0 {
                        2
                    } else {
                        0
                    },
                );
            }
        }
        AnyStatus::Fox(FoxStatus::SpecialLwEnd | FoxStatus::SpecialAirLwEnd) => {
            update_fox_reflector_effect(f);
            if f.status.animation_ended() {
                if f.situation == Situation::Ground {
                    anim_end_set_wait(f);
                } else {
                    anim_end_set_fall(f);
                }
            }
        }
        AnyStatus::Common(_) => unreachable!("update dispatches Common statuses itself"),
        // Cargo statuses are run by `crate::grab::update` before this.
        AnyStatus::Donkey(_) => {}
    }
}

/// `ftCommonAttack13CheckFighterKind` @ `ftcommonattack1.c:9` — which
/// fighters have a jab-combo finisher at all, and which extended status it
/// is. `None` for a fighter with no `Attack13` (most of them; the original
/// falls back to `Attack100`'s rapid-jab loop instead for a different,
/// smaller set).
pub fn attack13_status(kind: crate::fighter::FighterKind) -> Option<AnyStatus> {
    // `ftCommonAttack11/12` list each fighter with its variants.
    match kind.character() {
        crate::fighter::FighterKind::Mario | crate::fighter::FighterKind::Luigi => {
            Some(AnyStatus::Mario(MarioStatus::Attack13))
        }
        crate::fighter::FighterKind::Link => Some(AnyStatus::Link(LinkStatus::Attack13)),
        crate::fighter::FighterKind::Captain => Some(AnyStatus::Captain(CaptainStatus::Attack13)),
        crate::fighter::FighterKind::Ness => Some(AnyStatus::Ness(NessStatus::Attack13)),
        _ => None,
    }
}

/// `ftCommonAttack13SetStatus` @ `ftcommonattack1.c:199`, reduced to Mario's
/// own branch (every fighter with an `Attack13` maps to a different
/// per-character status in the original; [`attack13_status`] is this
/// codebase's equivalent of that `switch`).
pub fn set_attack13(f: &mut Fighter, status: AnyStatus) {
    if crate::item_throw::check_get(f) {
        return;
    }
    let len = crate::motion::anim_length(f.kind, status).unwrap_or(0.0);
    set_any_status(f, status, 0.0, StatusTiming::frames(len));
    play_anim_events(f);
    f.motion_script.flags[1] = 0;
    f.attack1.is_goto_followup = false;
    f.attack1.status_id = Some(status);
}

/// `ftCommonKneeBendProcUpdate` @ 0x8013F2A0 and `...ProcInterrupt` @ 0x8013F334.
///
/// Two things accumulate during a jumpsquat: the best upward stick deflection
/// seen (which sets a stick jump's height), and whether the jump button came
/// back up inside the short-hop window. Both are why holding up through the
/// squat jumps higher than flicking.
fn update_kneebend(f: &mut Fighter) {
    // `ftCommonKneeBendProcUpdate`.
    if f.status.jump_input == JumpInput::Button
        && f.status.clock <= KNEEBEND_SHORTHOP_FRAMES
        && f.stick.jump_released
    {
        f.status.is_shorthop = true;
    }
    if f.status.animation_ended() {
        // The jump's own interrupt runs this frame; the squat's stick
        // sample does not.
        set_jump(f);
        air_interrupt(f);
        return;
    }
    // `ftCommonKneeBendProcInterrupt`.
    if check_special_hi(f) || check_usmash_kneebend(f) {
        return;
    }
    if f.status.jump_force < f.stick.y {
        f.status.jump_force = f.stick.y;
    }
}

/// `ftCommonAttackHi4CheckInterruptKneeBend`: an up smash out of a
/// jumpsquat needs no fresh flick.
fn check_usmash_kneebend(f: &mut Fighter) -> bool {
    if !f.button_tap().contains(N64Buttons::A) || (f.stick.y as i32) < ATTACKHI4_STICK_RANGE_MIN {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowHi4);
    } else {
        set_usmash(f);
    }
    true
}

/// `ftCommonJumpProcInterrupt` and `ftCommonFallProcInterrupt`: an aerial
/// special, an aerial attack, or a second jump.
fn air_interrupt(f: &mut Fighter) {
    if !check_special_n(f) && !check_special_hi(f) && !check_special_lw(f) && !check_attack_air(f) {
        check_jump_aerial(f);
    }
}

/// `ftCommonDashProcUpdate` @ 0x8013EA40 and `ftCommonRunCheckInterruptDash`
/// @ 0x8013EF2C.
///
/// The dash-to-run transition is a **one-frame window**: the original tests
/// `dash_to_run <= anim_frame < dash_to_run + anim_speed`, so holding forward
/// through exactly that frame runs and missing it does not. Everything else
/// about the dash's own ending needs its animation length, which is not
/// extracted, so a dash currently persists until interrupted.
fn update_dash(f: &mut Fighter) {
    // `ftCommonDashProcUpdate` runs before the interrupt chain, and a dash
    // that reaches the end of its animation does not just stop: it keeps
    // three quarters of its speed into the Wait, so the fighter coasts.
    if f.status.animation_ended() {
        f.physics.vel_ground.x *= DASH_END_VEL_MUL;
        return anim_end_set_wait(f);
    }
    // `ftCommonDashProcInterrupt`.
    let frame = f.status.anim_frame;
    if f.motion_script.flags[1] != 0 && frame <= 5.0 {
        if check_special_n(f) || crate::grab::check_catch_common(f) || check_fsmash_dash(f) {
            return;
        }
        if frame <= 3.0 && crate::reaction::check_escape_dash(f) {
            return;
        }
        if check_guard_on(f) {
            return;
        }
    } else if frame <= 20.0 {
        if check_special_n(f) || crate::grab::check_catch_dash_run(f) || check_attack_dash(f) {
            return;
        }
        if (f.stick.x as f32) * f.facing.sign() < 0.0 && check_dash(f) {
            return;
        }
        // `20.0F - anim_frame` into the `s32` parameter: truncated.
        if check_guard_on_dash_run(f, (20.0 - frame) as i32) {
            return;
        }
    } else if crate::grab::check_catch_common(f) || check_dash(f) || check_guard_on(f) {
        return;
    }
    if check_appeal(f) || check_kneebend_run(f) {
        return;
    }
    // `ftCommonRunCheckInterruptDash`: the one-frame dash-to-run window.
    let to_run = f.attributes.dash_to_run;
    let speed = f.status.timing.anim_speed;
    if f.status.anim_frame >= to_run
        && f.status.anim_frame < to_run + speed
        && f.stick.forward(f.facing) >= RUN_STICK_MIN
    {
        set_run(f);
    }
}

/// `ftCommonAttackS4CheckInterruptDash`: a forward smash out of a dash's
/// first frames needs only the stick held forward, not a fresh tap. A held
/// item takes it first, as in the turn form, except that the throw is
/// always `LightThrowF4` and the facing is left alone (no
/// `ftParamSetStickLR`; the stick already points forward here).
fn check_fsmash_dash(f: &mut Fighter) -> bool {
    if (f.stick.x as f32) * f.facing.sign() < ATTACKS4_STICK_RANGE_MIN as f32
        || !f.button_tap().contains(N64Buttons::A)
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f)
        || f.items
            .held
            .is_some_and(|i| i.ty == crate::item::ItemType::Shoot && f.items.held_multi == 0)
    {
        crate::item_throw::set_item_throw(f, Status::LightThrowF4);
        return true;
    }
    if f.items.held.is_some_and(|i| {
        matches!(
            i.ty,
            crate::item::ItemType::Swing | crate::item::ItemType::Shoot
        )
    }) && crate::item_use::check(f, 2, false)
    {
        return true;
    }
    set_fsmash(f);
    true
}

/// `ftCommonTurnProcUpdate` @ 0x8013E690, then the status's interrupt.
///
/// Motion flag 1 is the pivot: the facing flips there (the world velocity
/// stays, since the original negates the facing-relative one with it), and
/// that frame alone may dash out of the turn and replays the A and B taps
/// buffered before it.
fn update_turn(f: &mut Fighter) {
    if f.motion_script.flags[1] != 0 {
        f.motion_script.flags[1] = 0;
        f.status.turn.is_allow_turn_direction = true;
        f.status.turn.is_disable_sa_interrupts = true;
        f.facing = f.facing.flipped();
    }
    if f.status.animation_ended() {
        return anim_end_set_wait(f);
    }
    turn_interrupt(f);
}

/// `ftCommonTurnProcInterrupt`.
fn turn_interrupt(f: &mut Fighter) {
    let t = f.status.turn;
    if t.is_allow_turn_direction {
        f.tap_carry.0 |= t.button_mask;
    }
    if t.is_disable_sa_interrupts
        && (check_special_n(f) || check_special_hi(f) || check_special_lw(f))
    {
        return;
    }
    if crate::grab::check_catch_common(f) {
        return;
    }
    if f.status.turn.attacks4_buffer < 256 {
        f.status.turn.attacks4_buffer += 1;
    }
    let fsmash = if f.status.turn.attacks4_buffer < 6 {
        check_fsmash_turn(f)
    } else {
        check_fsmash(f)
    };
    if fsmash {
        return;
    }
    if f.status.turn.is_disable_sa_interrupts
        && (check_usmash(f)
            || check_dsmash(f)
            || check_ftilt(f)
            || check_utilt(f)
            || check_dtilt(f)
            || check_attack1(f))
    {
        return;
    }
    if check_guard_on(f) || check_appeal(f) || check_kneebend(f) {
        return;
    }
    check_dash_turn(f);
    let t = f.status.turn;
    if t.is_allow_turn_direction
        && t.lr_dash != 0
        && i32::from(f.stick.x) * t.lr_turn >= DASH_STICK_MIN
    {
        // `ftCommonDashSetStatus(fighter_gobj, 0)`: the chain goes on.
        set_dash_flag(f, 0);
    }
    let tap = f.button_tap();
    let mut mask = f.status.turn.button_mask;
    if tap.contains(N64Buttons::A) {
        mask |= N64Buttons::A;
    }
    if tap.contains(N64Buttons::B) {
        mask |= N64Buttons::B;
    }
    f.status.turn.button_mask = mask;
    f.status.turn.is_allow_turn_direction = false;
}

/// `ftCommonDashCheckTurn` @ 0x8013EDFC: a dash input the way the turn
/// faces, remembered for the pivot.
fn check_dash_turn(f: &mut Fighter) -> bool {
    let t = &mut f.status.turn;
    if i32::from(f.stick.x) * t.lr_turn >= DASH_STICK_MIN && f.stick.tap_x < DASH_BUFFER_TICS_MAX {
        t.lr_dash = t.lr_turn;
        t.attacks4_buffer = 0;
        return true;
    }
    false
}

/// `ftCommonAttackS4CheckInterruptTurn` @ 0x8015030C: within a dash input's
/// first frames of a turn, a forward smash the way the turn faces needs only
/// the A tap. `status_vars.common.attack4.lr` is the turn's `lr_turn`.
fn check_fsmash_turn(f: &mut Fighter) -> bool {
    if i32::from(f.stick.x) * f.status.turn.lr_turn < ATTACKS4_STICK_RANGE_MIN
        || !f.button_tap().contains(N64Buttons::A)
    {
        return false;
    }
    if crate::item_throw::check_item_type_throw(f)
        || f.items
            .held
            .is_some_and(|i| i.ty == crate::item::ItemType::Shoot && f.items.held_multi == 0)
    {
        let s = if f.stick.x as f32 * f.facing.sign() >= 0.0 {
            Status::LightThrowF4
        } else {
            Status::LightThrowB4
        };
        crate::item_throw::set_item_throw(f, s);
        return true;
    }
    set_stick_lr(f);
    if f.items.held.is_some_and(|i| {
        matches!(
            i.ty,
            crate::item::ItemType::Swing | crate::item::ItemType::Shoot
        )
    }) && crate::item_use::check(f, 2, false)
    {
        return true;
    }
    set_fsmash(f);
    true
}

/// `ftParamSetStickLR`: face the way the stick points; a centred stick
/// faces right (`stick_range.x >= 0`).
fn set_stick_lr(f: &mut Fighter) {
    let facing = if f.stick.x >= 0 {
        Facing::Right
    } else {
        Facing::Left
    };
    set_lr(f, facing);
}

/// An original `lr` write that leaves `vel_ground` alone
/// (`ftParamSetStickLR`, and the turns that flip `lr` alone): the original's
/// facing-relative `vel_ground` then points the other way in the world, so
/// the port's world one turns with the fighter. A turn that negates
/// `vel_ground` too (`ftCommonTurnProcUpdate`) keeps the world velocity and
/// flips `facing` alone.
pub(crate) fn set_lr(f: &mut Fighter, facing: Facing) {
    if facing != f.facing {
        f.physics.vel_ground.x = -f.physics.vel_ground.x;
    }
    f.facing = facing;
}

/// `ftCommonAppealCheckInterruptCommon` @ 0x8014E764: L taunts.
pub fn check_appeal(f: &mut Fighter) -> bool {
    if f.button_tap().contains(N64Buttons::L) {
        set_appeal(f);
        return true;
    }
    false
}

/// `ftCommonAppealSetStatus` @ 0x8014E6E0: a Kirby holding a copy drops it.
pub fn set_appeal(f: &mut Fighter) {
    if crate::kirby::is_kirby(f.kind)
        && f.kirby.copy_id != crate::fighter::FighterKind::Kirby
        && !f.kirby.is_ignore_losecopy
    {
        crate::kirby::lose_copy(f);
    }
    let t = match crate::motion::anim_length(f.kind, Status::Appeal.into()) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    set_status(f, Status::Appeal, 0.0, t);
    f.motion_script.flags[1] = 0;
}

/// The common statuses whose `proc_physics` is
/// `ftPhysicsApplyGroundFrictionOrTransN` (`dFTCommonActionStatusDescs`).
pub fn uses_ground_friction_or_transn(s: AnyStatus) -> bool {
    matches!(
        s,
        AnyStatus::Common(
            Status::SwordSwing4
                | Status::BatSwing4
                | Status::HarisenSwing4
                | Status::StarRodSwing4
                | Status::ThrowF
                | Status::ThrowB
                | Status::AttackS3Hi
                | Status::AttackS3HiS
                | Status::AttackS3
                | Status::AttackS3LwS
                | Status::AttackS3Lw
                | Status::AttackHi3
                | Status::AttackLw3
                | Status::AttackS4Hi
                | Status::AttackS4HiS
                | Status::AttackS4
                | Status::AttackS4LwS
                | Status::AttackS4Lw
                | Status::AttackHi4
        )
    )
}

/// A character status whose table gives it a generic aerial `proc_physics`
/// other than the default step (drift with the fast-fall input).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirVel {
    /// `ftPhysicsApplyAirVelFriction`
    Friction,
    /// `ftPhysicsApplyAirVelDrift`
    Drift,
}

/// The [`AirVel`] of the statuses no fighter module handles itself
/// (`ftdonkeystatus.h`, `ftmariostatus.h`, `ftluigistatus.h`,
/// `ftfoxstatus.h`).
pub fn generic_air_vel(s: AnyStatus) -> Option<AirVel> {
    match s {
        AnyStatus::Donkey(
            DonkeyStatus::SpecialAirNStart
            | DonkeyStatus::SpecialAirNLoop
            | DonkeyStatus::SpecialAirNEnd
            | DonkeyStatus::SpecialAirNFull,
        ) => Some(AirVel::Friction),
        // `ftCommonItemThrowProcPhysics` (`ftcommonitemthrow.c:121`) in
        // the air: drift without the fast-fall input. Donkey's heavy throws
        // keep their status off an edge (`mpCommonUpdateFighterKinetics`).
        AnyStatus::Donkey(DonkeyStatus::ThrowAirFF)
        | AnyStatus::Donkey(
            DonkeyStatus::HeavyThrowF
            | DonkeyStatus::HeavyThrowB
            | DonkeyStatus::HeavyThrowF4
            | DonkeyStatus::HeavyThrowB4,
        )
        | AnyStatus::Mario(MarioStatus::SpecialAirN)
        | AnyStatus::Fox(FoxStatus::SpecialAirN) => Some(AirVel::Drift),
        // `ftcommonstatus.h`: the aerials and the air item throws drift
        // without the fast-fall input; the shield-break flight has
        // friction only.
        AnyStatus::Common(
            Status::AttackAirN
            | Status::AttackAirF
            | Status::AttackAirB
            | Status::AttackAirHi
            | Status::AttackAirLw
            | Status::LightThrowAirF
            | Status::LightThrowAirB
            | Status::LightThrowAirHi
            | Status::LightThrowAirLw
            | Status::LightThrowAirF4
            | Status::LightThrowAirB4
            | Status::LightThrowAirHi4
            | Status::LightThrowAirLw4,
        ) => Some(AirVel::Drift),
        AnyStatus::Common(Status::ShieldBreakFly | Status::ShieldBreakFall) => {
            Some(AirVel::Friction)
        }
        _ => None,
    }
}

/// `ftAnimEndSetWait`, or any `mpCommonSetFighterWaitOrFall` grounded
/// Wait, from a `proc_update`: Wait's own interrupt
/// (`ftCommonWaitProcInterrupt`) then runs in the same frame, since
/// `ftMainProcUpdateInterrupt` reads `proc_interrupt` after `proc_update`.
pub(crate) fn anim_end_set_wait(f: &mut Fighter) {
    set_wait(f);
    if f.status.status == Status::Wait {
        ground_interrupt(f);
    }
}

/// `ftAnimEndSetFall`: Fall from `proc_update`, then
/// `ftCommonFallProcInterrupt` on the same frame (`proc_interrupt` is read
/// after `proc_update`; RE-468). A Hammer's fall keeps its own.
pub(crate) fn anim_end_set_fall(f: &mut Fighter) {
    set_fall(f);
    if matches!(
        f.status.status,
        AnyStatus::Common(Status::Fall | Status::FallAerial)
    ) {
        crate::reaction::air_interrupt(f);
    }
}

/// `ftAnimEndCheckSetStatus(..., mpCommonSetFighterWaitOrFall)`: the
/// status that follows runs its interrupt on the same frame.
pub(crate) fn anim_end_set_wait_or_fall(f: &mut Fighter) {
    if f.is_grounded() {
        anim_end_set_wait(f);
    } else {
        anim_end_set_fall(f);
    }
}

/// `ftCommonWalkProcInterrupt` @ 0x8013E390.
///
/// Switching between walk speeds keeps the animation *phase*, not the frame:
/// the new frame is `(frame / old_length) * new_length`. Resetting to zero
/// would make the legs stutter every time the stick moved a little.
fn update_walk(f: &mut Fighter) {
    if walk_interrupt(f) {
        return;
    }
    // Only ever called while already in one of the (common-table) walk
    // statuses, so this always matches.
    let AnyStatus::Common(current) = f.status.status else {
        return;
    };
    let want = walk_status_for(f.input.stick_x);
    if want != current {
        let old = walk_anim_length(&f.attributes, current);
        let new = walk_anim_length(&f.attributes, want);
        let phase = if old > 0.0 {
            (f.status.anim_frame / old) * new
        } else {
            0.0
        };
        // The original casts to `s32` and back, so the phase truncates.
        set_walk(f, phase as i32 as f32);
    }
}

/// The physics for the current status — the `proc_physics` callback.
///
/// Each grounded status drives `vel_ground.x` differently, and this is where
/// the difference lives: a walk is *set* from the stick, a dash decelerates,
/// a run holds, and everything else is plain friction.
pub fn apply_status_physics(
    p: &mut PhysicsState,
    attr: &PhysicsAttributes,
    status: Status,
    anim_frame: f32,
    stick_x: i8,
    material_friction: f32,
    lr: f32,
) {
    match status {
        // `ftCommonWalkProcPhysics` @ 0x8013E548.
        Status::WalkSlow | Status::WalkMiddle | Status::WalkFast | Status::HammerWalk => {
            set_ground_vel_abs_stick(p, stick_x, attr.walk_speed_mul, attr.traction);
        }
        // `ftCommonDashProcPhysics` @ 0x8013EC58: no friction for the first
        // seven frames, which is what makes the initial dash burst hold.
        Status::Dash => {
            if anim_frame >= DASH_DECELERATE_BEGIN {
                physics::apply_ground_friction(p, attr.dash_decel, lr);
            }
        }
        // A run holds its speed; nothing decelerates it.
        Status::Run => {}
        // `ftCommonRunBrakeProcPhysics` @ 0x8013F014: 1.25x traction.
        Status::RunBrake => {
            physics::apply_ground_friction(p, attr.traction * 1.25, lr);
        }
        _ => {
            physics::apply_ground_friction(p, attr.traction * material_friction, lr);
        }
    }
}

/// `ftPhysicsSetGroundVelAbsStickRange` @ 0x800D8A40.
///
/// Walk speed is *assigned*, not accumulated: the target is
/// `|stick_x| * walk_speed_mul`, and the fighter snaps up to it instantly but
/// only decelerates down to it. Pushing the stick further speeds you up on
/// the same frame; easing off slows you down over several.
pub fn set_ground_vel_abs_stick(p: &mut PhysicsState, stick_x: i8, vel: f32, friction: f32) {
    let target = (stick_x as f32).abs() * vel;
    if p.vel_ground.x < target {
        p.vel_ground.x = target;
    } else {
        p.vel_ground.x -= friction;
        if p.vel_ground.x < target {
            p.vel_ground.x = target;
        }
    }
}

/// `FTFOX_BLASTER_HOLD_JOINT` and `FTFOX_BLASTER_SPAWN_OFF_X`.
pub const FOX_BLASTER_HOLD_JOINT: u8 = 17;
pub const FOX_BLASTER_SPAWN_OFF_X: f32 = 60.0;

/// `ftFoxSpecialNProcUpdate`: joint 17 plus 60 along its x axis
/// (`gmCollisionGetFighterPartsWorldPosition`), as this frame's
/// `ftMainPlayAnimEventsAll` posed it and before `ftMainProcPhysicsMap`
/// moves the fighter (RE-473).
pub const FOX_BLASTER_POSE: crate::spawn_pose::SpawnPose = crate::spawn_pose::SpawnPose::update(
    FOX_BLASTER_HOLD_JOINT,
    ssb_engine::math::Vec3::new(FOX_BLASTER_SPAWN_OFF_X, 0.0, 0.0),
);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fighter::FighterKind;

    /// `ftFoxSpecialNProcUpdate`: the Blaster leaves joint 17 plus 60 along
    /// the joint's own x axis, not the root's (RE-473: the opening's shot at
    /// (346.67, 2058.01, -25.81) from Fox at (437.81, 1744.13)).
    #[test]
    fn the_blaster_leaves_joint_17_plus_60_along_its_axis() {
        use crate::fighter::JointTransform;
        use ssb_engine::math::Vec3;
        let mut f = Fighter::new(FighterKind::Fox, 0, 0);
        set_wait(&mut f);
        set_any_status(
            &mut f,
            AnyStatus::Fox(FoxStatus::SpecialN),
            0.0,
            StatusTiming::unknown(),
        );
        for _ in 0..40 {
            update(&mut f);
            if crate::spawn_pose::update_pending(&f) {
                break;
            }
        }
        assert!(crate::spawn_pose::update_pending(&f));
        let hand = JointTransform {
            axes: [
                Vec3::new(0.0, 0.6, 0.8),
                Vec3::new(1.0, 0.0, 0.0),
                Vec3::new(0.0, 0.8, -0.6),
            ],
            origin: Vec3::new(400.0, 2000.0, -40.0),
        };
        f.joint_transforms[usize::from(FOX_BLASTER_HOLD_JOINT)] = Some(hand);
        crate::spawn_pose::place_update(&mut f);
        assert_eq!(
            f.weapon_spawn.unwrap().position,
            Vec3::new(400.0, 2036.0, 8.0)
        );
    }

    fn mario() -> Fighter {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = Situation::Ground;
        f.status.status = Status::Wait.into();
        f
    }

    fn airborne_mario() -> Fighter {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = Situation::Air;
        f.status.status = Status::Fall.into();
        f
    }

    #[test]
    fn holding_down_while_falling_triggers_fast_fall_once() {
        let mut f = airborne_mario();
        f.physics.vel_air.y = -1.0; // already falling
        hold(&mut f, 0, -80);
        check_set_fast_fall(&mut f);
        assert!(f.physics.is_fastfall);

        // A one-shot latch: it does not re-trigger or reset itself just by
        // holding the stick again.
        f.physics.is_fastfall = false;
        check_set_fast_fall(&mut f);
        // tap_y was pinned to STICKBUFFER_MAX on the first trigger, so the
        // buffer-window gate now fails even though the stick is still down.
        assert!(!f.physics.is_fastfall);
    }

    #[test]
    fn fast_fall_does_not_trigger_while_rising() {
        let mut f = airborne_mario();
        f.physics.vel_air.y = 5.0; // still going up
        hold(&mut f, 0, -80);
        check_set_fast_fall(&mut f);
        assert!(!f.physics.is_fastfall);
    }

    #[test]
    fn fast_fall_does_not_trigger_on_a_shallow_push() {
        let mut f = airborne_mario();
        f.physics.vel_air.y = -1.0;
        hold(&mut f, 0, -30); // short of FASTFALL_STICK_RANGE_MIN (-53)
        check_set_fast_fall(&mut f);
        assert!(!f.physics.is_fastfall);
    }

    /// Holds the stick at `(x, y)` for one frame.
    fn hold(f: &mut Fighter, x: i8, y: i8) {
        f.input.stick_x = x;
        f.input.stick_y = y;
        f.stick.step(x, y, false, false);
    }

    /// Holds the stick at `(x, y)` long enough for `tap_x`/`tap_y` to age
    /// past a smash's tap window — a slow push rather than a fresh flick, so
    /// a tilt check fires instead of a smash one for the same deflection.
    fn hold_stale(f: &mut Fighter, x: i8, y: i8) {
        for _ in 0..5 {
            hold(f, x, y);
        }
    }

    #[test]
    fn status_ordinals_match_the_original_enum() {
        assert_eq!(Status::Wait as u16, 10);
        assert_eq!(Status::Dash as u16, 15);
        assert_eq!(Status::KneeBend as u16, 20);
        assert_eq!(Status::Fall as u16, 26);
        assert_eq!(Status::Pass as u16, 33);
        assert_eq!(Status::Attack11 as u16, 190);

        // Spot-check the full common table added for the Damage/Guard/Cliff/
        // Catch/base-moveset batch, one per section, against
        // `ftcommonstatus.h`'s own numbering comments.
        assert_eq!(Status::DeadDown as u16, 0);
        assert_eq!(Status::RebirthWait as u16, 9);
        assert_eq!(Status::DamageHi1 as u16, 37);
        assert_eq!(Status::DamageFlyRoll as u16, 55);
        assert_eq!(Status::DamageFall as u16, 57);
        assert_eq!(Status::CliffCatch as u16, 84);
        assert_eq!(Status::HeavyThrowB4 as u16, 125);
        assert_eq!(Status::GuardOn as u16, 152);
        assert_eq!(Status::Catch as u16, 166);
        assert_eq!(Status::Appeal as u16, 189);
        assert_eq!(Status::LandingAirNull as u16, 219);
    }

    #[test]
    fn the_tap_counter_restarts_on_crossing_the_deadzone_not_the_threshold() {
        // The whole tap-vs-tilt distinction. A flick from neutral straight to
        // full crosses 20 and 56 on the same frame, so the counter reads 1.
        let mut s = StickState::new();
        s.step(80, 0, false, false);
        assert_eq!(s.tap_x, 1);

        // Rolling out slowly crosses 20 first. By the time 56 is reached the
        // counter is past the dash window, so this is a walk and not a dash.
        let mut slow = StickState::new();
        for x in [10, 25, 35, 45, 60] {
            slow.step(x, 0, false, false);
        }
        assert!(slow.tap_x >= DASH_BUFFER_TICS_MAX);
        assert_eq!(slow.tap_x, 4);
    }

    #[test]
    fn a_centred_stick_pins_the_counter_out_of_every_window() {
        let mut s = StickState::new();
        s.step(80, 0, false, false);
        s.step(0, 0, false, false);
        assert_eq!(s.tap_x, STICKBUFFER_MAX);
        assert!(s.tap_x >= DASH_BUFFER_TICS_MAX);
    }

    #[test]
    fn crossing_straight_through_the_deadzone_restarts_the_count() {
        // +30 to -30 is a new crossing, not a continuation: the test is on
        // each side separately, not on magnitude.
        let mut s = StickState::new();
        s.step(30, 0, false, false);
        s.step(30, 0, false, false);
        assert_eq!(s.tap_x, 2);
        s.step(-30, 0, false, false);
        assert_eq!(s.tap_x, 1);
    }

    #[test]
    fn a_flick_dashes_and_a_roll_walks() {
        let mut f = mario();
        hold(&mut f, 80, 0);
        assert!(check_dash(&mut f));
        assert_eq!(f.status.status, Status::Dash);
        assert_eq!(f.physics.vel_ground.x, f.attributes.dash_speed);

        let mut g = mario();
        for x in [10, 25, 35, 45, 60] {
            hold(&mut g, x, 0);
        }
        assert!(!check_dash(&mut g));
        assert!(check_walk(&mut g));
        assert!(g.status.status.is_walk());
    }

    #[test]
    fn walk_speed_follows_how_far_the_stick_is_pushed() {
        assert_eq!(walk_status_for(10), Status::WalkSlow);
        assert_eq!(walk_status_for(26), Status::WalkMiddle);
        assert_eq!(walk_status_for(61), Status::WalkMiddle);
        assert_eq!(walk_status_for(62), Status::WalkFast);
        // Symmetric: the magnitude is what matters, not the direction.
        assert_eq!(walk_status_for(-62), Status::WalkFast);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn switching_walk_speed_keeps_the_animation_in_phase() {
        // Mario's medium walk is 60 frames and his fast walk 40. Halfway
        // through the medium one is frame 30; the same phase in the fast one
        // is 20.
        let mut f = mario();
        hold(&mut f, 30, 0);
        set_walk(&mut f, 0.0);
        assert_eq!(f.status.status, Status::WalkMiddle);
        f.status.set_time(30.0);

        // Hold the tilt long enough for the tap window to lapse, or pushing
        // to full stick would be a dash — see the test below.
        for _ in 0..4 {
            hold(&mut f, 30, 0);
        }
        hold(&mut f, 80, 0);
        update_walk(&mut f);
        assert_eq!(f.status.status, Status::WalkFast);
        // `ftCommonWalkSetStatusParam` then plays a frame: 20 + 1 (the N64
        // goes WalkMiddle frame 3 to WalkFast frame 3 in RE-466's trace).
        assert_eq!(f.status.anim_frame, 21.0);
    }

    #[test]
    fn pushing_from_a_tilt_to_full_stick_dashes_if_it_is_quick_enough() {
        // The tap window runs from the deadzone crossing, so a tilt that
        // becomes a full push within three frames is still a dash. This is
        // real behaviour and not a quirk of the port: the counter never saw
        // the stick return to neutral.
        let mut quick = mario();
        hold(&mut quick, 30, 0);
        hold(&mut quick, 80, 0);
        assert_eq!(quick.stick.tap_x, 2);
        assert!(ground_interrupt(&mut quick));
        assert_eq!(quick.status.status, Status::Dash);

        // Dwell on the tilt and the same push walks instead.
        let mut slow = mario();
        for _ in 0..4 {
            hold(&mut slow, 30, 0);
        }
        hold(&mut slow, 80, 0);
        assert!(ground_interrupt(&mut slow));
        assert_eq!(slow.status.status, Status::WalkFast);
    }

    #[test]
    fn a_dash_behind_you_turns_instead() {
        let mut f = mario();
        f.facing = Facing::Right;
        hold(&mut f, -80, 0);
        assert!(check_dash(&mut f));
        assert_eq!(f.status.status, Status::Turn);
        // The flip is not immediate — that is what makes a pivot visible.
        assert_eq!(f.facing, Facing::Right);
        // `ftCommonTurnSetStatusInvertLR`: turning left, dashing left at the
        // pivot.
        assert_eq!(f.status.turn.lr_turn, -1);
        assert_eq!(f.status.turn.lr_dash, -1);
    }

    #[test]
    fn a_turn_flips_the_facing_at_its_pivot_and_keeps_the_world_velocity() {
        // `ftCommonTurnProcUpdate` negates the facing and the facing-relative
        // velocity together, so the fighter keeps sliding the same way.
        let mut f = mario();
        f.facing = Facing::Right;
        f.physics.vel_ground.x = 20.0;
        hold(&mut f, -80, 0);
        set_turn(&mut f);
        hold(&mut f, 0, 0);

        update_turn(&mut f);
        assert_eq!(f.facing, Facing::Right, "no flip before motion flag 1");
        f.motion_script.flags[1] = 1;
        update_turn(&mut f);
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(f.physics.vel_ground.x, 20.0);
    }

    #[test]
    fn turning_out_of_a_walk_costs_a_frame_that_turning_from_a_stand_does_not() {
        // The walk chain has no Turn in it, so a walking fighter goes to Wait
        // first and turns on the frame after. From a stand it is immediate.
        let mut walking = mario();
        for _ in 0..4 {
            hold(&mut walking, 60, 0);
        }
        set_walk(&mut walking, 0.0);
        assert!(walking.status.status.is_walk());

        // A gentle reversal, below the dash threshold — a hard flick the other
        // way is a backward dash input and turns immediately either way.
        hold(&mut walking, -30, 0);
        update_walk(&mut walking);
        assert_eq!(walking.status.status, Status::Wait, "walk turns via Wait");

        // The same input from a stand turns on the spot.
        let mut standing = mario();
        for _ in 0..4 {
            hold(&mut standing, -30, 0);
        }
        assert!(ground_interrupt(&mut standing));
        assert_eq!(standing.status.status, Status::Turn);

        // And Wait's own chain turns on the very next frame, so the walk has
        // cost exactly one frame rather than losing the input.
        hold(&mut walking, -30, 0);
        assert!(ground_interrupt(&mut walking));
        assert_eq!(walking.status.status, Status::Turn);
    }

    #[test]
    fn a_dash_out_of_a_turn_waits_for_the_pivot() {
        // RE-466: a dash input behind the fighter turns, and the turn dashes
        // only on its pivot frame (`is_allow_turn_direction`), not as soon as
        // the stick points forward again.
        let mut f = mario();
        f.facing = Facing::Right;
        hold(&mut f, -80, 0);
        assert!(check_dash(&mut f));
        assert_eq!(f.status.status, Status::Turn);

        hold(&mut f, -80, 0);
        update_turn(&mut f);
        assert_eq!(f.status.status, Status::Turn, "no dash before the pivot");

        hold(&mut f, -80, 0);
        f.motion_script.flags[1] = 1;
        update_turn(&mut f);
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(f.status.status, Status::Dash);
        assert_eq!(f.physics.vel_ground.x, -f.attributes.dash_speed);
        // Out of a turn the dash's first frames are not open to a smash.
        assert_eq!(f.motion_script.flags[1], 0);
    }

    #[test]
    fn run_velocity_follows_facing() {
        let mut f = mario();
        f.facing = Facing::Left;
        set_run(&mut f);
        assert_eq!(f.physics.vel_ground.x, -f.attributes.run_speed);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_jumpsquat_lasts_the_characters_own_frames() {
        // Mario's is 3, Link's 7 — real extracted values, not a shared number.
        let mut f = mario();
        hold(&mut f, 0, 80);
        assert!(check_kneebend(&mut f));
        assert_eq!(f.status.status, Status::KneeBend);
        assert_eq!(f.status.timing.anim_length, Some(3.0));

        for _ in 0..2 {
            update(&mut f);
            assert_eq!(f.status.status, Status::KneeBend);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::JumpF);
        assert!(f.physics.vel_air.y > 0.0);
        assert_eq!(f.situation, Situation::Air);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn releasing_the_jump_button_early_short_hops() {
        let mut f = mario();
        f.stick.step(0, 0, true, false); // button tap
        assert!(check_kneebend(&mut f));
        assert_eq!(f.status.jump_input, JumpInput::Button);

        f.stick.step(0, 0, false, true); // released on frame 1
        update(&mut f);
        assert!(f.status.is_shorthop);

        let mut g = mario();
        g.stick.step(0, 0, true, false);
        check_kneebend(&mut g);
        for _ in 0..3 {
            g.stick.step(0, 0, false, false); // held throughout
            update(&mut g);
        }
        assert!(!g.status.is_shorthop);
        assert!(
            g.physics.vel_air.y > 0.0,
            "a full hop should still leave the ground"
        );
    }

    #[test]
    fn a_short_hop_goes_lower_than_a_full_hop() {
        let (_, short) = jump_force_button(0, true);
        let (_, long) = jump_force_button(0, false);
        assert!(short < long);
        assert_eq!(
            short,
            KNEEBEND_BUTTON_SHORT_FORCE + KNEEBEND_BUTTON_SHORT_MIN
        );
        // The long jump's raw sum exceeds the clamp, so it lands on it.
        assert_eq!(long, KNEEBEND_BUTTON_HEIGHT_CLAMP);
    }

    #[test]
    fn a_sideways_button_jump_trades_height_for_distance() {
        let (_, straight) = jump_force_button(0, true);
        let (x, angled) = jump_force_button(80, true);
        assert!(angled < straight);
        assert_eq!(x, 80.0);
        // Never below the per-length floor, however far sideways.
        assert!(angled >= KNEEBEND_BUTTON_SHORT_MIN);
    }

    /// `ftCommonJumpGetJumpForceButton` hands its force back through
    /// `s32 *`: an angled hop's height is truncated before
    /// `jump_height_mul` scales it (RE-524; Mario's N64 JumpB at stick -30
    /// leaves at 54.40, not 54.64).
    #[test]
    fn a_button_jumps_force_is_whole() {
        for stick in [-80i8, -30, -11, 0, 25, 47, 80] {
            for short in [false, true] {
                let (x, y) = jump_force_button(stick, short);
                assert_eq!(x, f32::from(stick));
                assert_eq!(y, y.trunc(), "stick {stick} short {short}");
            }
        }
        // 9 * sqrt(1 - (30/80)^2) + 36 = 44.34..., stored as 44.
        assert_eq!(jump_force_button(-30, true).1, 44.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_dash_becomes_a_run_only_in_its_one_frame_window() {
        let mut f = mario();
        hold(&mut f, 80, 0);
        set_dash(&mut f);
        assert_eq!(f.attributes.dash_to_run, 14.0);

        // Hold forward through the window.
        for _ in 0..14 {
            hold(&mut f, 80, 0);
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Run);
        assert_eq!(f.physics.vel_ground.x, f.attributes.run_speed);
    }

    #[test]
    fn a_dash_that_misses_the_window_stays_a_dash() {
        let mut f = mario();
        hold(&mut f, 80, 0);
        set_dash(&mut f);
        // Ease off before the window so the run check fails on that frame.
        for _ in 0..14 {
            hold(&mut f, 20, 0);
            update(&mut f);
        }
        assert_ne!(f.status.status, Status::Run);
    }

    #[test]
    fn a_run_brakes_when_the_stick_comes_back() {
        let mut f = mario();
        set_run(&mut f);
        hold(&mut f, 10, 0);
        update(&mut f);
        assert_eq!(f.status.status, Status::RunBrake);
    }

    #[test]
    fn dropping_through_needs_a_passable_floor() {
        use crate::collision::flags;
        use crate::ground::Standing;
        use ssb_engine::math::Vec2;

        let solid = Standing {
            line: 1,
            flags: 0,
            normal: Vec2::new(0.0, 1.0),
        };
        let platform = Standing {
            line: 2,
            flags: flags::PASS,
            normal: Vec2::new(0.0, 1.0),
        };

        let mut f = mario();
        f.floor = Some(solid);
        hold(&mut f, 0, -80);
        assert!(
            !check_pass(&mut f),
            "solid ground cannot be dropped through"
        );

        let mut g = mario();
        g.floor = Some(platform);
        hold(&mut g, 0, -80);
        assert!(check_pass(&mut g));
        // `ftCommonPassSetStatusSquat`: a squat, then the drop after
        // `FTCOMMON_SQUAT_PASS_WAIT` frames of its interrupt.
        assert_eq!(g.status.status, Status::Squat);
        for _ in 0..SQUAT_PASS_WAIT {
            assert_eq!(g.status.status, Status::Squat);
            squat_interrupt(&mut g);
        }
        assert_eq!(g.status.status, Status::Pass);
        assert_eq!(g.ignore_line, Some(2));
        // Zeroed rather than carried over, so a drop-through starts from rest.
        assert_eq!(g.physics.vel_air.y, 0.0);
        assert_eq!(g.situation, Situation::Air);
    }

    #[test]
    fn holding_down_on_solid_ground_squats() {
        let mut f = mario();
        f.floor = None;
        hold(&mut f, 0, -80);
        assert!(ground_interrupt(&mut f));
        assert_eq!(f.status.status, Status::Squat);
    }

    #[test]
    fn jumpsquat_outranks_dash_on_the_same_frame() {
        // Both inputs satisfied at once. The chain's order decides, and
        // jumpsquat is ahead of dash in `ftCommonGroundCheckInterrupt`.
        let mut f = mario();
        hold(&mut f, 80, 80);
        assert!(ground_interrupt(&mut f));
        assert_eq!(f.status.status, Status::KneeBend);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_midair_jump_uses_full_height_however_far_the_stick_went() {
        let mut f = mario();
        f.situation = Situation::Air;
        set_status(&mut f, Status::Fall, 0.0, StatusTiming::unknown());

        // A barely-there flick up still gives a full double jump.
        hold(&mut f, 0, 55);
        assert!(check_jump_aerial(&mut f));
        assert_eq!(f.status.status, Status::JumpAerialF);
        assert_eq!(f.physics.jumps_used, 1);

        let attr = f.attributes;
        let expected = (STICK_MAX as f32 * attr.jump_height_mul + attr.jump_height_base)
            * attr.jumpaerial_height;
        assert_eq!(f.physics.vel_air.y, expected);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn ground_jump_consumes_one_of_marios_two_jumps() {
        let mut f = mario();
        hold(&mut f, 0, 80);
        assert!(check_kneebend(&mut f));
        update(&mut f);
        update(&mut f);
        update(&mut f);

        assert_eq!(f.status.status, Status::JumpF);
        assert_eq!(f.physics.jumps_used, 1);

        hold(&mut f, 0, 0);
        hold(&mut f, 0, 80);
        assert!(check_jump_aerial(&mut f));
        assert_eq!(f.physics.jumps_used, 2);
        assert!(!check_jump_aerial(&mut f));
    }

    #[test]
    fn a_fighter_out_of_jumps_cannot_double_jump() {
        let mut f = mario();
        f.situation = Situation::Air;
        f.physics.jumps_used = f.attributes.jumps_max;
        hold(&mut f, 0, 80);
        assert!(!check_jump_aerial(&mut f));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn falling_with_no_jumps_left_is_a_different_status() {
        let mut f = mario();
        f.situation = Situation::Air;
        set_fall(&mut f);
        assert_eq!(f.status.status, Status::Fall);

        f.physics.jumps_used = f.attributes.jumps_max;
        set_fall(&mut f);
        assert_eq!(f.status.status, Status::FallAerial);
    }

    #[test]
    fn a_fastfall_at_terminal_velocity_lands_heavy_and_at_half_speed() {
        let mut f = mario();
        f.situation = Situation::Air;
        f.physics.is_fastfall = true;
        f.physics.vel_air.y = -f.attributes.tvel_fast;
        set_landing(&mut f);
        assert_eq!(f.status.status, Status::LandingHeavy);
        assert_eq!(f.status.timing.anim_speed, 0.5);

        let mut g = mario();
        g.situation = Situation::Air;
        g.physics.vel_air.y = -1.0;
        set_landing(&mut g);
        assert_eq!(g.status.status, Status::LandingLight);
        assert_eq!(g.status.timing.anim_speed, 1.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn walking_snaps_up_to_speed_and_eases_down() {
        let attr = PhysicsAttributes::mario();
        let mut p = PhysicsState::default();

        // Full stick: the target is reached on the first frame.
        set_ground_vel_abs_stick(&mut p, 80, attr.walk_speed_mul, attr.traction);
        assert_eq!(p.vel_ground.x, 80.0 * attr.walk_speed_mul);

        // Easing to half stick decelerates by traction rather than snapping.
        let before = p.vel_ground.x;
        set_ground_vel_abs_stick(&mut p, 40, attr.walk_speed_mul, attr.traction);
        assert_eq!(p.vel_ground.x, before - attr.traction);
        assert!(p.vel_ground.x > 40.0 * attr.walk_speed_mul);
    }

    #[test]
    fn a_dash_does_not_decelerate_for_its_first_seven_frames() {
        let attr = PhysicsAttributes::mario();
        let mut p = PhysicsState::default();
        p.vel_ground.x = attr.dash_speed;

        apply_status_physics(&mut p, &attr, Status::Dash, 6.0, 80, 4.0, 1.0);
        assert_eq!(p.vel_ground.x, attr.dash_speed, "still in the burst");

        apply_status_physics(&mut p, &attr, Status::Dash, 7.0, 80, 4.0, 1.0);
        assert_eq!(p.vel_ground.x, attr.dash_speed - attr.dash_decel);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_run_holds_its_speed_but_a_brake_scrubs_it_faster_than_traction() {
        let attr = PhysicsAttributes::mario();
        let mut run = PhysicsState::default();
        run.vel_ground.x = attr.run_speed;
        apply_status_physics(&mut run, &attr, Status::Run, 5.0, 80, 4.0, 1.0);
        assert_eq!(run.vel_ground.x, attr.run_speed);

        let mut brake = PhysicsState::default();
        brake.vel_ground.x = attr.run_speed;
        apply_status_physics(&mut brake, &attr, Status::RunBrake, 5.0, 0, 4.0, 1.0);
        assert_eq!(brake.vel_ground.x, attr.run_speed - attr.traction * 1.25);
        assert!(brake.vel_ground.x < run.vel_ground.x);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_dash_that_is_not_converted_to_a_run_ends_on_its_own() {
        // Mario's dash animation is 23 frames. Without a forward hold there is
        // no run to convert into, so the dash has to end by itself.
        let mut f = mario();
        set_dash(&mut f);
        assert_eq!(f.status.timing.anim_length, Some(23.0));
        let entry_speed = f.physics.vel_ground.x;

        // Neutral stick, so neither the run conversion nor a re-dash fires.
        for _ in 0..23 {
            hold(&mut f, 0, 0);
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
        // It coasts out rather than stopping dead, but friction has been
        // eating it since frame 7, so only check the ratio at the transition.
        assert!(f.physics.vel_ground.x > 0.0);
        assert!(f.physics.vel_ground.x < entry_speed);
    }

    #[test]
    fn a_dash_ending_keeps_three_quarters_of_its_speed() {
        let mut f = mario();
        set_dash(&mut f);
        f.status.set_time(f.anim.dash);
        f.physics.vel_ground.x = 40.0;
        hold(&mut f, 0, 0);
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
        assert_eq!(f.physics.vel_ground.x, 40.0 * DASH_END_VEL_MUL);
    }

    #[test]
    fn a_turn_lasts_eleven_frames() {
        // Every character's turn is 12 frames long; `ftCommonTurnSetStatus`
        // plays its first at once, so the N64 shows Turn for 11 frames
        // (RE-466's How to Play trace).
        let mut f = mario();
        set_turn(&mut f);
        assert_eq!(f.status.timing.anim_length, Some(12.0));
        for _ in 0..10 {
            hold(&mut f, 0, 0);
            update(&mut f);
            assert_eq!(f.status.status, Status::Turn);
        }
        hold(&mut f, 0, 0);
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    fn a_heavy_landing_lasts_twice_as_long_as_a_light_one() {
        // Same 7-frame animation; the heavy variant plays it at half speed,
        // so a fastfall costs 14 frames of lag instead of 7.
        let light = {
            let mut f = mario();
            f.situation = Situation::Air;
            set_landing(&mut f);
            let mut n = 0;
            while f.status.status != Status::Wait && n < 100 {
                hold(&mut f, 0, 0);
                update(&mut f);
                n += 1;
            }
            n
        };
        let heavy = {
            let mut f = mario();
            f.situation = Situation::Air;
            f.physics.is_fastfall = true;
            f.physics.vel_air.y = -f.attributes.tvel_fast;
            set_landing(&mut f);
            assert_eq!(f.status.status, Status::LandingHeavy);
            let mut n = 0;
            while f.status.status != Status::Wait && n < 100 {
                hold(&mut f, 0, 0);
                update(&mut f);
                n += 1;
            }
            n
        };
        assert_eq!(light, 7);
        assert_eq!(heavy, 2 * light);
    }

    #[test]
    fn a_looping_animation_length_leaves_the_status_interrupt_only() {
        // Master Hand's ground animations loop, and the pack stores that as a
        // zero. A zero must not read as "ends immediately".
        let mut f = mario();
        f.anim.dash = 0.0;
        set_dash(&mut f);
        assert_eq!(f.status.timing.anim_length, None);
        f.status.set_time(10_000.0);
        assert!(!f.status.animation_ended());
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_status_change_ends_a_fast_fall_unless_the_setter_keeps_it() {
        // RE-468: `ftMainSetStatus` clears `is_fastfall`; the aerial jump
        // out of a fast-falling DamageFall rises.
        let mut f = airborne_mario();
        f.physics.is_fastfall = true;
        set_fall(&mut f);
        assert!(f.physics.is_fastfall, "ftCommonFallSetStatus keeps it");
        hold(&mut f, 0, 0);
        set_jump_aerial(&mut f);
        assert!(!f.physics.is_fastfall);
        assert!(f.physics.vel_air.y > 0.0);
    }

    #[test]
    fn a_forward_smash_from_wait_faces_the_stick() {
        // `ftParamSetStickLR` before `ftCommonAttackS4SetStatus` (RE-468).
        let mut f = mario();
        f.facing = Facing::Left;
        hold(&mut f, 80, 0);
        tap_a(&mut f);
        assert!(check_fsmash(&mut f));
        assert_eq!(f.facing, Facing::Right);
        assert_eq!(f.topn_lr, 1.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn turn_keeps_topn_yaw_past_its_pivot() {
        // `ftCommonTurnProcUpdate` flips `lr`, not TopN: the turn figatree
        // carries the model round (RE-468).
        let mut f = mario();
        f.facing = Facing::Right;
        set_turn(&mut f);
        assert_eq!(f.topn_lr, 1.0);
        for _ in 0..20 {
            if f.facing == Facing::Left {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(f.topn_lr, 1.0);
        assert_eq!(crate::item_throw::model_axes(&f)[2].x, 1.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_smash_voice_draws_the_shared_generator_once() {
        // `nFTMotionEventPlaySmashVoice`: `syUtilsRandIntRange(3)` (RE-468).
        let r = crate::sound::testing::Recorder::install();
        let mut f = mario();
        crate::rng::set_seed(1);
        set_usmash(&mut f);
        for _ in 0..30 {
            update(&mut f);
        }
        let mut expected = 1i32;
        expected = expected.wrapping_mul(214013).wrapping_add(2531011);
        assert_eq!(crate::rng::seed(), expected);
        // The voice is the drawn one of `attr->smash_sfx`, and the sound
        // calls make no other draw.
        let smash = crate::motion::combat_attrs(FighterKind::Mario)
            .unwrap()
            .smash_sfx;
        let pick = smash[((i32::from((expected >> 16) as u16) * 3) / 65536) as usize];
        let voices: alloc::vec::Vec<u16> = r
            .take()
            .into_iter()
            .filter_map(|c| match c {
                crate::sound::testing::Call::PlayFgm(id) if smash.contains(&id) => Some(id),
                _ => None,
            })
            .collect();
        assert_eq!(voices, [pick]);
    }

    /// Taps the N64 A button for one frame.
    fn tap_a(f: &mut Fighter) {
        f.prev_input = f.input;
        f.input.buttons = N64Buttons(N64Buttons::A);
    }

    #[test]
    fn tapping_a_from_wait_enters_the_jab() {
        let mut f = mario();
        assert!(!check_attack1(&mut f));
        assert_eq!(f.status.status, Status::Wait); // no tap fed in yet
        tap_a(&mut f);
        assert!(check_attack1(&mut f));
        assert_eq!(f.status.status, Status::Attack11);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_jab_uses_fox_script_length_and_five_angle_tilt() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        set_attack11(&mut f);
        // `FTFoxAnimJab1`'s figatree runs 18 frames.
        assert_eq!(f.status.timing.anim_length, Some(18.0));
        f.stick.x = 80;
        f.stick.y = 20;
        set_ftilt(&mut f);
        assert_eq!(f.status.status, Status::AttackS3HiS);
        assert_eq!(f.status.timing.anim_length, Some(27.0));
        set_fsmash(&mut f);
        assert_eq!(f.status.status, Status::AttackS4);
    }

    #[test]
    fn fire_fox_floor_contact_redirects_shallow_and_bounds_steep() {
        let normal = Vec2::new(0.0, 1.0);
        let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
        fox.situation = Situation::Air;
        fox.status.status = AnyStatus::Fox(FoxStatus::SpecialAirHi);
        fox.physics.vel_air.x = 100.0;
        fox.physics.vel_air.y = -10.0;
        assert!(fox_fire_fox_floor_contact(&mut fox, normal, 0.0));
        assert_eq!(fox.status.status, AnyStatus::Fox(FoxStatus::SpecialAirHi));
        assert!(fox.physics.vel_air.x > 100.0);
        assert_eq!(fox.physics.vel_air.y, 0.0);
        assert_eq!(fox.situation, Situation::Air);

        fox.map_contacts_prev.floor = true;
        fox.physics.vel_air.x = 100.0;
        fox.physics.vel_air.y = -10.0;
        assert!(fox_fire_fox_floor_contact(&mut fox, normal, 0.0));
        assert_eq!(fox.status.status, AnyStatus::Fox(FoxStatus::SpecialHiEnd));

        fox.status.status = AnyStatus::Fox(FoxStatus::SpecialAirHi);
        fox.situation = Situation::Air;
        fox.physics.vel_air.x = 10.0;
        fox.physics.vel_air.y = -100.0;
        assert!(fox_fire_fox_floor_contact(&mut fox, normal, 0.0));
        assert_eq!(
            fox.status.status,
            AnyStatus::Fox(FoxStatus::SpecialAirHiBound)
        );
        assert_eq!(fox.situation, Situation::Air);
    }

    /// `ftFoxSpecialAirHiBoundSetStatus` runs no `mpCommonSetFighterGround`:
    /// the floor collision only places Fox on the floor
    /// (`mpProcessSetLandingFloor`), so he stays airborne with his velocity
    /// and his spent jumps (`ftfoxspecialhi.c:218`, `:459`).
    #[test]
    fn fire_fox_bound_keeps_the_air_and_its_velocity() {
        let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
        fox.situation = Situation::Air;
        fox.status.status = AnyStatus::Fox(FoxStatus::SpecialAirHi);
        fox.map_contacts_prev.floor = true;
        fox.physics.jumps_used = fox.attributes.jumps_max;
        fox.physics.vel_air = Vec3::new(-20.0, -100.0, 0.0);
        fox.pos.y = 3.0;
        fox.motion_script.flags[1] = 1;
        assert!(fox_fire_fox_floor_contact(
            &mut fox,
            Vec2::new(0.0, 1.0),
            0.0
        ));
        assert_eq!(
            fox.status.status,
            AnyStatus::Fox(FoxStatus::SpecialAirHiBound)
        );
        assert_eq!(fox.situation, Situation::Air);
        assert_eq!(fox.physics.vel_air, Vec3::new(-20.0, -100.0, 0.0));
        // Not reset by a landing; the bound's script adds one more at frame
        // 0 (`nFTMotionEventSetAirJumpAdd`, `ftmain.c:400`).
        assert!(fox.physics.jumps_used >= fox.attributes.jumps_max);
        assert_eq!(fox.pos.y, 0.0);
        assert_eq!(fox.motion_script.flags[1], 0);
    }

    /// `ftFoxSpecialAirHiBoundProcPhysics` (`ftfoxspecialhi.c:422`): in the
    /// air TransN's Y and Z replace `vel_air`'s, X keeps its own and takes
    /// the air friction (no gravity); on the ground, plain ground friction.
    #[test]
    fn fire_fox_bound_physics_reads_transn_and_air_friction() {
        let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
        fox.situation = Situation::Air;
        fox.status.status = AnyStatus::Fox(FoxStatus::SpecialAirHiBound);
        fox.facing = Facing::Right;
        fox.physics.vel_air = Vec3::new(10.0, -100.0, 0.0);
        fox.set_root_motion(physics::RootMotion {
            delta: Vec3::new(0.0, 7.0, 0.0),
            rotate_z: 0.0,
            translate: Vec3::ZERO,
        });
        apply_fox_special_hi_air_physics(&mut fox);
        let size = fox.attributes.size;
        assert_eq!(fox.physics.vel_air.y, 7.0 * size);
        assert_eq!(fox.physics.vel_air.z, 0.0);
        let mut want = PhysicsState {
            vel_air: Vec3::new(10.0, 0.0, 0.0),
            ..PhysicsState::default()
        };
        if !physics::check_clamp_air_vel_x_dec(&mut want, fox.attributes.air_speed_max_x) {
            physics::apply_air_friction(&mut want, &fox.attributes);
        }
        assert_eq!(fox.physics.vel_air.x, want.vel_air.x);
    }

    /// `ftFoxSpecialAirHiBoundProcUpdate` (`ftfoxspecialhi.c:402`): flag 1
    /// in the air ends in FallSpecial at once; at the animation's end the
    /// air falls specially and the ground waits.
    #[test]
    fn fire_fox_bound_update_follows_flag1_and_situation() {
        let bound = |situation, flag1, frame| {
            let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
            fox.situation = situation;
            fox.status.status = AnyStatus::Fox(FoxStatus::SpecialAirHiBound);
            fox.status.timing = StatusTiming::frames(20.0);
            fox.status.clock = frame;
            fox.motion_script.flags[1] = flag1;
            update(&mut fox);
            fox.status.status
        };
        let bound_status = AnyStatus::Fox(FoxStatus::SpecialAirHiBound);
        assert_eq!(bound(Situation::Air, 1, 3.0), Status::FallSpecial);
        assert_eq!(bound(Situation::Ground, 1, 3.0), bound_status);
        assert_eq!(bound(Situation::Air, 0, 3.0), bound_status);
        assert_eq!(bound(Situation::Air, 0, 20.0), Status::FallSpecial);
        assert_eq!(bound(Situation::Ground, 0, 20.0), Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_rapid_jab_counts_press_and_release_then_exits_after_idle_cycle() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        set_attack11(&mut f);
        for held in [true, false, true, false] {
            f.prev_input = f.input;
            f.input.buttons.set(N64Buttons::A, held);
            rapid_input(&mut f);
        }
        assert_eq!(f.attack1.rapid_input_count, 4);
        assert!(f.attack1.rapid_requested);
        set_attack12(&mut f);
        assert_eq!(f.attack1.rapid_input_count, 4);
        // The loop starts once Jab2's script raises flag 1.
        while f.status.status == Status::Attack12 {
            assert_eq!(f.motion_script.flags[1], 0);
            f.prev_input = f.input;
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::Attack100Start));
        f.status.set_time(8.0);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::Attack100Loop));
        // `update` plays the frame first. The fifth pulse's flag 1 (frame
        // 32) only clears `is_goto_loop`: the animation has not wrapped.
        f.status.set_time(31.0);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::Attack100Loop));
        // The wrap's flag 1, with no A edge since the last one, ends it.
        f.status.set_time(FOX_RAPID_LOOP_LENGTH - 1.0);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::Attack100End));
        f.status.set_time(8.0);
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    /// One-frame A presses every 8 frames (the `onepbosshit` script and its
    /// N64 run, RE-457): the jab chains to `Attack12` the frame after the
    /// second tap, whose `Attack12` interrupt counts that frame's release,
    /// so the third tap is the fourth edge and starts the rapid jab on its
    /// own frame, as on the N64.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kirby_rapid_jab_starts_on_the_third_tap_eight_frames_apart() {
        let mut f = Fighter::new(FighterKind::Kirby, 0, 3);
        f.situation = Situation::Ground;
        tap_a(&mut f);
        assert!(check_attack1(&mut f));
        let mut statuses = Vec::new();
        for frame in 1..=16 {
            if frame % 8 == 0 {
                tap_a(&mut f);
            } else {
                release_a(&mut f);
            }
            update(&mut f);
            statuses.push(f.status.status);
        }
        assert_eq!(statuses[7], Status::Attack11, "second tap");
        assert_eq!(statuses[8], Status::Attack12);
        assert_eq!(statuses[14], Status::Attack12);
        assert_eq!(
            statuses[15],
            AnyStatus::Kirby(KirbyStatus::Attack100Start),
            "third tap"
        );
    }

    fn link_on_ground() -> Fighter {
        let mut f = Fighter::new(FighterKind::Link, 0, 3);
        f.situation = Situation::Ground;
        f
    }

    fn release_a(f: &mut Fighter) {
        f.prev_input = f.input;
        f.input.buttons = N64Buttons(0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn link_jab_chains_on_its_mid_animation_flag1() {
        let mut f = link_on_ground();
        set_attack11(&mut f);
        release_a(&mut f);
        update(&mut f);
        tap_a(&mut f);
        update(&mut f);
        assert!(f.attack1.is_goto_followup);
        // Jab1's figatree runs 24 frames, but flag 1 lands at frame 10.
        for frame in 3..9 {
            release_a(&mut f);
            update(&mut f);
            assert_eq!(f.status.status, Status::Attack11, "frame {frame}");
        }
        release_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::Attack12);

        // A tap after flag 1 chains on that frame.
        for _ in 0..14 {
            release_a(&mut f);
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Attack12);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack13));
        while f.status.status != Status::Wait {
            release_a(&mut f);
            update(&mut f);
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn link_needs_five_a_edges_for_the_rapid_jab() {
        let mut f = link_on_ground();
        set_attack11(&mut f);
        let mut edges = 0;
        while f.status.status == Status::Attack11 {
            if edges % 2 == 0 {
                tap_a(&mut f);
            } else {
                release_a(&mut f);
            }
            edges += 1;
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Attack12);
        assert!(f.attack1.rapid_input_count >= 5);
        while f.status.status == Status::Attack12 {
            release_a(&mut f);
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack100Start));
        // `ftCommonAttack100StartSetStatus` plays its first frame (RE-474).
        assert_eq!(f.status.anim_frame, 1.0);

        // Four edges are not enough.
        let mut f = link_on_ground();
        set_attack11(&mut f);
        for held in [true, false, true, false] {
            f.prev_input = f.input;
            f.input.buttons.set(N64Buttons::A, held);
            rapid_input(&mut f);
        }
        assert!(!f.attack1.rapid_requested);
    }

    /// `ftCommonAttack11SetStatus` loads `attr->attack1_followup_frames`
    /// (`ftcommonattack1.c:147`); `ftCommonAttack12SetStatus` reloads the
    /// default only for its listed `fkind`s (`:167-194`), and the rest keep
    /// the `0.0` `ftMainSetStatus` wrote (`ftmain.c:4540-4542`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn jab_followup_window_is_the_attribute_then_the_fkind_switch() {
        for (kind, reloads) in [
            (FighterKind::Fox, false),
            (FighterKind::Donkey, false),
            (FighterKind::Samus, false),
            (FighterKind::PolyFox, false),
            (FighterKind::Link, true),
            (FighterKind::MetalMario, true),
            (FighterKind::PolyLuigi, true),
            (FighterKind::Captain, true),
            (FighterKind::Ness, true),
        ] {
            let mut f = Fighter::new(kind, 0, 3);
            f.situation = Situation::Ground;
            f.attack1_followup_frames = 31.0;
            set_attack11(&mut f);
            assert_eq!(f.attack1.followup_frames, 31.0, "{kind:?}");
            set_attack12(&mut f);
            assert_eq!(f.status.status, Status::Attack12, "{kind:?}");
            let want = if reloads {
                ATTACK1_FOLLOWUP_FRAMES_DEFAULT
            } else {
                0.0
            };
            assert_eq!(f.attack1.followup_frames, want, "{kind:?}");
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn link_lands_out_of_aerials_by_his_motion_table() {
        for (air, landing) in [
            (Status::AttackAirF, Status::LandingAirF),
            (Status::AttackAirLw, Status::LandingAirLw),
            (Status::AttackAirB, Status::LandingAirNull),
            (Status::AttackAirHi, Status::LandingAirNull),
            (Status::AttackAirN, Status::LandingAirNull),
        ] {
            let mut f = mid_aerial(FighterKind::Link, air, 12);
            set_landing_or_landing_air(&mut f);
            assert_eq!(f.status.status, landing, "{air:?}");
        }
    }

    /// `ftFoxSpecialHiDecideSetStatus` (`ftfoxspecialhi.c:291`): a pass-through
    /// floor (`MAP_VERTEX_COLL_PASS`) never starts the grounded Fire Fox, even
    /// with the stick into it: Fox leaves the ground (`setair`).
    #[test]
    fn fire_fox_from_a_pass_through_floor_launches_into_the_air() {
        for (flags, grounded) in [(0, true), (collision::flags::PASS, false)] {
            let mut f = Fighter::new(FighterKind::Fox, 0, 3);
            f.situation = Situation::Ground;
            f.floor = Some(crate::ground::Standing {
                line: 1,
                flags,
                normal: Vec2::new(0.0, 1.0),
            });
            f.stick.x = 0;
            f.stick.y = -80;
            f.status.status = AnyStatus::Fox(FoxStatus::SpecialHiHold);
            f.fox_special_hi.launch_delay = 1;
            update(&mut f);
            let want = if grounded {
                FoxStatus::SpecialHi
            } else {
                FoxStatus::SpecialAirHi
            };
            assert_eq!(f.status.status, AnyStatus::Fox(want), "flags {flags:#x}");
            assert_eq!(f.is_grounded(), grounded, "flags {flags:#x}");
        }
    }

    #[test]
    fn fox_fire_fox_charges_then_launches_and_enters_freefall() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        f.situation = Situation::Air;
        f.stick.x = 0;
        f.stick.y = 80;
        set_fox_special_hi_start(&mut f);
        assert_eq!(
            f.status.status,
            AnyStatus::Fox(FoxStatus::SpecialAirHiStart)
        );
        assert_eq!(f.fox_special_hi.gravity_delay, 15);
        // The setter played frame 1: the N64 holds 7 frames after the press
        // and launches 35 after that (RE-473).
        for _ in 0..7 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialAirHiHold));
        for _ in 0..34 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialAirHiHold));
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialAirHi));
        assert!((f.physics.vel_air.y - 115.0).abs() < 0.01);
        for _ in 0..30 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialAirHiEnd));
        for _ in 0..20 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Common(Status::FallSpecial));
        assert_eq!(f.fall_special.landing_lag, 0.34);
    }

    #[test]
    fn fox_reflector_holds_until_release_lag_then_ends() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        f.situation = Situation::Ground;
        f.input.buttons = N64Buttons(N64Buttons::B);
        set_fox_special_lw_start(&mut f);
        // The setter played frame 1: the N64 loops 3 frames after the press
        // (RE-473).
        for _ in 0..3 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwLoop));
        f.input.buttons = N64Buttons::default();
        for _ in 0..17 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwLoop));
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwEnd));
    }

    /// The N64 (a CPU Fox on port 2): Start at el 31 with the hexagon's
    /// Start table, its own end moving it to Loop; B released at el 70,
    /// End at el 71 and the End table from el 72, the next frame's run.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_reflector_hexagon_takes_the_end_and_hit_tables_from_flag_2() {
        let mut f = Fighter::new(FighterKind::Fox, 2, 3);
        f.situation = Situation::Ground;
        f.input.buttons = N64Buttons(N64Buttons::B);
        set_fox_special_lw_start(&mut f);
        assert_eq!(
            fox_reflector_effect(&f),
            Some(FoxReflectorEffect {
                ticks: 1,
                request: None
            })
        );
        for _ in 0..30 {
            update(&mut f);
        }
        let e = fox_reflector_effect(&f).unwrap();
        assert_eq!((e.ticks, e.request), (31, None));
        f.input.buttons = N64Buttons::default();
        let mut end_set = None;
        while end_set.is_none() {
            update(&mut f);
            if f.status.status == AnyStatus::Fox(FoxStatus::SpecialLwEnd) {
                end_set = Some(fox_reflector_effect(&f).unwrap().ticks);
            }
        }
        assert_eq!(fox_reflector_effect(&f).unwrap().request, None);
        update(&mut f);
        let e = fox_reflector_effect(&f).unwrap();
        assert_eq!(e.request, Some((end_set.unwrap() + 1, 3)));
        while f.status.status == AnyStatus::Fox(FoxStatus::SpecialLwEnd) {
            update(&mut f);
        }
        assert_eq!(fox_reflector_effect(&f), None);

        let mut f = Fighter::new(FighterKind::Fox, 2, 3);
        f.situation = Situation::Ground;
        f.input.buttons = N64Buttons(N64Buttons::B);
        set_fox_special_lw_start(&mut f);
        for _ in 0..10 {
            update(&mut f);
        }
        set_fox_special_lw_hit(&mut f);
        update(&mut f);
        let e = fox_reflector_effect(&f).unwrap();
        assert_eq!(e.request, Some((e.ticks, 2)));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_neutral_b_spawns_once_and_tap_restarts_after_gate() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        f.situation = Situation::Ground;
        set_fox_special_n(&mut f);
        f.status.set_time(23.0);
        update(&mut f);
        assert!(f.weapon_spawn.is_none());
        f.status.set_time(24.0);
        update(&mut f);
        let shot = f.weapon_spawn.take().unwrap();
        assert_eq!(shot.kind, crate::weapon::WeaponKind::FoxBlaster);
        assert_eq!(shot.position.x, 60.0);
        f.status.set_time(27.0);
        f.input.buttons = N64Buttons(N64Buttons::B);
        update(&mut f);
        assert_eq!(f.status.anim_frame, 28.0);
        f.prev_input = f.input;
        f.input.buttons = N64Buttons::default();
        f.status.set_time(28.0);
        update(&mut f);
        f.prev_input = f.input;
        f.input.buttons = N64Buttons(N64Buttons::B);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialN));
        // The repeat's `ftFoxSpecialNSetStatus` plays the first frame too.
        assert_eq!(f.status.anim_frame, 1.0);
        assert!(!f.fox_special_n.spawned);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_jab_is_not_interruptible_through_the_ground_chain() {
        // The ordinary per-frame dispatch, which gates `ground_interrupt`,
        // cannot cut a jab short with a dash input: `Attack11` is not
        // `is_actionable_on_ground`.
        let mut f = mario();
        tap_a(&mut f);
        update(&mut f); // Wait's dispatch runs the ground chain, entering the jab
        assert_eq!(f.status.status, Status::Attack11);
        hold(&mut f, 80, 0); // a full-stick dash input, mid-jab
        update(&mut f);
        assert_eq!(f.status.status, Status::Attack11);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_jab_returns_to_wait_when_its_animation_ends() {
        let mut f = mario();
        set_attack11(&mut f);
        // `ftMainPlayAnimEventsAll` already played the entry frame.
        let len = crate::motion::anim_length(f.kind, Status::Attack11.into()).unwrap();
        for _ in 0..(len as i32 - 2) {
            update(&mut f);
            assert_eq!(f.status.status, Status::Attack11);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_repeated_tap_mid_jab_chains_into_attack12() {
        let mut f = mario();
        set_attack11(&mut f);
        update(&mut f); // frame 1, well before Jab1's own animation end
        tap_a(&mut f);
        update(&mut f); // buffers is_goto_followup; Jab1 hasn't ended yet
        assert_eq!(f.status.status, Status::Attack11);
        assert!(f.attack1.is_goto_followup);

        for _ in 0..(crate::motion::anim_length(f.kind, Status::Attack11.into()).unwrap() as i32) {
            if f.status.status != Status::Attack11 {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Attack12);
    }

    #[test]
    fn no_tap_during_jab1_still_ends_in_wait() {
        let mut f = mario();
        set_attack11(&mut f);
        for _ in 0..30 {
            if f.status.status == Status::Wait {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    fn no_tap_during_jab2_ends_in_wait() {
        let mut f = mario();
        set_attack12(&mut f);
        for _ in 0..30 {
            if f.status.status == Status::Wait {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_repeated_tap_mid_jab2_chains_into_the_attack13_finisher() {
        let mut f = mario();
        set_attack12(&mut f);
        update(&mut f); // frame 1, well before Jab2's own animation end
        tap_a(&mut f);
        update(&mut f); // buffers is_goto_followup; Jab2 hasn't ended yet
        assert_eq!(f.status.status, Status::Attack12);
        assert!(f.attack1.is_goto_followup);

        for _ in 0..20 {
            if f.status.status != Status::Attack12 {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::Attack13));

        // And it plays out and ends back in Wait on its own, same as any
        // other attack (released, so Wait's same-frame interrupt rests).
        f.input.buttons = N64Buttons::default();
        f.prev_input.buttons = N64Buttons::default();
        for _ in 0..60 {
            if f.status.status == Status::Wait {
                break;
            }
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    fn neutral_forward_tap_does_a_mid_forward_tilt() {
        let mut f = mario();
        hold_stale(&mut f, 80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS3);
    }

    #[test]
    fn forward_and_up_tap_does_a_high_forward_tilt() {
        let mut f = mario();
        hold_stale(&mut f, 80, 40);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS3Hi);
    }

    #[test]
    fn forward_and_down_tap_does_a_low_forward_tilt() {
        let mut f = mario();
        hold_stale(&mut f, 80, -40);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS3Lw);
    }

    #[test]
    fn a_facing_left_fighter_needs_the_stick_pointed_left_for_a_forward_tilt() {
        let mut f = mario();
        f.facing = Facing::Left;
        hold_stale(&mut f, 80, 0); // pointed right = away from facing
        tap_a(&mut f);
        update(&mut f);
        assert_ne!(f.status.status, Status::AttackS3);

        let mut f = mario();
        f.facing = Facing::Left;
        hold_stale(&mut f, -80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS3);
    }

    #[test]
    fn straight_up_tap_does_an_up_tilt() {
        let mut f = mario();
        hold_stale(&mut f, 0, 80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackHi3);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn straight_down_tap_does_a_down_tilt_and_ends_in_squat_wait() {
        let mut f = mario();
        hold_stale(&mut f, 0, -80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackLw3);
        assert_eq!(f.status.anim_frame, 1.0);

        // A released, the stick held down: no repeat, and SquatWait's chain
        // keeps the crouch.
        let down = ssb_engine::input::ControllerState {
            stick_y: -80,
            ..Default::default()
        };
        let len = crate::motion::anim_length(f.kind, Status::AttackLw3.into()).unwrap();
        for _ in 0..(len as i32 - 2) {
            f.set_input(down, false, false);
            update(&mut f);
            assert_eq!(f.status.status, Status::AttackLw3);
        }
        f.set_input(down, false, false);
        update(&mut f);
        assert_eq!(f.status.status, Status::SquatWait);
    }

    /// `ftCommonSquatWaitCheckInterruptLanding` → `ftCommonSquatWaitSetStatusNoPass`
    /// (`ftcommonsquat.c:195-217`): crouching out of a landing restarts the
    /// squat vars instead of keeping an earlier squat's.
    #[test]
    fn a_landing_crouch_restarts_the_squat_vars() {
        let mut f = mario();
        set_status(&mut f, Status::LandingLight, 0.0, StatusTiming::unknown());
        f.status.set_time(LANDING_INTERRUPT_BEGIN);
        f.status.squat = SquatVars {
            is_allow_pass: true,
            pass_wait: 3,
            lw4_wait: 2,
        };
        hold_stale(&mut f, 0, -80);
        landing_interrupt(&mut f);
        assert_eq!(f.status.status, Status::SquatWait);
        assert_eq!(
            f.status.squat,
            SquatVars {
                is_allow_pass: false,
                pass_wait: 0,
                lw4_wait: 0,
            }
        );
    }

    #[test]
    fn a_fresh_flick_forward_smashes_rather_than_tilts() {
        // Same magnitude as the tilt tests, but a fresh crossing (tap_x ==
        // 1) instead of a held one — this is the real distinction between a
        // tilt and a smash, `check_fsmash`'s own doc comment.
        let mut f = mario();
        hold(&mut f, 80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4);
    }

    #[test]
    fn a_forward_smash_picks_one_of_five_angles() {
        let mut f = mario();
        hold(&mut f, 80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4);

        let mut f = mario();
        hold(&mut f, 80, 40); // steep enough for the full Hi, not just HiS
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4Hi);

        let mut f = mario();
        hold(&mut f, 80, 12); // shallow: the mid-high "S" variant
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4HiS);

        let mut f = mario();
        hold(&mut f, 80, -40);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4Lw);

        let mut f = mario();
        hold(&mut f, 80, -12);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackS4LwS);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn straight_up_flick_does_an_up_smash() {
        let mut f = mario();
        hold(&mut f, 0, 80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackHi4);
        assert!(!f.status.animation_ended());
        for _ in 0..60 {
            if f.status.status == Status::Wait {
                break;
            }
            // The stick and A released: the smash's end runs Wait's chain.
            f.set_input(ssb_engine::input::ControllerState::default(), false, false);
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    fn straight_down_flick_does_a_down_smash() {
        let mut f = mario();
        hold(&mut f, 0, -80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackLw4);
    }

    #[test]
    fn a_neutral_a_tap_still_jabs_instead_of_tilting() {
        let mut f = mario();
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::Attack11);
    }

    #[test]
    fn tapping_attack_while_dashing_does_a_dash_attack() {
        let mut f = mario();
        set_status(&mut f, Status::Dash, 0.0, StatusTiming::unknown());
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackDash);
    }

    #[test]
    fn tapping_attack_while_running_does_a_dash_attack() {
        let mut f = mario();
        set_status(&mut f, Status::Run, 0.0, StatusTiming::unknown());
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackDash);
    }

    #[test]
    fn a_neutral_tap_in_the_air_does_a_neutral_aerial() {
        let mut f = airborne_mario();
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirN);
    }

    #[test]
    fn a_forward_tap_in_the_air_does_a_forward_aerial() {
        let mut f = airborne_mario();
        hold(&mut f, 80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirF);
    }

    #[test]
    fn a_back_tap_in_the_air_does_a_back_aerial() {
        let mut f = airborne_mario();
        f.facing = Facing::Right;
        hold(&mut f, -80, 0);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirB);
    }

    #[test]
    fn an_up_tap_in_the_air_does_an_up_aerial() {
        let mut f = airborne_mario();
        hold(&mut f, 0, 80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirHi);
    }

    #[test]
    fn a_down_tap_in_the_air_does_a_down_aerial() {
        let mut f = airborne_mario();
        hold(&mut f, 0, -80);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirLw);
    }

    #[test]
    fn attacking_outranks_a_second_jump_in_the_air() {
        let mut f = airborne_mario();
        f.stick.jump_tapped = true; // would otherwise double-jump
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::AttackAirN);
    }

    /// Lands a fighter mid-aerial, once its script has raised flag 1.
    fn land_mid_aerial(kind: FighterKind, aerial: Status) -> Fighter {
        let mut f = Fighter::new(kind, 0, 3);
        f.situation = Situation::Air;
        f.physics.vel_air.y = -30.0;
        set_air_attack(&mut f, aerial);
        for _ in 0..40 {
            if f.motion_script.flags[1] != 0 {
                break;
            }
            update(&mut f);
        }
        assert_ne!(f.motion_script.flags[1], 0, "{kind:?} {aerial:?}");
        set_landing_or_landing_air(&mut f);
        f
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn new_fighters_land_through_their_own_landing_motions() {
        // `LandingAirX` exists for these (figatree lengths), the rest play
        // `LandingAirNull` at the flag's speed.
        for (kind, aerial, landing, len) in [
            (
                FighterKind::Kirby,
                Status::AttackAirF,
                Status::LandingAirF,
                Some(30.0),
            ),
            (
                FighterKind::Kirby,
                Status::AttackAirB,
                Status::LandingAirB,
                Some(30.0),
            ),
            (
                FighterKind::Kirby,
                Status::AttackAirHi,
                Status::LandingAirNull,
                None,
            ),
            (
                FighterKind::Pikachu,
                Status::AttackAirF,
                Status::LandingAirF,
                Some(16.0),
            ),
            (
                FighterKind::Pikachu,
                Status::AttackAirLw,
                Status::LandingAirLw,
                Some(40.0),
            ),
            (
                FighterKind::Pikachu,
                Status::AttackAirB,
                Status::LandingAirNull,
                None,
            ),
            (
                FighterKind::Purin,
                Status::AttackAirF,
                Status::LandingAirF,
                Some(30.0),
            ),
            (
                FighterKind::Purin,
                Status::AttackAirN,
                Status::LandingAirNull,
                None,
            ),
            (
                FighterKind::Ness,
                Status::AttackAirF,
                Status::LandingAirF,
                Some(16.0),
            ),
            (
                FighterKind::Ness,
                Status::AttackAirB,
                Status::LandingAirB,
                Some(15.0),
            ),
            (
                FighterKind::Ness,
                Status::AttackAirN,
                Status::LandingAirNull,
                None,
            ),
        ] {
            let f = land_mid_aerial(kind, aerial);
            assert_eq!(f.status.status, landing, "{kind:?} {aerial:?}");
            if let Some(len) = len {
                assert_eq!(
                    f.status.timing.anim_length,
                    Some(len),
                    "{kind:?} {aerial:?}"
                );
            }
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn an_aerial_that_runs_out_without_landing_falls() {
        let mut f = airborne_mario();
        set_air_attack(&mut f, Status::AttackAirF);
        let len = crate::motion::anim_length(f.kind, Status::AttackAirF.into()).unwrap();
        // The setter plays frame 1 (`ftMainPlayAnimEventsAll`).
        assert_eq!(f.status.anim_frame, 1.0);
        for _ in 0..(len as i32 - 2) {
            update(&mut f);
            assert_eq!(f.status.status, Status::AttackAirF);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Fall);
    }

    #[test]
    fn set_fall_special_spends_every_jump_and_clamps_drift() {
        let mut f = airborne_mario();
        f.physics.jumps_used = 0;
        f.physics.vel_air.x = 999.0;
        set_fall_special(&mut f, 0.5, false, false, 0.0, true);

        assert_eq!(f.status.status, Status::FallSpecial);
        assert_eq!(f.physics.jumps_used, f.attributes.jumps_max);
        assert_eq!(f.fall_special.drift, f.attributes.air_speed_max_x * 0.5);
        assert_eq!(f.physics.vel_air.x, f.fall_special.drift);
    }

    #[test]
    fn fall_special_cannot_jump_cancel_since_its_jumps_are_already_spent() {
        let mut f = airborne_mario();
        set_fall_special(&mut f, 1.0, false, false, 0.0, true);
        hold(&mut f, 0, 80); // a stick-jump input
        update(&mut f);
        assert_eq!(f.status.status, Status::FallSpecial);
    }

    /// The aerial Reflector lands into Wait or Landing, never the grounded
    /// Reflector (`ftfoxstatus.h:446-526`, `mpcommon.c:673`).
    #[test]
    fn an_aerial_reflector_lands_into_wait_or_landing() {
        for (vy, want) in [(-5.0, Status::Wait), (-30.0, Status::LandingLight)] {
            let mut f = Fighter::new(FighterKind::Fox, 0, 3);
            f.situation = Situation::Air;
            set_any_status(
                &mut f,
                AnyStatus::Fox(FoxStatus::SpecialAirLwLoop),
                0.0,
                StatusTiming::unknown(),
            );
            f.physics.vel_air.y = vy;
            set_landing_or_landing_air(&mut f);
            assert_eq!(f.status.status, AnyStatus::Common(want));
        }
    }

    #[test]
    fn fall_special_landing_goes_to_wait_when_not_falling_fast() {
        let mut f = airborne_mario();
        set_fall_special(&mut f, 1.0, false, false, 0.0, true);
        f.physics.vel_air.y = -5.0; // above FALLSPECIAL_SKIPLANDING_VEL_Y_MAX
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fall_special_landing_takes_the_real_status_when_falling_fast() {
        let mut f = airborne_mario();
        set_fall_special(&mut f, 1.0, false, false, 0.5, true);
        f.physics.vel_air.y = -50.0; // past FALLSPECIAL_SKIPLANDING_VEL_Y_MAX
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingFallSpecial);
        // The landing figatree plays at the landing lag's speed (RE-468):
        // `ftMainSetStatus`'s `anim_speed` is the clip's own rate (RE-503:
        // the N64's joint 4 eases back at 0.34 after a Fire Fox bound).
        assert_eq!(clip_speed(&f), 0.5);
        let len = crate::motion::anim_length(f.kind, Status::LandingFallSpecial.into()).unwrap();
        for _ in 0..(len / 0.5) as usize - 1 {
            update(&mut f);
            assert_eq!(f.status.status, Status::LandingFallSpecial);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    fn fall_special_landing_is_forced_when_is_goto_landing_is_set() {
        let mut f = airborne_mario();
        set_fall_special(&mut f, 1.0, false, true, 0.0, true);
        f.physics.vel_air.y = 0.0; // would otherwise skip landing
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingFallSpecial);
    }

    /// An aerial `frames` in, falling fast enough not to skip landing.
    fn mid_aerial(kind: FighterKind, status: Status, frames: usize) -> Fighter {
        let mut f = Fighter::new(kind, 0, 3);
        f.situation = Situation::Air;
        f.anim.landing = 10.0;
        set_air_attack(&mut f, status);
        for _ in 0..frames {
            update(&mut f);
        }
        f.physics.vel_air.y = -30.0;
        f
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn landing_mid_aerial_with_a_dedicated_clip_takes_landing_air_then_wait() {
        let mut f = mid_aerial(FighterKind::Mario, Status::AttackAirF, 12);
        assert_ne!(
            f.motion_script.flags[1], 0,
            "the script opened the landing window"
        );
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingAirF);
        let len = crate::motion::anim_length(f.kind, Status::LandingAirF.into()).unwrap();
        assert_eq!(f.status.timing.anim_length, Some(len));
        for _ in 0..len as usize {
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn landing_mid_neutral_aerial_plays_the_landing_at_the_scripts_speed() {
        // `dMarioMainMotion_AttackAirN`: `SetFlag1(50)` at frame 3.
        let mut f = mid_aerial(FighterKind::Mario, Status::AttackAirN, 5);
        assert_eq!(f.motion_script.flags[1], 50);
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingAirNull);
        assert_eq!(f.status.timing.anim_speed, 0.5);
        // Half speed: twice the frames.
        for _ in 0..19 {
            update(&mut f);
            assert_eq!(f.status.status, Status::LandingAirNull);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_landing_at_a_fifth_speed_ends_with_its_last_joints_countdown() {
        // Fox's `LandingAirNull` figatree (8 frames) at `F_PCT_TO_DEC(20)`:
        // its last scripted joint's `wait` (blocks 4, 2, 2) reaches `End`
        // on play 40, while 40 plays of 0.2 sum to 7.9999967 < 8. The vs4
        // N64 trace leaves for Wait there (RE-474).
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        let status = AnyStatus::from(Status::LandingAirNull);
        f.anim.landing = crate::motion::anim_length(f.kind, status).unwrap();
        assert_eq!(f.anim.landing, 8.0);
        set_landing_air_null(&mut f, 20.0 * 0.01);
        for play in 1..40 {
            update(&mut f);
            assert_eq!(f.status.status, Status::LandingAirNull, "play {play}");
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_z_tap_just_before_landing_cancels_the_aerials_landing_lag() {
        let mut f = mid_aerial(FighterKind::Mario, Status::AttackAirF, 12);
        f.tics_since_last_z = ATTACKAIR_SMOOTHLANDING_TICS_MAX;
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingLight);
        // Landing out of an aerial before its window opens is plain.
        let mut f = mid_aerial(FighterKind::Mario, Status::AttackAirN, 1);
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingLight);
        // A slow descent skips landing entirely.
        let mut f = mid_aerial(FighterKind::Mario, Status::AttackAirN, 1);
        f.physics.vel_air.y = -10.0;
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::Wait);
    }

    /// `ftCommonAttackAirCheckInterruptCommon` resets `tics_since_last_z`
    /// (`ftcommonattackair.c:202`): a Z tap before the aerial does not
    /// L-cancel it.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_z_tap_before_the_aerial_does_not_cancel_its_landing_lag() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = Situation::Air;
        f.anim.landing = 10.0;
        f.tics_since_last_z = 0;
        f.motion_script.flags[1] = 1;
        set_air_attack(&mut f, Status::AttackAirF);
        assert_eq!(f.tics_since_last_z, ZTRIGLAST_TICS_MAX);
        assert_eq!(
            f.motion_script.flags[1], 0,
            "flag1 cleared before the script"
        );
        for _ in 0..12 {
            update(&mut f);
        }
        f.physics.vel_air.y = -30.0;
        set_landing_or_landing_air(&mut f);
        assert_eq!(f.status.status, Status::LandingAirF);
    }

    fn hold_z(f: &mut Fighter, held: bool) {
        f.input.buttons.set(ssb_engine::input::N64Buttons::Z, held);
    }

    /// Updates until `status` or `limit` updates pass.
    fn update_until(f: &mut Fighter, status: Status, limit: usize) {
        for _ in 0..limit {
            if f.status.status == status {
                return;
            }
            update(f);
        }
    }

    /// RE-418: a set-off selects the grey damage row for the frame of the
    /// hit; the next `ftMainProcParams` (after the effect's update) clears
    /// it.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_shield_set_off_draws_the_damage_row_for_one_frame() {
        let mut f = mario();
        hold_z(&mut f, true);
        update_until(&mut f, Status::Guard, 30);
        assert_eq!(f.status.status, Status::Guard);
        assert_eq!(crate::combat::shield_color_row(&f), 0);
        let lr = f.facing.sign();
        set_guard_set_off(&mut f, 10.0, lr);
        assert!(f.guard.is_damage_shield);
        assert_eq!(
            crate::combat::shield_color_row(&f),
            crate::combat::SHIELD_COLOR_DAMAGE_ROW
        );
        crate::combat::proc_params(&mut f);
        assert!(!f.guard.is_damage_shield);
        assert!(f.guard.is_shield);
        assert_eq!(crate::combat::shield_color_row(&f), 0);
    }

    /// RE-418: Yoshi's egg (and his hidden model) comes with `is_shield`
    /// at the end of `GuardOn`, not at its start, and goes with it.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn yoshi_hides_in_his_egg_from_the_end_of_guard_on() {
        let mut f = Fighter::new(FighterKind::Yoshi, 0, 3);
        f.situation = Situation::Ground;
        f.status.status = Status::Wait.into();
        hold_z(&mut f, true);
        update(&mut f);
        assert_eq!(f.status.status, Status::GuardOn);
        assert!(!crate::combat::is_yoshi_egg_shield(&f));
        update_until(&mut f, Status::Guard, 30);
        assert_eq!(f.status.status, Status::Guard);
        assert!(crate::combat::is_yoshi_egg_shield(&f));
        assert_eq!(crate::combat::yoshi_shield_env(&f), [0, 0, 0]);
        f.guard.shield_health = 22.0;
        // blend = 1 - 22 / 55 = 0.6.
        assert_eq!(crate::combat::yoshi_shield_env(&f), [104, 128, 128]);
        f.guard.shield_health = 80.0;
        assert_eq!(crate::combat::yoshi_shield_env(&f), [0, 0, 0]);
        hold_z(&mut f, false);
        update_until(&mut f, Status::Wait, 60);
        assert!(!crate::combat::is_yoshi_egg_shield(&f));
        let mut mario = mario();
        hold_z(&mut mario, true);
        update_until(&mut mario, Status::Guard, 30);
        assert!(!crate::combat::is_yoshi_egg_shield(&mario));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn holding_z_from_wait_shields_then_settles_into_guard() {
        let mut f = mario();
        hold_z(&mut f, true);
        update(&mut f); // Wait's ground chain sees Z held -> GuardOn
        assert_eq!(f.status.status, Status::GuardOn);
        assert!(f.guard.is_shield, "the bubble is up from the first frame");
        let len = crate::motion::anim_length(f.kind, Status::GuardOn.into()).unwrap();
        // `ftMainPlayAnimEventsAll` in the setter already ran one frame.
        for _ in 1..len as usize - 1 {
            update(&mut f);
            assert_eq!(f.status.status, Status::GuardOn);
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::Guard);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn releasing_z_leaves_guard_through_guard_off_and_back_to_wait() {
        let mut f = mario();
        hold_z(&mut f, true);
        update(&mut f);
        update_until(&mut f, Status::Guard, 60);
        assert_eq!(f.status.status, Status::Guard);

        hold_z(&mut f, false);
        update(&mut f); // schedules the release, straight into GuardOff
        assert_eq!(f.status.status, Status::GuardOff);
        update_until(&mut f, Status::Wait, 60);
        assert_eq!(f.status.status, Status::Wait);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_quick_release_keeps_the_bubble_up_into_guard_off() {
        let mut f = mario();
        hold_z(&mut f, true);
        update(&mut f);
        hold_z(&mut f, false);
        update_until(&mut f, Status::GuardOff, 60);
        assert_eq!(f.status.status, Status::GuardOff);
        // `ftCommonGuardOffSetStatus` carries `is_shield` over until
        // `release_lag` runs out.
        assert!(f.guard.is_shield || f.guard.release_lag == 0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_shield_held_long_enough_decays_and_eventually_breaks() {
        let mut f = mario();
        hold_z(&mut f, true);
        update(&mut f);
        update_until(&mut f, Status::Guard, 60);
        assert_eq!(f.status.status, Status::Guard);
        let before = f.guard.shield_health;
        for _ in 0..GUARD_DECAY_INT {
            update(&mut f);
        }
        assert!(f.guard.shield_health < before);

        // Enough decay exhausts the bar and breaks the shield; the health
        // stays empty until `FuraFura` restores 30.
        update_until(&mut f, Status::ShieldBreakFly, 2000);
        assert_eq!(f.status.status, Status::ShieldBreakFly);
        assert_eq!(f.guard.shield_health, 0.0);
    }

    #[test]
    fn guard_on_requires_shield_health() {
        let mut f = mario();
        f.guard.shield_health = 0.0;
        hold_z(&mut f, true);
        assert!(!check_guard_on(&mut f));
        assert_eq!(f.status.status, Status::Wait);
    }

    fn rebirth_bounds() -> crate::dead::StageBounds {
        let zone = BlastZone {
            top: 3000.0,
            bottom: -2000.0,
            left: -4000.0,
            right: 4000.0,
        };
        crate::dead::StageBounds {
            map: zone,
            camera: zone,
            rebirth: ssb_engine::math::Vec2::new(0.0, 0.0),
            fog_color: [0; 3],
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn acting_during_rebirth_wait_cancels_it_early_with_invincibility() {
        let mut f = mario();
        f.dead.bounds = Some(rebirth_bounds());
        crate::dead::rebirth_down(&mut f, 0);
        let mut ticks = 0;
        while f.status.status != Status::RebirthWait {
            update(&mut f);
            ticks += 1;
            assert!(ticks < 390);
        }

        tap_a(&mut f); // jabs, which runs through ground_interrupt
        update(&mut f);
        assert_eq!(f.status.status, Status::Attack11);
        assert_eq!(f.invincible_frames, crate::dead::REBIRTH_INVINCIBLE_FRAMES);
    }

    /// A level, ledge-grabbable line from -2318 to 2318 — the same shape as
    /// Dream Land's main platform (`crate::collision`'s own test fixture).
    const LEDGE: Segment = Segment {
        x1: -2318,
        y1: 0,
        x2: 2318,
        y2: 0,
        flags: collision::flags::CLIFF,
    };

    fn floors() -> [(u16, Segment); 1] {
        [(3, LEDGE)]
    }

    #[test]
    fn falling_near_the_right_edge_while_facing_left_is_caught() {
        let from = Vec3::new(2300.0, 50.0, 0.0);
        let to = Vec3::new(2300.0, -50.0, 0.0);
        let caught = cliff_catch_candidate(Facing::Left, 0, from, to, floors);
        assert_eq!(caught, Some((3, Vec2::new(2318.0, 0.0))));
    }

    #[test]
    fn a_line_without_the_cliff_flag_cannot_be_caught() {
        let plain = Segment { flags: 0, ..LEDGE };
        let from = Vec3::new(2300.0, 50.0, 0.0);
        let to = Vec3::new(2300.0, -50.0, 0.0);
        let caught = cliff_catch_candidate(Facing::Left, 0, from, to, || [(3u16, plain)]);
        assert_eq!(caught, None);
    }

    #[test]
    fn still_on_cliffcatch_cooldown_cannot_be_caught() {
        let from = Vec3::new(2300.0, 50.0, 0.0);
        let to = Vec3::new(2300.0, -50.0, 0.0);
        let caught = cliff_catch_candidate(Facing::Left, 1, from, to, floors);
        assert_eq!(caught, None);
    }

    #[test]
    fn too_far_from_the_corner_is_not_caught() {
        // The right corner is at x=2318; 800 units short of it is x=1518,
        // so 1500 is just outside the real corner-proximity tolerance.
        let from = Vec3::new(1500.0, 50.0, 0.0);
        let to = Vec3::new(1500.0, -50.0, 0.0);
        let caught = cliff_catch_candidate(Facing::Left, 0, from, to, floors);
        assert_eq!(caught, None);
    }

    fn finish_cliff_clip(f: &mut Fighter, current: Status) {
        assert_eq!(f.status.status, current);
        let len =
            crate::motion::anim_length(f.kind, current.into()).expect("finite authored cliff clip");
        assert!(len > 1.0);
        while f.status.anim_frame + 1.0 < len {
            update(f);
            assert_eq!(f.status.status, current);
        }
        update(f);
        assert_ne!(f.status.status, current);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn cliff_catch_preserves_its_authored_clock() {
        let mut f = mario();
        f.situation = Situation::Air;
        set_cliff_catch(&mut f, 3, Vec2::new(2318.0, 0.0));
        assert_eq!(f.status.status, Status::CliffCatch);
        assert_eq!(f.pos.x, 2318.0);
        assert_eq!(f.pos.y, 0.0);
        assert_eq!(f.situation, Situation::Air);

        finish_cliff_clip(&mut f, Status::CliffCatch);
        assert_eq!(f.status.status, Status::CliffWait);
    }

    /// `ftMarioSpecialNSwitchStatusAir`: `mpCommonSetFighterAir` spends the
    /// ground jump of a fireball thrown off a ledge (one aerial jump left).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_ground_special_switching_to_the_air_spends_the_ground_jump() {
        let mut f = mario();
        f.status.status = AnyStatus::Mario(MarioStatus::SpecialN);
        f.physics.jumps_used = 0;
        switch_mario_fireball_air(&mut f);
        assert_eq!(f.situation, Situation::Air);
        assert_eq!(f.physics.jumps_used, 1);
    }

    /// `ftCommonCliffCatchSetStatus` (`ftcommoncliffcatchwait.c:44-47`):
    /// `mpCommonSetFighterGround` then `mpCommonSetFighterAir`, so a fighter
    /// that spent its aerial jump hangs with it back (`jumps_used` 1), and
    /// TopN's depth returns to 0.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_ledge_catch_gives_the_aerial_jump_back() {
        let mut f = mario();
        f.situation = Situation::Air;
        f.physics.jumps_used = 2;
        f.pos.z = 12.0;
        set_cliff_catch(&mut f, 3, Vec2::new(2318.0, 0.0));
        assert_eq!(f.physics.jumps_used, 1);
        assert_eq!(f.pos.z, 0.0);
    }

    /// Fox's `CliffCatch` figatree loops (4 frames): `ftCommonCliffCatchProcUpdate`'s
    /// `anim_frame <= 0` fires at the wrap, as a 4-frame `End` would; the
    /// fighter then hangs, acts and climbs (the playtest hang).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_cliff_catch_loop_ends_at_its_wrap() {
        assert_eq!(
            crate::motion::anim_length(FighterKind::Fox, Status::CliffCatch.into()),
            None
        );
        assert_eq!(
            crate::motion::clip_on_set_status(FighterKind::Fox, Status::CliffCatch.into()),
            ClipStart::Restart(Clip::Loops(4.0))
        );
        let hang = || {
            let mut f = Fighter::new(FighterKind::Fox, 0, 3);
            f.situation = Situation::Air;
            set_cliff_catch(&mut f, 3, Vec2::new(2318.0, 0.0));
            // The setter plays frame 1; updates at 2, 3 and 4 (wrapped to
            // 0): three, as for the finite 4-frame catches (Donkey Kong's).
            for _ in 0..2 {
                update(&mut f);
                assert_eq!(f.status.status, Status::CliffCatch);
            }
            update(&mut f);
            assert_eq!(f.status.status, Status::CliffWait);
            f
        };
        // A: the ledge attack.
        let mut f = hang();
        update(&mut f);
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::CliffQuick);
        // Neutral, then up: the climb.
        let mut f = hang();
        hold(&mut f, 0, 0);
        update(&mut f);
        hold(&mut f, 0, 60);
        update(&mut f);
        assert_eq!(f.status.status, Status::CliffQuick);
        // Left alone: the timeout drops it.
        let mut f = hang();
        for _ in 0..CLIFF_FALL_WAIT_DAMAGE_LOW {
            update(&mut f);
        }
        assert_eq!(f.status.status, Status::DamageFall);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn low_damage_gets_the_long_fall_wait_high_damage_the_short_one() {
        let mut f = mario();
        set_cliff_catch(&mut f, 3, Vec2::ZERO);
        finish_cliff_clip(&mut f, Status::CliffCatch);
        assert_eq!(f.cliff.fall_wait, CLIFF_FALL_WAIT_DAMAGE_LOW);

        let mut hurt = mario();
        hurt.damage = CLIFF_DAMAGE_HIGH;
        set_cliff_catch(&mut hurt, 3, Vec2::ZERO);
        finish_cliff_clip(&mut hurt, Status::CliffCatch);
        assert_eq!(hurt.cliff.fall_wait, CLIFF_FALL_WAIT_DAMAGE_HIGH);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn holding_the_ledge_past_the_fall_wait_drops_into_damage_fall() {
        let mut f = mario();
        set_cliff_catch(&mut f, 3, Vec2::ZERO);
        finish_cliff_clip(&mut f, Status::CliffCatch);
        for _ in 0..(CLIFF_FALL_WAIT_DAMAGE_LOW - 1) {
            update(&mut f);
            assert_eq!(f.status.status, Status::CliffWait);
        }
        // `ftCommonDamageFallSetStatusFromCliffWait`: `FTSTATUS_PRESERVE_FASTFALL`
        // only, so the tag wait resets, and a Z tap made while hanging
        // cannot tech.
        f.interface.tag_wait = 50;
        f.tics_since_last_z = 0;
        update(&mut f);
        assert_eq!(f.status.status, Status::DamageFall);
        assert_eq!(f.cliffcatch_wait, CLIFF_CATCH_WAIT);
        assert_eq!(f.interface.tag_wait, 0);
        assert_eq!(f.tics_since_last_z, ZTRIGLAST_TICS_MAX);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn tapping_attack_from_the_ledge_climbs_up_attacking() {
        let mut f = mario();
        f.facing = Facing::Right;
        set_cliff_catch(&mut f, 3, Vec2::new(100.0, 0.0));
        finish_cliff_clip(&mut f, Status::CliffCatch);

        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::CliffQuick);
        finish_cliff_clip(&mut f, Status::CliffQuick);
        assert_eq!(f.status.status, Status::CliffAttackQuick1);
        finish_cliff_clip(&mut f, Status::CliffAttackQuick1);
        assert_eq!(f.status.status, Status::CliffAttackQuick2);
        assert_eq!(f.situation, Situation::Air); // Mario quick attack uses air kinetics
        assert!(f.cliff.place_phase2);
        // Release A: Fall's interrupt runs on the frame phase 2 ends
        // (`ftCommonCliffCommon2ProcUpdate`), and a fresh tap would start
        // the aerial there.
        f.input.buttons = N64Buttons(0);
        f.prev_input = f.input;
        finish_cliff_clip(&mut f, Status::CliffAttackQuick2);
        assert_eq!(f.status.status, Status::Fall);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn holding_toward_the_stage_climbs_back_up() {
        let mut f = mario();
        f.facing = Facing::Right;
        set_cliff_catch(&mut f, 3, Vec2::ZERO);
        finish_cliff_clip(&mut f, Status::CliffCatch);
        update(&mut f); // arms is_allow_interrupt (neutral stick this frame)

        hold(&mut f, 80, 0); // forward, same side as facing
        update(&mut f);
        assert_eq!(f.status.status, Status::CliffQuick);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn holding_away_and_down_lets_go_of_the_ledge() {
        let mut f = mario();
        f.facing = Facing::Right;
        set_cliff_catch(&mut f, 3, Vec2::ZERO);
        finish_cliff_clip(&mut f, Status::CliffCatch);
        update(&mut f); // arms is_allow_interrupt

        hold(&mut f, -80, -80); // away from facing and down
        update(&mut f);
        assert_eq!(f.status.status, Status::Fall);
        assert_eq!(f.cliffcatch_wait, CLIFF_CATCH_WAIT);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn holding_straight_up_always_climbs_regardless_of_facing() {
        let mut f = mario();
        f.facing = Facing::Left;
        set_cliff_catch(&mut f, 3, Vec2::ZERO);
        finish_cliff_clip(&mut f, Status::CliffCatch);
        update(&mut f); // arm the latch

        hold(&mut f, 0, 80); // straight up
        update(&mut f);
        assert_eq!(f.status.status, Status::CliffQuick);
    }

    #[test]
    fn tapping_b_up_starts_ground_super_jump_punch() {
        let mut f = mario();
        hold(&mut f, 0, 80);
        f.prev_input.buttons = N64Buttons::default();
        f.input.buttons = N64Buttons(N64Buttons::B);

        assert!(check_special_hi(&mut f));
        assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::SpecialHi));
        assert_eq!(
            f.status.timing.anim_length,
            Some(MARIO_SUPERJUMP_LENGTH_FRAMES)
        );
    }

    #[test]
    fn aerial_super_jump_preserves_the_sourced_entry_velocity_rule() {
        let mut f = airborne_mario();
        f.physics.vel_air = Vec3::new(30.0, -12.0, 0.0);
        hold(&mut f, 0, 80);
        f.prev_input.buttons = N64Buttons::default();
        f.input.buttons = N64Buttons(N64Buttons::B);

        assert!(check_special_hi(&mut f));
        assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::SpecialAirHi));
        assert_eq!(f.physics.vel_air, Vec3::new(20.0, 0.0, 0.0));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn neutral_b_reverses_then_queues_one_fireball_on_source_frame_sixteen() {
        let mut f = mario();
        hold(&mut f, -30, 0);
        f.prev_input.buttons = N64Buttons::default();
        f.input.buttons = N64Buttons(N64Buttons::B);

        assert!(check_special_n(&mut f));
        assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::SpecialN));
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(
            f.status.timing.anim_length,
            Some(MARIO_FIREBALL_LENGTH_FRAMES)
        );

        // The setter played frame 1 (RE-468).
        for _ in 0..14 {
            update(&mut f);
            assert_eq!(f.take_weapon_spawn(), None);
        }
        update(&mut f);
        // A fresh queue: the spawn carries the neutral-B motion unstaled.
        assert_eq!(
            f.stats.attack.flags.id(),
            crate::spgame::bonus::HitAttackId::SpecialN
        );
        assert_ne!(f.stats.attack.count, 0);
        let stale = crate::stale::WeaponStale {
            stat: f.stats.attack,
            stale: 1.0,
            attack_id: crate::stale::MotionAttackId::SpecialN,
            motion_count: f.motion.count,
            handicap: crate::stale::HANDICAP_DEFAULT,
        };
        assert_eq!(
            f.take_weapon_spawn(),
            Some(crate::weapon::WeaponSpawn {
                kind: crate::weapon::WeaponKind::MarioFireball,
                owner_port: 0,
                team: 0,
                stale,
                position: Vec3::ZERO,
                facing: -1.0,
            })
        );
        update(&mut f);
        assert_eq!(f.take_weapon_spawn(), None);
    }

    #[test]
    fn fireball_map_transition_keeps_the_pending_spawn_and_animation_frame() {
        let mut f = airborne_mario();
        set_mario_special_air_n(&mut f);
        f.status.set_time(15.0);
        switch_mario_fireball_ground(&mut f);
        assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::SpecialN));
        assert_eq!(f.status.anim_frame, 15.0);
        assert!(!f.mario_special_n.spawned);
        update(&mut f);
        assert!(f.mario_special_n.spawned);
    }

    #[test]
    fn down_b_starts_the_sourced_aerial_tornado_phase_from_ground_or_air() {
        let mut grounded = mario();
        hold(&mut grounded, 0, -80);
        grounded.prev_input.buttons = N64Buttons::default();
        grounded.input.buttons = N64Buttons(N64Buttons::B);
        assert!(check_special_lw(&mut grounded));
        assert_eq!(
            grounded.status.status,
            AnyStatus::Mario(MarioStatus::SpecialAirLw)
        );
        assert_eq!(grounded.situation, Situation::Air);
        assert_eq!(grounded.physics.vel_air.y, -7.0);

        let mut airborne = airborne_mario();
        hold(&mut airborne, 0, -80);
        airborne.prev_input.buttons = N64Buttons::default();
        airborne.input.buttons = N64Buttons(N64Buttons::B);
        assert!(check_special_lw(&mut airborne));
        assert_eq!(
            airborne.status.status,
            AnyStatus::Mario(MarioStatus::SpecialAirLw)
        );
        assert_eq!(airborne.physics.vel_air.y, -7.0);
    }

    #[test]
    fn tornado_finisher_spends_its_rise_and_reduces_horizontal_clamp() {
        let mut f = airborne_mario();
        set_mario_special_air_lw(&mut f);
        f.status.set_time(MARIO_TORNADO_FINISH_FRAME);
        update(&mut f);
        assert!(f.mario_special_lw.rise_exhausted);
        assert!(!f.mario_special_lw.rise_enabled);
        apply_mario_special_lw_air_physics(&mut f);
        assert_eq!(f.mario_special_lw.friction, -2.0);
    }

    /// `mpCommonSetFighterLandingParams` (`mpcommon.c:422-468`): a landing,
    /// a ledge catch or a tumble landing gives the tornado rise back, and
    /// restarts Samus's recoil and Jigglypuff's Pound counters. A grounded
    /// status set without a landing keeps them (`mpCommonSetFighterGround`).
    #[test]
    fn landing_params_restart_the_fkind_counters() {
        for kind in [
            FighterKind::Mario,
            FighterKind::MetalMario,
            FighterKind::Luigi,
        ] {
            let mut f = Fighter::new(kind, 0, 3);
            f.mario_special_lw.rise_exhausted = true;
            f.land(0.0);
            assert!(!f.mario_special_lw.rise_exhausted, "{kind:?}");
            f.mario_special_lw.rise_exhausted = true;
            f.landing_params();
            assert!(!f.mario_special_lw.rise_exhausted, "{kind:?}");
        }
        let mut samus = Fighter::new(FighterKind::Samus, 0, 3);
        samus.samus.charge_recoil = 2;
        samus.landing_params();
        assert_eq!(samus.samus.charge_recoil, 0);
        samus.samus.charge_recoil = 2;
        samus.situation = Situation::Air;
        set_status(&mut samus, Status::Wait, 0.0, StatusTiming::unknown());
        assert_eq!(samus.samus.charge_recoil, 2);
        let mut purin = Fighter::new(FighterKind::Purin, 0, 3);
        purin.purin.pound_count = 1;
        purin.landing_params();
        assert_eq!(purin.purin.pound_count, 0);
        // Not Mario's: Fox keeps the field it never reads.
        let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
        fox.mario_special_lw.rise_exhausted = true;
        fox.landing_params();
        assert!(fox.mario_special_lw.rise_exhausted);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn super_jump_steers_before_launch_then_selects_facing_once() {
        let mut f = mario();
        set_mario_special_hi(&mut f);
        hold(&mut f, 80, 0);

        update(&mut f);
        assert!(f.root_motion.rotate_z < 0.0);
        assert!(!f.mario_special_hi.launch_started);

        // Motion flag 2 picks the facing once, on the script's frame.
        hold(&mut f, -80, 0);
        let mut launched = None;
        for _ in 0..12 {
            update(&mut f);
            if launched.is_none() && f.mario_special_hi.launch_started {
                launched = Some(f.status.anim_frame);
                assert_eq!(f.facing, Facing::Left);
                hold(&mut f, 80, 0);
            }
        }
        assert_eq!(launched, Some(MARIO_SUPERJUMP_LAUNCH_FRAME));
        assert_eq!(f.facing, Facing::Left);
    }

    #[test]
    fn super_jump_enters_fall_special_only_after_the_40_frame_figatree() {
        let mut f = airborne_mario();
        set_mario_special_air_hi(&mut f);
        // The setter played frame 1 (RE-468).
        for _ in 0..(MARIO_SUPERJUMP_LENGTH_FRAMES as usize - 2) {
            update(&mut f);
            assert_eq!(f.status.status, AnyStatus::Mario(MarioStatus::SpecialAirHi));
        }
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Common(Status::FallSpecial));
        assert_eq!(f.fall_special.drift, f.attributes.air_speed_max_x * 0.6);
        assert!(f.fall_special.is_goto_landing);
        // `ftMarioSpecialHiProcUpdate` passes `is_fall_accelerate` FALSE.
        assert!(!f.fall_special.is_fall_accelerate);
        assert_eq!(f.fall_special.landing_lag, 0.28);
    }

    #[test]
    fn donkey_charge_cycles_store_ten_levels_then_cancel_without_spending_them() {
        let mut f = Fighter::new(crate::fighter::FighterKind::Donkey, 0, 3);
        f.situation = Situation::Ground;
        set_donkey_special_n(&mut f);
        for _ in 0..8 {
            update(&mut f);
        }
        assert_eq!(
            f.status.status,
            AnyStatus::Donkey(DonkeyStatus::SpecialNLoop)
        );
        for _ in 0..11 {
            update(&mut f);
        }
        assert_eq!(f.donkey_special_n.charge_level, 0);
        for _ in 0..(12 * 11) {
            update(&mut f);
        }
        assert_eq!(f.donkey_special_n.charge_level, 10);
        assert_eq!(f.status.status, AnyStatus::Common(Status::Wait));
        set_donkey_special_n(&mut f);
        assert!(f.donkey_special_n.release);
        for _ in 0..20 {
            update(&mut f);
        }
        assert_eq!(
            f.status.status,
            AnyStatus::Donkey(DonkeyStatus::SpecialNFull)
        );
        assert_eq!(f.donkey_special_n.attack_charge, 10);
        assert_eq!(f.donkey_special_n.charge_level, 0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn donkey_giant_punch_adds_two_damage_per_charge_level() {
        // First damage of the punch's collisions for a given charge.
        let punch_damage = |charge: u8| {
            let mut f = Fighter::new(crate::fighter::FighterKind::Donkey, 0, 3);
            f.situation = crate::fighter::Situation::Ground;
            f.donkey_special_n.charge_level = charge;
            donkey_charge_release(&mut f);
            assert_eq!(
                f.status.status,
                AnyStatus::Donkey(DonkeyStatus::SpecialNEnd)
            );
            for _ in 0..80 {
                update(&mut f);
                if let Some(c) = f
                    .attack_colls
                    .iter()
                    .find(|c| c.state != crate::combat::AttackState::Off)
                {
                    return c.damage;
                }
            }
            panic!("the punch made no collision");
        };
        assert_eq!(punch_damage(3) - punch_damage(0), 6);
        assert_eq!(punch_damage(9) - punch_damage(0), 18);
    }

    /// `ftDonkeySpecialAirNEndSwitchStatusGround` passes
    /// `FTSTATUS_PRESERVE_HIT`: a landing swing keeps its hitbox. The
    /// grounded swings' `proc_map` is `mpCommonSetFighterFallOnEdgeBreak`:
    /// losing the floor enters Fall, not the aerial swing.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn donkey_giant_punch_keeps_its_hitbox_on_landing_and_falls_off_a_floor() {
        let active = |f: &Fighter| {
            f.attack_colls
                .iter()
                .any(|c| c.state != crate::combat::AttackState::Off)
        };
        for charge in [0, 10] {
            let mut f = Fighter::new(crate::fighter::FighterKind::Donkey, 0, 3);
            set_fall(&mut f);
            f.donkey_special_n.charge_level = charge;
            donkey_charge_release(&mut f);
            let mut n = 0;
            while !active(&f) {
                update(&mut f);
                n += 1;
                assert!(n < 80, "the punch makes a hitbox");
            }
            f.land(0.0);
            switch_donkey_special_ground(&mut f);
            let ground = if charge == 10 {
                DonkeyStatus::SpecialNFull
            } else {
                DonkeyStatus::SpecialNEnd
            };
            assert_eq!(f.status.status, AnyStatus::Donkey(ground));
            assert!(active(&f), "charge {charge}");
            switch_donkey_special_air(&mut f);
            assert_eq!(f.status.status, AnyStatus::Common(Status::Fall));
        }
    }

    #[test]
    fn donkey_hand_slap_enters_two_pulse_loop_then_finishes() {
        let mut f = Fighter::new(crate::fighter::FighterKind::Donkey, 0, 3);
        f.situation = Situation::Ground;
        // The setter plays the first frame (RE-468: the N64's Start shows
        // frames 1 and 2, the loop starting on the third).
        set_donkey_special_lw(&mut f);
        for _ in 0..2 {
            update(&mut f);
        }
        assert_eq!(
            f.status.status,
            AnyStatus::Donkey(DonkeyStatus::SpecialLwLoop)
        );
        for _ in 0..33 {
            update(&mut f);
        }
        assert_eq!(
            f.status.status,
            AnyStatus::Donkey(DonkeyStatus::SpecialLwLoop)
        );
        update(&mut f);
        assert_eq!(
            f.status.status,
            AnyStatus::Donkey(DonkeyStatus::SpecialLwEnd)
        );
        for _ in 0..5 {
            update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Common(Status::Wait));
    }

    #[test]
    fn the_stick_picks_the_shield_sector_from_facing_forward() {
        let cases = [
            (Facing::Right, 80, 0, 0, 1.0),
            (Facing::Right, 0, 80, 2, 1.0),
            (Facing::Right, -80, 0, 4, 1.0),
            (Facing::Left, -80, 0, 0, 1.0),
            (Facing::Right, 0, -80, 6, 1.0),
            (Facing::Right, 0, 0, 0, 0.0),
            (Facing::Right, 0, 40, 2, 0.5),
        ];
        for (facing, x, y, sector, range) in cases {
            let mut f = mario();
            f.facing = facing;
            hold(&mut f, x, y);
            guard_update_shield_angle(&mut f);
            assert_eq!(f.guard.angle_i, sector, "{facing:?} {x} {y}");
            assert!(f.guard.angle_f.abs() < 1e-3, "{}", f.guard.angle_f);
            assert!((f.guard.shield_rotate_range - range).abs() < 1e-6);
        }
        // Past the sector start, `angle_f` is the degrees into it.
        let mut f = mario();
        hold(&mut f, 80, 29);
        guard_update_shield_angle(&mut f);
        assert_eq!(f.guard.angle_i, 0);
        assert!(
            (f.guard.angle_f - 19.92).abs() < 0.05,
            "{}",
            f.guard.angle_f
        );
        assert_eq!(f.guard.shield_rotate_range, 1.0);
    }

    /// The shield's `slide_tics` comes from its caller: `ftCommonDashProcInterrupt`
    /// passes `20.0F - anim_frame` only in its `anim_frame <= 20` branch
    /// (`ftcommondash.c:61`) and `0` in the stick-tap and late branches
    /// (`:40`, `:74`); `ftCommonRunProcInterrupt` passes `4`
    /// (`ftcommonrun.c:17`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_dash_or_run_shield_takes_its_callers_slide_tics() {
        let dash = |flag: u32, frame: f32| {
            let mut f = mario();
            f.anim.dash = crate::motion::anim_length(f.kind, Status::Dash.into()).unwrap();
            set_dash_flag(&mut f, flag);
            f.status.set_time(frame);
            f.input.buttons = N64Buttons(N64Buttons::Z);
            update_dash(&mut f);
            assert_eq!(
                f.status.status,
                Status::GuardOn,
                "flag {flag} frame {frame}"
            );
            f.guard.slide_tics
        };
        assert_eq!(dash(0, 7.0), 13);
        assert_eq!(dash(0, 7.5), 12, "truncated into the s32");
        assert_eq!(dash(1, 4.0), 0, "the stick-tap window passes 0");
        assert_eq!(dash(0, 21.0), 0, "the late branch passes 0");

        let mut f = mario();
        set_run(&mut f);
        f.input.buttons = N64Buttons(N64Buttons::Z);
        update(&mut f);
        assert_eq!(f.status.status, Status::GuardOn);
        assert_eq!(f.guard.slide_tics, 4);

        let mut f = mario();
        f.input.buttons = N64Buttons(N64Buttons::Z);
        update(&mut f);
        assert_eq!(f.status.status, Status::GuardOn);
        assert_eq!(f.guard.slide_tics, 0);
    }

    #[test]
    fn guard_tilts_with_the_stick_but_a_setoff_keeps_its_angle() {
        let mut f = mario();
        f.input.buttons = N64Buttons(N64Buttons::Z);
        set_guard_on(&mut f, 0);
        assert_eq!(shield_pose(&f), Some(ShieldPose::ShieldJoint));
        set_guard(&mut f);
        assert_eq!(shield_pose(&f), Some(ShieldPose::AllJoints));
        // A slow push, so the stick does not read as a jump.
        hold_stale(&mut f, 0, 80);
        update(&mut f);
        assert_eq!(f.status.status, Status::Guard);
        assert_eq!(f.guard.angle_i, 2);
        let lr = f.facing.sign();
        set_guard_set_off(&mut f, 10.0, lr);
        hold(&mut f, 0, -80);
        update(&mut f);
        assert_eq!(f.status.status, Status::GuardSetOff);
        assert_eq!(f.guard.angle_i, 2);
        assert_eq!(shield_pose(&f), Some(ShieldPose::AllJoints));
    }

    /// `ftCommonGuardInitJoints` puts the figatree clock at `angle_f`: a
    /// tilted Guard reads the degrees into its sector, and a `GuardSetOff`
    /// holds the angle it was hit at while its setoff frames run, though its
    /// own clip plays at speed 1 (the How to Play N64 trace, RE-474).
    #[test]
    fn the_shield_angle_drives_the_guard_anim_frame() {
        let mut f = mario();
        f.input.buttons = N64Buttons(N64Buttons::Z);
        set_guard_on(&mut f, 0);
        set_guard(&mut f);
        hold_stale(&mut f, 80, 29);
        play_anim(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, Status::Guard);
        let angle = f.guard.angle_f;
        assert!((angle - 19.92).abs() < 0.05, "{angle}");
        assert_eq!(f.status.anim_frame, angle);
        let lr = f.facing.sign();
        set_guard_set_off(&mut f, 10.0, lr);
        hold(&mut f, 0, -80);
        for _ in 0..3 {
            play_anim(&mut f);
            update(&mut f);
            assert_eq!(f.status.status, Status::GuardSetOff);
            assert_eq!(f.status.anim_frame, angle);
        }
    }

    /// How to Play's N64 trace (RE-466 `n64_full.txt`, Luigi, frames
    /// 4143-4165): a 7-damage hit sets `GuardSetOff` with `vel_ground`
    /// 30.68 (15.34 setoff frames * 2); after the hitlag (4143-4149) the
    /// updates at 4150-4164 count 15 of them down, and with Z up the 16th
    /// (4165) leaves for `GuardOff`, not `Guard`.
    #[test]
    fn a_setoff_counts_its_frames_down_then_drops_the_shield_as_on_the_n64() {
        let mut f = mario();
        f.input.buttons = N64Buttons(N64Buttons::Z);
        set_guard_on(&mut f, 0);
        set_guard(&mut f);
        let lr = f.facing.sign();
        set_guard_set_off(&mut f, 7.0, lr);
        assert!((f.physics.vel_ground.x.abs() - 30.68).abs() < 1e-4);
        f.input.buttons = N64Buttons(0);
        for frame in 4150..=4164 {
            update(&mut f);
            assert_eq!(f.status.status, Status::GuardSetOff, "{frame}");
        }
        update(&mut f);
        assert_eq!(f.status.status, Status::GuardOff);
    }

    #[test]
    fn every_status_entry_counts_and_records_its_start_frame() {
        let mut f = mario();
        let entry = f.status.entry;
        set_wait(&mut f);
        set_wait(&mut f);
        assert_eq!(f.status.entry, entry.wrapping_add(2));
        assert_eq!(f.status.anim_frame_begin, 0.0);
        set_walk(&mut f, 7.0);
        assert_eq!(f.status.anim_frame_begin, 7.0);
        // `ftCommonPassSetStatusParam` callers pass frame 1.
        let mut f = mario();
        set_pass(&mut f);
        assert_eq!(f.status.anim_frame_begin, 1.0);
        // `ftCommonRebirthDownSetStatus` starts the clip at frame 100.
        f.dead.bounds = Some(rebirth_bounds());
        crate::dead::rebirth_down(&mut f, 0);
        assert_eq!(
            f.status.anim_frame_begin,
            crate::dead::REBIRTH_DOWN_FRAME_BEGIN
        );
    }

    /// `ftParamSetStickLR` turns a reversed Special N's `lr` alone: the
    /// original's facing-relative `vel_ground` keeps its value, so the
    /// port's world one turns with the fighter.
    #[test]
    fn a_reversed_special_n_turns_the_ground_velocity_with_the_fighter() {
        use ssb_engine::input::N64Buttons;
        let mut f = mario();
        f.physics.vel_ground.x = 12.0;
        hold_stale(&mut f, -80, 0);
        f.prev_input.buttons = N64Buttons::default();
        f.input.buttons = N64Buttons(N64Buttons::B);
        assert!(check_special_n(&mut f));
        assert_eq!(f.facing, crate::fighter::Facing::Left);
        assert_eq!(f.physics.vel_ground.x, -12.0);
    }

    /// `ftDonkeySpecialNLoopProcUpdate`'s cancel sets Wait from
    /// `proc_update`: Wait's `proc_interrupt` runs on the same frame, so a
    /// held stick walks at once.
    #[test]
    fn a_cancelled_giant_punch_runs_waits_interrupt_on_the_same_frame() {
        let mut f = Fighter::new(FighterKind::Donkey, 0, 3);
        f.situation = Situation::Ground;
        set_any_status(
            &mut f,
            AnyStatus::Donkey(DonkeyStatus::SpecialNLoop),
            0.0,
            StatusTiming::unknown(),
        );
        f.status.anim_frame = 0.0;
        f.status.timing.anim_speed = 1.0;
        f.donkey_special_n.cancel = true;
        hold_stale(&mut f, 80, 0);
        update_extended(&mut f);
        assert!(
            matches!(
                f.status.status,
                AnyStatus::Common(Status::WalkSlow | Status::WalkMiddle | Status::WalkFast)
            ),
            "{:?}",
            f.status.status
        );
    }

    /// The animation-end setters `ftFoxSpecialNProcUpdate`,
    /// `ftSamusSpecialLwProcUpdate`, `ftCommonAttack13ProcUpdate` (Captain's)
    /// and `ftCaptainSpecialLwProcUpdate` call from `proc_update`: Wait's
    /// `proc_interrupt` runs on the same frame, so a held stick walks at
    /// once.
    #[test]
    fn grounded_animation_ends_run_waits_interrupt_on_the_same_frame() {
        for (kind, status) in [
            (FighterKind::Fox, AnyStatus::Fox(FoxStatus::SpecialN)),
            (FighterKind::Samus, AnyStatus::Samus(SamusStatus::SpecialLw)),
            (
                FighterKind::Captain,
                AnyStatus::Captain(CaptainStatus::Attack13),
            ),
            (
                FighterKind::Captain,
                AnyStatus::Captain(CaptainStatus::SpecialLw),
            ),
        ] {
            let mut f = Fighter::new(kind, 0, 3);
            f.situation = Situation::Ground;
            set_any_status(&mut f, status, 0.0, StatusTiming::unknown());
            f.status.timing.anim_length = Some(10.0);
            f.status.clock = 10.0;
            hold_stale(&mut f, 80, 0);
            update_extended(&mut f);
            assert!(
                matches!(
                    f.status.status,
                    AnyStatus::Common(Status::WalkSlow | Status::WalkMiddle | Status::WalkFast)
                ),
                "{status:?} -> {:?}",
                f.status.status
            );
        }
    }

    /// `ftFoxSpecialLwTurnSetStatus` runs the first turn step itself: `lr`
    /// flips in the setter, the turn lasts three updates, and TopN's yaw
    /// takes four `-45°` steps from `lr * 90°` (ftfoxspeciallw.c:175-224).
    #[test]
    fn the_reflector_turn_flips_in_its_setter_and_lasts_three_updates() {
        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        f.situation = Situation::Ground;
        f.facing = Facing::Right;
        set_any_status(
            &mut f,
            AnyStatus::Fox(FoxStatus::SpecialLwLoop),
            0.0,
            StatusTiming::unknown(),
        );
        f.input.buttons = N64Buttons(N64Buttons::B);
        set_fox_special_lw_phase(&mut f, 1);
        let step = f_clc_dtor32(-(180.0 / 4.0));
        let mut yaw = f_clc_dtor32(90.0) + step;
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwTurn));
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(f.fox_special_lw.turn_frames, 3);
        assert_eq!(fox_reflector_model_yaw(&f), Some(yaw));
        for _ in 0..2 {
            update_extended(&mut f);
            yaw += step;
            assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwTurn));
            assert_eq!(f.facing, Facing::Left);
            assert_eq!(fox_reflector_model_yaw(&f), Some(yaw));
        }
        update_extended(&mut f);
        assert_eq!(f.status.status, AnyStatus::Fox(FoxStatus::SpecialLwLoop));
        assert_eq!(f.facing, Facing::Left);
        assert_eq!(fox_reflector_model_yaw(&f), None);
        assert_eq!(crate::slope_contour::topn_yaw(&f), -f_clc_dtor32(90.0));
    }

    /// `ftParamSetStickLR`, `ftFoxSpecialLwTurnDecTurnFrames` and
    /// `ftKirbySpecialNWaitUpdateLR` write `lr` alone: the port's world
    /// ground velocity turns with the fighter.
    #[test]
    fn lr_writes_alone_reverse_the_ground_velocity() {
        let mut f = mario();
        f.facing = Facing::Right;
        f.physics.vel_ground.x = 12.0;
        hold_stale(&mut f, -80, 0);
        set_stick_lr(&mut f);
        assert_eq!((f.facing, f.physics.vel_ground.x), (Facing::Left, -12.0));

        let mut f = Fighter::new(FighterKind::Fox, 0, 3);
        f.situation = Situation::Ground;
        set_any_status(
            &mut f,
            AnyStatus::Fox(FoxStatus::SpecialLwTurn),
            0.0,
            StatusTiming::unknown(),
        );
        f.facing = Facing::Right;
        f.fox_special_lw.turned = false;
        f.fox_special_lw.turn_frames = 3;
        f.input.buttons = N64Buttons(N64Buttons::B);
        f.physics.vel_ground.x = 12.0;
        update_extended(&mut f);
        assert_eq!((f.facing, f.physics.vel_ground.x), (Facing::Left, -12.0));

        let mut f = Fighter::new(FighterKind::Kirby, 0, 3);
        f.situation = Situation::Ground;
        set_any_status(
            &mut f,
            AnyStatus::Kirby(KirbyStatus::SpecialNTurn),
            0.0,
            StatusTiming::unknown(),
        );
        f.status.timing.anim_length = Some(10.0);
        f.status.clock = 10.0;
        f.facing = Facing::Right;
        f.physics.vel_ground.x = 12.0;
        update_extended(&mut f);
        assert_eq!((f.facing, f.physics.vel_ground.x), (Facing::Left, -12.0));
    }

    /// `ftFoxSpecialLwHitSetStatus` and `ftNessSpecialLwProcAbsorb` write
    /// `lr` alone; their ground statuses keep the friction-decayed
    /// `vel_ground`, which the port holds in world space.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn reflect_and_absorb_turns_reverse_the_ground_velocity() {
        let mut fox = Fighter::new(FighterKind::Fox, 0, 3);
        set_wait(&mut fox);
        fox.facing = Facing::Right;
        fox.physics.vel_ground.x = 12.0;
        fox.hits.reflect_lr = -1.0;
        crate::combat::proc_params(&mut fox);
        assert_eq!(fox.status.status, AnyStatus::Fox(FoxStatus::SpecialLwHit));
        assert_eq!(
            (fox.facing, fox.physics.vel_ground.x),
            (Facing::Left, -12.0)
        );

        let mut ness = Fighter::new(FighterKind::Ness, 0, 3);
        set_wait(&mut ness);
        ness.facing = Facing::Right;
        ness.physics.vel_ground.x = 12.0;
        crate::ness::proc_absorb(&mut ness, -1.0);
        assert_eq!(
            ness.status.status,
            AnyStatus::Ness(NessStatus::SpecialLwHit)
        );
        assert_eq!(
            (ness.facing, ness.physics.vel_ground.x),
            (Facing::Left, -12.0)
        );
    }

    fn walks(f: &Fighter) -> bool {
        matches!(
            f.status.status,
            AnyStatus::Common(Status::WalkSlow | Status::WalkMiddle | Status::WalkFast)
        )
    }

    /// Timer-driven Waits set from a `proc_update` (`ftCommonReboundProcUpdate`,
    /// `ftCommonFuraFuraProcUpdate`, `ftCommonFuraSleepProcUpdate`,
    /// `ftCommonCliffCommon2ProcUpdate`, `ftSamusSpecialNLoopProcUpdate`,
    /// `ftKirbyCopySamusSpecialNLoopProcUpdate`): Wait's `proc_interrupt` runs
    /// on the same frame, so a held stick walks at once.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn timer_driven_waits_run_waits_interrupt_on_the_same_frame() {
        let mut f = mario();
        set_status(&mut f, Status::Rebound, 0.0, StatusTiming::unknown());
        f.reaction.rebound_timer = 1.0;
        hold_stale(&mut f, 80, 0);
        update(&mut f);
        assert!(walks(&f), "Rebound -> {:?}", f.status.status);

        for status in [Status::FuraFura, Status::FuraSleep] {
            let mut f = mario();
            set_status(&mut f, status, 0.0, StatusTiming::unknown());
            f.grab.breakout_wait = 1;
            hold_stale(&mut f, 80, 0);
            update(&mut f);
            assert!(walks(&f), "{status:?} -> {:?}", f.status.status);
        }

        let mut f = mario();
        set_status(
            &mut f,
            Status::CliffClimbQuick2,
            0.0,
            StatusTiming::unknown(),
        );
        f.status.timing.anim_length = Some(10.0);
        f.status.clock = 10.0;
        hold_stale(&mut f, 80, 0);
        update(&mut f);
        assert!(walks(&f), "CliffClimbQuick2 -> {:?}", f.status.status);

        let mut f = Fighter::new(FighterKind::Samus, 0, 3);
        f.situation = Situation::Ground;
        set_any_status(
            &mut f,
            AnyStatus::Samus(SamusStatus::SpecialNLoop),
            0.0,
            StatusTiming::unknown(),
        );
        f.samus.charge_int = 1;
        f.samus.charge_level = crate::samus::CHARGE_MAX - 1;
        hold_stale(&mut f, 80, 0);
        update(&mut f);
        assert!(walks(&f), "Samus charge -> {:?}", f.status.status);

        let mut f = Fighter::new(FighterKind::Kirby, 0, 3);
        f.situation = Situation::Ground;
        set_any_status(
            &mut f,
            AnyStatus::Kirby(KirbyStatus::CopySamusSpecialNLoop),
            0.0,
            StatusTiming::unknown(),
        );
        f.kirby.copy.samus_charge_int = 1;
        f.kirby.copy.samus_charge_level = crate::kirby_copy::CHARGE_MAX - 1;
        hold_stale(&mut f, 80, 0);
        update(&mut f);
        assert!(walks(&f), "Kirby Samus charge -> {:?}", f.status.status);
    }

    /// `ftCommonRebirthWaitProcUpdate` sets Fall from `proc_update`:
    /// `ftCommonFallProcInterrupt` runs on the same frame, so a pressed A
    /// starts the aerial at once.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn rebirth_fall_runs_falls_interrupt_on_the_same_frame() {
        let mut f = airborne_mario();
        set_status(&mut f, Status::RebirthWait, 0.0, StatusTiming::unknown());
        f.dead.rebirth.halo_despawn_wait = 1;
        tap_a(&mut f);
        update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Common(Status::AttackAirN));
    }

    /// `ftKirbyCopySamusSpecialNLoopProcInterrupt` and
    /// `ftKirbyCopyDonkeySpecialNLoopProcInterrupt` roll on a smashed stick
    /// (`ftCommonEscapeGetStatus`), as the fighters' own loops do.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kirby_copy_charge_loops_roll_on_a_smashed_stick() {
        for loop_status in [
            KirbyStatus::CopySamusSpecialNLoop,
            KirbyStatus::CopyDonkeySpecialNLoop,
        ] {
            let mut f = Fighter::new(FighterKind::Kirby, 0, 3);
            f.situation = Situation::Ground;
            f.facing = Facing::Right;
            set_any_status(
                &mut f,
                AnyStatus::Kirby(loop_status),
                0.0,
                StatusTiming::unknown(),
            );
            f.kirby.copy.samus_charge_int = crate::kirby_copy::CHARGE_INT;
            f.kirby.copy.samus_charge_shot = true;
            hold(&mut f, 80, 0);
            update(&mut f);
            assert_eq!(
                f.status.status,
                AnyStatus::Common(Status::EscapeF),
                "{loop_status:?}"
            );
            // `ftKirbyCopySamusSpecialNDestroyChargeShot` on the Samus roll.
            assert_eq!(
                f.kirby.copy.samus_charge_shot,
                loop_status != KirbyStatus::CopySamusSpecialNLoop
            );
        }
    }
}
