//! Captain Falcon's extended statuses (`ftcaptainspecial{n,hi,lw}.c` and
//! `ftcommonattack100.c`). Motion-event frames are from file 235 (US).

use ssb_engine::input::N64Buttons;
use ssb_engine::math::{sin_cos, sy_arc_tan2, Vec2, Vec3};

use crate::fighter::Fighter;
use crate::fteffect;
use crate::grab::GrabEvent;
use crate::physics;
use crate::status::{self, AnyStatus, CaptainStatus, StatusTiming};

const PUNCH_VEL_BASE: f32 = 65.0;
const PUNCH_VEL_MUL: f64 = 0.92;
const DIVE_DRIFT: f32 = 0.72;
const DIVE_LANDING_LAG: f32 = 0.65;
const DIVE_AIR_ACCEL_MUL: f32 = 1.1;
const DIVE_AIR_SPEED_MUL: f32 = 0.8;
const DIVE_TURN_STICK_MIN: i32 = 18;

/// `dCaptainMainMotion_0x1C54`: the Falcon Dive victim knockback and the
/// damage-release descriptor if Captain is hit while holding.
pub use crate::grab::throw_descs::CAPTAIN_DIVE as DIVE_THROW;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CaptainState {
    pub rapid_is_anim_end: bool,
    pub rapid_is_goto_loop: bool,
    pub kick_scale: f32,
    pub kick_hit_count: u8,
    pub dive_vel: Vec3,
    pub dive_turn_done: bool,
    pub dive_cliff_wait: u8,
    /// Grounded Falcon Dive victim's TopN, held still during the catch.
    pub dive_target_pos: Option<Vec3>,
    pub dive_target_kind: Option<crate::fighter::FighterKind>,
    /// The `efManagerCaptainFalconPunchMakeEffect` flame: how many
    /// `gcPlayAnimAll` calls it has run. Presentation only; read it through
    /// [`punch_effect_ticks`], which drops it once the status ends.
    pub punch_effect: Option<u16>,
    /// The `efManagerCaptainFalconKickMakeEffect` flame's played frames;
    /// read it through [`kick_effect_ticks`].
    pub kick_effect: Option<u16>,
    /// The flame was made in `SpecialAirLw`, which tilts it by
    /// `-lr * 60` degrees about Z.
    pub kick_effect_air: bool,
}

impl Default for CaptainState {
    fn default() -> Self {
        Self {
            rapid_is_anim_end: false,
            rapid_is_goto_loop: false,
            kick_scale: 1.0,
            kick_hit_count: 0,
            dive_vel: Vec3::ZERO,
            dive_turn_done: false,
            dive_cliff_wait: 15,
            dive_target_pos: None,
            dive_target_kind: None,
            punch_effect: None,
            kick_effect: None,
            kick_effect_air: false,
        }
    }
}

fn set(f: &mut Fighter, s: CaptainStatus, frame: f32, length: f32) {
    status::set_any_status(
        f,
        AnyStatus::Captain(s),
        frame,
        StatusTiming::frames(length),
    );
}

/// `JabLoop` figatree cycle (N64 trace, RE-513: the flag 1 at frame 37 of
/// one cycle and frame 6 of the next are 9 frames apart).
pub const RAPID_LOOP_LENGTH: f32 = 40.0;
/// The script's `WaitAsync(4, 12, 20, 28, 35)` each run a subroutine with a
/// `Wait(2)` before `SetFlag1`, so flag 1 is set at these frames (N64 trace,
/// RE-513).
pub const RAPID_FLAG1_FRAMES: [f32; 5] = [6.0, 14.0, 22.0, 30.0, 37.0];

pub fn set_attack100_start(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    set(f, CaptainStatus::Attack100Start, 0.0, 6.0);
    // `ftCommonAttack100StartSetStatus` plays the first frame (RE-474).
    status::play_anim_events(f);
    f.captain.rapid_is_anim_end = false;
    f.captain.rapid_is_goto_loop = false;
    f.motion_script.flags[1] = 0;
    f.motion_script.flags[2] = 0;
}

fn set_attack100_loop(f: &mut Fighter) {
    set(f, CaptainStatus::Attack100Loop, 0.0, RAPID_LOOP_LENGTH);
    // `ftCommonAttack100LoopProcUpdate` calls `ftParamSetMotionID` at the
    // start of every loop, so each cycle is a new motion.
    f.set_motion_id(crate::stale::MotionAttackId::Attack100);
    f.stats.restart();
}

/// The motion script's clock passing `at` this play: the status clock,
/// which runs on past the figatree's end (RE-474).
fn crossed(f: &Fighter, at: f32) -> bool {
    f.status.clock >= at && f.status.clock - f.status.timing.anim_speed < at
}

/// `ftCaptainSpecialNSetStatus`: the first frame plays before the vars'
/// reset (RE-474).
pub fn set_special_n(f: &mut Fighter) {
    set(f, CaptainStatus::SpecialN, 0.0, 90.0);
    status::play_anim_events(f);
    init_special_n(f);
    fteffect::set_lag_pauses_effects(f);
}

/// `ftCaptainSpecialAirNSetStatus`.
pub fn set_special_air_n(f: &mut Fighter) {
    set(f, CaptainStatus::SpecialAirN, 0.0, 90.0);
    status::play_anim_events(f);
    init_special_n(f);
    fteffect::set_lag_pauses_effects(f);
}

/// `ftCaptainSpecialNInitStatusVars`. `ftMainSetStatus` with
/// `FTSTATUS_PRESERVE_NONE` has already stopped any flame.
fn init_special_n(f: &mut Fighter) {
    f.captain.punch_effect = None;
    f.motion_script.flags[..3].fill(0);
}

/// `ftCaptainSpecialNUpdateEffect`, from both Falcon Punches'
/// `proc_physics`. Script flag 0 goes to 1 at motion frame 42, which makes
/// the flame (`is_effect_attach`), and again at frame 55, which stops it
/// (`ftParamProcStopEffect`).
fn update_punch_effect(f: &mut Fighter) {
    if f.captain.punch_effect.is_none() {
        if f.motion_script.flags[0] == 1 {
            // The effect's own update plays its animation once on the
            // frame it is made.
            f.captain.punch_effect = Some(1);
            f.is_effect_attach = true;
            f.motion_script.flags[0] = 0;
        }
    } else if f.motion_script.flags[0] == 1 {
        f.captain.punch_effect = None;
        fteffect::stop_attached(f);
        f.motion_script.flags[0] = 2;
    }
}

/// The Falcon Punch flame's played animation frames, while it exists.
///
/// `ftMainSetStatus` stops it on any status change except the
/// `SpecialN`/`SpecialAirN` switches, which pass `FTSTATUS_PRESERVE_EFFECT`.
pub fn punch_effect_ticks(f: &Fighter) -> Option<u16> {
    f.captain.punch_effect.filter(|_| {
        matches!(
            f.status.status,
            AnyStatus::Captain(CaptainStatus::SpecialN | CaptainStatus::SpecialAirN)
        )
    })
}

/// `efManagerCaptainFalconPunchMakeEffect`'s `rotate.y`: `lr * -90`
/// degrees.
pub fn punch_effect_rotate_y(f: &Fighter) -> f32 {
    f.facing.sign() * (-90.0f32).to_radians()
}

/// `efManagerCaptainFalconPunchMakeEffect`'s attach joint for Captain
/// (`fp->joints[16]`); Kirby's copy uses joint 30.
pub const PUNCH_EFFECT_JOINT: u8 = 16;

/// `ftCaptainSpecialLwSetStatus`: `ftMainSetStatus` runs `proc_status`
/// (the vars' reset), then the first frame plays (RE-474).
pub fn set_special_lw(f: &mut Fighter) {
    set(f, CaptainStatus::SpecialLw, 0.0, 85.0);
    init_special_lw(f);
    status::play_anim_events(f);
    fteffect::set_lag_pauses_effects(f);
}

/// `ftCaptainSpecialAirLwSetStatus`.
pub fn set_special_air_lw(f: &mut Fighter) {
    set(f, CaptainStatus::SpecialAirLw, 0.0, 50.0);
    init_special_lw(f);
    status::play_anim_events(f);
    fteffect::set_lag_pauses_effects(f);
}

/// `ftCaptainSpecialLwProcStatus`. `ftMainSetStatus` with
/// `FTSTATUS_PRESERVE_NONE` has already stopped any flame.
fn init_special_lw(f: &mut Fighter) {
    f.captain.kick_scale = 1.0;
    f.captain.kick_hit_count = 0;
    f.captain.kick_effect = None;
    f.motion_script.flags = [0; 4];
}

/// `ftCaptainSpecialLwUpdateEffect`, from the `SpecialLw`, `SpecialLwAir`
/// and `SpecialAirLw` `proc_physics`. Both kicks run one script: flag 2 goes
/// to 1 at motion frame 12, which makes the flame, and to 2 at frame 32,
/// which stops it.
fn update_kick_effect(f: &mut Fighter) {
    if f.captain.kick_effect.is_none() {
        if f.motion_script.flags[2] == 1 {
            // Made with one `gcPlayAnimAll`, as the Falcon Punch flame.
            f.captain.kick_effect = Some(1);
            f.is_effect_attach = true;
            f.captain.kick_effect_air =
                f.status.status == AnyStatus::Captain(CaptainStatus::SpecialAirLw);
            f.motion_script.flags[2] = 0;
        }
    } else if f.motion_script.flags[2] == 2 {
        f.captain.kick_effect = None;
        fteffect::stop_attached(f);
        f.motion_script.flags[2] = 0;
    }
}

/// The Falcon Kick flame's played animation frames, while it exists. Only
/// the `SpecialLw` to `SpecialLwAir` switch passes
/// `FTSTATUS_PRESERVE_EFFECT`.
pub fn kick_effect_ticks(f: &Fighter) -> Option<u16> {
    f.captain.kick_effect.filter(|_| {
        matches!(
            f.status.status,
            AnyStatus::Captain(
                CaptainStatus::SpecialLw
                    | CaptainStatus::SpecialLwAir
                    | CaptainStatus::SpecialAirLw
            )
        )
    })
}

/// `efManagerCaptainFalconKickMakeEffect`'s root `rotate`: `lr * 90`
/// degrees about Y, and `-lr * 60` about Z when made in `SpecialAirLw`.
pub fn kick_effect_rotate(f: &Fighter) -> [f32; 3] {
    let lr = f.facing.sign();
    let z = if f.captain.kick_effect_air {
        -lr * 60.0f32.to_radians()
    } else {
        0.0
    };
    [0.0, lr * 90.0f32.to_radians(), z]
}

/// `efManagerCaptainFalconKickMakeEffect`'s attach joint,
/// `fp->joints[23]`.
pub const KICK_EFFECT_JOINT: u8 = 23;

/// `ftCaptainSpecialHiSetStatus`: `proc_status` and the catch params, then
/// the first frame plays (RE-474).
pub fn set_special_hi(f: &mut Fighter) {
    // Grounded Falcon Dive first enters air, and spends every jump.
    f.become_airborne();
    set(f, CaptainStatus::SpecialHi, 0.0, 65.0);
    init_special_hi(f);
    status::play_anim_events(f);
}

/// `ftCaptainSpecialAirHiSetStatus`.
pub fn set_special_air_hi(f: &mut Fighter) {
    f.become_airborne();
    set(f, CaptainStatus::SpecialAirHi, 0.0, 65.0);
    init_special_hi(f);
    status::play_anim_events(f);
}

/// `ftCaptainSpecialHiProcStatus` and `ftCaptainSpecialHiSetCatchParams`.
fn init_special_hi(f: &mut Fighter) {
    f.physics.jumps_used = f.attributes.jumps_max;
    f.captain.dive_vel = Vec3::ZERO;
    f.captain.dive_turn_done = false;
    f.captain.dive_cliff_wait = 15;
    f.captain.dive_target_pos = None;
    f.captain.dive_target_kind = None;
    f.grab.is_catchstatus = true;
    f.grab.throw_desc = Some(*DIVE_THROW);
}

/// `ftCaptainSpecialHiProcMap` (`ftcaptainspecialhi.c:107-116`): falling
/// with flag 2 (`dive_cliff_wait`, 15 at the start) still up, the pass is
/// `mpCommonProcFighterProject` only (no ledge, no landing) and flag 2
/// counts down after it; rising frames never count it.
pub(crate) fn special_hi_projects(f: &Fighter) -> bool {
    matches!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi)
    ) && f.physics.vel_air.y < 0.0
        && f.captain.dive_cliff_wait != 0
}

pub fn dive_searching(f: &Fighter) -> bool {
    matches!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi)
    ) && (13.0..45.0).contains(&f.status.clock)
}

pub fn dive_catch(f: &mut Fighter, held: &Fighter) {
    set(f, CaptainStatus::SpecialHiCatch, 0.0, 16.0);
    // `ftCaptainSpecialHiProcCatch` plays the first frame (RE-474).
    status::play_anim_events(f);
    f.grab.capture_immune_mask = crate::grab::catch_kind::ALL;
    f.grab.is_catchstatus = false;
    f.grab.catch = Some(held.port);
    f.grab.catch_kind = Some(held.kind);
    // `ftCaptainSpecialHiProcCatch`: a grounded victim runs first.
    f.grab.is_catch_or_capture = held.is_grounded();
    f.captain.dive_target_pos = held.is_grounded().then_some(held.pos);
    f.captain.dive_target_kind = Some(held.kind);
    f.grab.send(GrabEvent::CaptureCaptain);
    physics::stop_all(&mut f.physics);
}

fn dive_throw(f: &mut Fighter) {
    set(f, CaptainStatus::SpecialHiThrow, 0.0, 60.0);
    // `ftCaptainSpecialHiThrowSetStatus` plays the first frame (RE-474).
    status::play_anim_events(f);
    f.grab.capture_immune_mask = crate::grab::catch_kind::NONE;
    if f.grab.catch.take().is_some() {
        f.grab.send(GrabEvent::Release {
            lr: f.facing.sign(),
            script_id: None,
            desc: DIVE_THROW[0],
            shield_catch: false,
            staled: crate::grab::StaledThrow::of(f, DIVE_THROW[0].damage),
        });
    }
    f.grab.catch_kind = None;
    f.captain.dive_target_pos = None;
    f.captain.dive_target_kind = None;
}

/// `ftCaptainSpecialLwProcHit`: each of the first six contact callbacks halves
/// the air velocity multiplier. The source scales `vel_air` even on ground,
/// after the transfer: the grounded step slows ([`ground_step_scale`]) while
/// `vel_ground` itself is unaffected. Only `ftCaptainSpecialLwSetStatus`
/// installs it (`ftcaptainspeciallw.c:242-243`): `SpecialLwAir`
/// (`ftCaptainSpecialLwAirSetStatus`, `:210-222`) runs `ftMainSetStatus`,
/// which clears `proc_hit`/`proc_shield` (`ftmain.c:4811-4812`), and sets
/// neither back.
pub fn on_kick_hit(f: &mut Fighter) {
    if f.status.status == AnyStatus::Captain(CaptainStatus::SpecialLw)
        && f.captain.kick_hit_count < 6
    {
        f.captain.kick_hit_count += 1;
        f.captain.kick_scale /= 2.0;
    }
}

/// `ftCaptainSpecialLwDecideMapCollide`'s ground probe: once the script's
/// `SetFlag3(1)` (motion frame 36) runs, `mpCommonProcFighterOnEdge` stops
/// the kick at the floor's edge instead of `mpCommonProcFighterOnFloor`.
/// `SpecialLwAir` shares it (`ftCaptainSpecialLwAirProcMap`,
/// `ftcaptainspeciallw.c:170`) once a landing grounds it.
pub(crate) fn special_lw_stops_at_edge(f: &Fighter) -> bool {
    matches!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir)
    ) && f.motion_script.flags[3] != 0
}

/// `ftCaptainSpecialLwProcMap` after `ftCaptainSpecialLwDecideMapCollide`
/// (the ground or air map step that calls this): the wall rebound, else the
/// air switch. The script sets flag 1 to 1 at motion frame 12 and to 2 at
/// frame 32.
pub(crate) fn special_lw_proc_map(f: &mut Fighter) -> bool {
    if f.status.status != AnyStatus::Captain(CaptainStatus::SpecialLw) {
        return false;
    }
    special_lw_bound_check_goto(f) || special_lw_air_check_air_goto(f)
}

/// `ftCaptainSpecialLwBoundCheckGoto`.
fn special_lw_bound_check_goto(f: &mut Fighter) -> bool {
    if f.motion_script.flags[1] != 1
        || (f.map_contacts.left_wall.is_none() && f.map_contacts.right_wall.is_none())
    {
        return false;
    }
    f.become_airborne();
    set(f, CaptainStatus::SpecialLwBound, 0.0, 30.0);
    f.motion_script.flags[1] = 0;
    true
}

/// `ftCaptainSpecialLwAirCheckAirGoto`: flag 1 at 2 is a one-pass pulse.
/// Airborne in this same map pass (the ground probe just lost the floor,
/// or the kick left it earlier), the kick switches to `SpecialLwAir`;
/// still grounded, the flag is only cleared.
fn special_lw_air_check_air_goto(f: &mut Fighter) -> bool {
    if f.motion_script.flags[1] != 2 {
        return false;
    }
    let switched = !f.is_grounded();
    if switched {
        // `ftCaptainSpecialLwAirSetStatus`: TopN keeps the floor's roll
        // through `ftMainSetStatus`, and TransN takes it, so
        // `ftPhysicsGetAirVelTransN` turns the kick's run by it.
        let roll = f.topn_rotate_z;
        set(f, CaptainStatus::SpecialLwAir, 0.0, 30.0);
        fteffect::set_lag_pauses_effects(f);
        f.topn_rotate_z = roll;
        f.root_motion.rotate_z = roll;
        f.pose_writes.transn_rotate_z = Some(roll);
    }
    f.motion_script.flags[1] = 0;
    switched
}

/// `efManagerNoEjectProcUpdate` on the Falcon Punch and Falcon Kick flames:
/// [`Fighter`]'s update calls this in hitlag too, where
/// `ftParamProcPauseEffect` holds them while `proc_lagstart` is set.
pub fn tick_effects(f: &mut Fighter) {
    if fteffect::effects_held(f) {
        return;
    }
    if punch_effect_ticks(f).is_some() {
        f.captain.punch_effect = f.captain.punch_effect.map(|t| t.saturating_add(1));
    }
    if kick_effect_ticks(f).is_some() {
        f.captain.kick_effect = f.captain.kick_effect.map(|t| t.saturating_add(1));
    }
}

pub fn update(f: &mut Fighter) {
    let AnyStatus::Captain(current) = f.status.status else {
        return;
    };
    tick_effects(f);
    match current {
        // The battle entry runs in `crate::appear`.
        CaptainStatus::AppearRStart
        | CaptainStatus::AppearLStart
        | CaptainStatus::AppearREnd
        | CaptainStatus::AppearLEnd => {}
        CaptainStatus::Attack13 => {
            status::rapid_input(f);
            if f.motion_script.flags[1] != 0 && f.attack1.rapid_requested {
                set_attack100_start(f);
            } else if f.status.animation_ended() {
                // `ftCommonAttack13ProcUpdate`'s `ftAnimEndSetWait`: Wait's
                // interrupt runs on this frame.
                status::anim_end_set_wait(f);
            }
        }
        CaptainStatus::Attack100Start => {
            if f.status.animation_ended() {
                set_attack100_loop(f);
            }
        }
        CaptainStatus::Attack100Loop => {
            if f.status.animation_ended() {
                f.captain.rapid_is_anim_end = true;
            }
            let flag = RAPID_FLAG1_FRAMES.into_iter().any(|at| crossed(f, at));
            if flag {
                if f.captain.rapid_is_anim_end && !f.captain.rapid_is_goto_loop {
                    set(f, CaptainStatus::Attack100End, 0.0, 9.0);
                    return;
                }
                // `else if (ftCommonGetCheckInterruptCommon() == FALSE)`: an item in
                // reach is picked up instead (RE-513).
                if crate::item_throw::check_get(f) {
                    return;
                }
                f.captain.rapid_is_goto_loop = false;
            }
            if f.status.animation_ended() {
                set_attack100_loop(f);
            }
            let taps = f.button_tap();
            let releases = f.button_release();
            if taps.contains(N64Buttons::A) || releases.contains(N64Buttons::A) {
                f.captain.rapid_is_goto_loop = true;
            }
        }
        CaptainStatus::Attack100End | CaptainStatus::SpecialN | CaptainStatus::SpecialLwLanding => {
            if f.status.animation_ended() {
                status::anim_end_set_wait(f);
            }
        }
        CaptainStatus::SpecialAirN
        | CaptainStatus::SpecialAirLw
        | CaptainStatus::SpecialLwBound
        | CaptainStatus::SpecialHiThrow => {
            if f.status.animation_ended() {
                status::anim_end_set_fall(f);
            }
        }
        // `ftCaptainSpecialLwProcUpdate`; the air switch is in `proc_map`
        // ([`special_lw_proc_map`]).
        CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir => {
            if f.status.animation_ended() {
                // `ftCaptainSpecialLwDecideSetEndStatus` from `proc_update`:
                // Wait's or Fall's interrupt runs on this frame.
                status::anim_end_set_wait_or_fall(f);
            }
        }
        CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi => {
            if !f.captain.dive_turn_done && f.status.clock >= 13.0 {
                f.captain.dive_turn_done = true;
                if (f.input.stick_x as i32).abs() > DIVE_TURN_STICK_MIN {
                    f.facing = if f.input.stick_x < 0 {
                        crate::fighter::Facing::Left
                    } else {
                        crate::fighter::Facing::Right
                    };
                    // `fp->joints[nFTPartsJointTopN]->rotate.vec.f.y`.
                    f.topn_lr = f.facing.sign();
                }
            }
            if f.status.animation_ended() {
                f.grab.is_catchstatus = false;
                status::set_fall_special(f, DIVE_DRIFT, true, true, DIVE_LANDING_LAG, false);
            }
        }
        CaptainStatus::SpecialHiCatch => {
            if f.status.animation_ended() {
                dive_throw(f);
            }
        }
    }
}

/// The scale on the grounded step: `ftCaptainSpecialLwProcPhysics` runs
/// `syVectorScale3D(&vel_air, vel_scale)` after `ftPhysicsApplyGroundVelTransN`'s
/// transfer as well (`ftcaptainspeciallw.c:97`), so each kick hit slows the
/// grounded Falcon Kick too.
pub fn ground_step_scale(f: &Fighter) -> f32 {
    if matches!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir)
    ) {
        f.captain.kick_scale
    } else {
        1.0
    }
}

pub fn apply_ground_physics(f: &mut Fighter) -> bool {
    match f.status.status {
        // `ftcaptainstatus.h`: the jab's third hit and the rapid jab are
        // `ftPhysicsApplyGroundVelTransN`.
        AnyStatus::Captain(
            CaptainStatus::Attack13
            | CaptainStatus::Attack100Start
            | CaptainStatus::Attack100Loop
            | CaptainStatus::Attack100End,
        ) => {
            physics::apply_ground_vel_transn(
                &mut f.physics,
                f.root_motion,
                f.topn_lr,
                f.attributes.size,
            );
            true
        }
        AnyStatus::Captain(
            CaptainStatus::SpecialN
            | CaptainStatus::SpecialLw
            | CaptainStatus::SpecialLwAir
            | CaptainStatus::SpecialLwLanding,
        ) => {
            if f.status.status == AnyStatus::Captain(CaptainStatus::SpecialN) {
                update_punch_effect(f);
            }
            // `ftCaptainSpecialLwProcPhysics` (both kick statuses): on the
            // ground, TopN takes the floor's roll first.
            if matches!(
                f.status.status,
                AnyStatus::Captain(CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir)
            ) {
                let normal = f.floor.map_or(Vec2::new(0.0, 1.0), |s| s.normal);
                f.topn_rotate_z = -sy_arc_tan2(normal.x, normal.y);
            }
            physics::apply_ground_vel_transn(
                &mut f.physics,
                f.root_motion,
                f.topn_lr,
                f.attributes.size,
            );
            // `ftCaptainSpecialLwProcPhysics` updates the flame last.
            if matches!(
                f.status.status,
                AnyStatus::Captain(CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir)
            ) {
                update_kick_effect(f);
            }
            true
        }
        _ => false,
    }
}

pub fn apply_air_physics(f: &mut Fighter) -> bool {
    let AnyStatus::Captain(current) = f.status.status else {
        return false;
    };
    match current {
        // `ftCaptainSpecialAirNProcPhysics`: `FalconPunchAir` sets flags 1
        // and 2 to 1 at frame 40 and flag 2 to 2 at 55. Flag 1 launches once
        // and is consumed; flag 2 picks the physics. A punch switched in
        // from the ground keeps the ground script's flags (neither the
        // switch nor `ftMainUpdateMotionEventsForward` touches them), so
        // one that left the ground after frame 40 never launches.
        CaptainStatus::SpecialAirN => {
            if f.motion_script.flags[1] != 0 {
                f.motion_script.flags[1] = 0;
                let y = i32::from(f.input.stick_y);
                // `ftCaptainSpecialNGetAngle` (ftcaptainspecialn.c:50):
                // `F_CLC_DTOR32((temp_stick_y * 30) / 40.0F)`.
                let mut t = (y.abs().min(50) - 10).max(0);
                if y < 0 {
                    t = -t;
                }
                let angle = ssb_engine::math::f_clc_dtor32((t * 30) as f32 / 40.0);
                let (sin, cos) = sin_cos(angle);
                f.physics.vel_air.y = sin * PUNCH_VEL_BASE;
                f.physics.vel_air.x = cos * f.facing.sign() * PUNCH_VEL_BASE;
            }
            update_punch_effect(f);
            match f.motion_script.flags[2] {
                // `ftPhysicsApplyAirVelFriction`.
                0 => {
                    if f.physics.is_fastfall {
                        physics::apply_fast_fall(&mut f.physics, &f.attributes);
                    } else {
                        physics::apply_gravity_default(&mut f.physics, &f.attributes);
                    }
                    if !physics::check_clamp_air_vel_x_dec(
                        &mut f.physics,
                        f.attributes.air_speed_max_x,
                    ) {
                        physics::apply_air_friction(&mut f.physics, &f.attributes);
                    }
                }
                // `FTCAPTAIN_FALCONPUNCH_VEL_MUL` is a double literal: the
                // product rounds once, from f64 (Kirby's copy uses a single).
                1 => {
                    f.physics.vel_air.y = (f64::from(f.physics.vel_air.y) * PUNCH_VEL_MUL) as f32;
                    f.physics.vel_air.x = (f64::from(f.physics.vel_air.x) * PUNCH_VEL_MUL) as f32;
                }
                // `ftPhysicsApplyAirVelDriftFastFall`.
                2 => {
                    status::check_set_fast_fall(f);
                    if f.physics.is_fastfall {
                        physics::apply_fast_fall(&mut f.physics, &f.attributes);
                    } else {
                        physics::apply_gravity_default(&mut f.physics, &f.attributes);
                    }
                    physics::apply_air_drift(&mut f.physics, &f.attributes, f.input.stick_x);
                }
                _ => {}
            }
        }
        CaptainStatus::SpecialLw
        | CaptainStatus::SpecialLwAir
        | CaptainStatus::SpecialAirLw
        | CaptainStatus::SpecialLwBound
        | CaptainStatus::SpecialHiThrow => {
            let coast = matches!(current, CaptainStatus::SpecialLw) && f.status.clock >= 36.0
                || matches!(current, CaptainStatus::SpecialLwAir) && f.status.clock >= 16.0;
            if coast {
                physics::apply_gravity_default(&mut f.physics, &f.attributes);
                if !physics::check_clamp_air_vel_x_dec(&mut f.physics, f.attributes.air_speed_max_x)
                {
                    physics::apply_air_friction(&mut f.physics, &f.attributes);
                }
            } else {
                physics::apply_air_vel_transn_all(
                    &mut f.physics,
                    f.root_motion,
                    f.facing.sign(),
                    f.attributes.size,
                );
            }
            if matches!(
                current,
                CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir
            ) {
                // `syVectorScale3D(&vel_air, vel_scale)`.
                f.physics.vel_air.x *= f.captain.kick_scale;
                f.physics.vel_air.y *= f.captain.kick_scale;
                f.physics.vel_air.z *= f.captain.kick_scale;
            }
            // `ftCaptainSpecialLwProcPhysics` updates the flame last,
            // `ftCaptainSpecialAirLwProcPhysics` first; nothing between
            // reads it.
            if matches!(
                current,
                CaptainStatus::SpecialLw
                    | CaptainStatus::SpecialLwAir
                    | CaptainStatus::SpecialAirLw
            ) {
                update_kick_effect(f);
            }
        }
        CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi => {
            f.physics.vel_air.x = f.captain.dive_vel.x;
            f.physics.vel_air.y = f.captain.dive_vel.y;
            let max = f.attributes.air_speed_max_x * DIVE_AIR_SPEED_MUL;
            if !physics::check_clamp_air_vel_x_dec(&mut f.physics, max) {
                physics::clamp_air_vel_x_stick_range(
                    &mut f.physics,
                    f.input.stick_x,
                    physics::AIRDRIFT_STICK_MIN,
                    f.attributes.air_accel * DIVE_AIR_ACCEL_MUL,
                    max,
                );
                physics::apply_air_friction(&mut f.physics, &f.attributes);
            }
            f.captain.dive_vel = f.physics.vel_air;
            physics::apply_air_vel_transn_all(
                &mut f.physics,
                f.root_motion,
                f.facing.sign(),
                f.attributes.size,
            );
            f.physics.vel_air.x += f.captain.dive_vel.x;
            f.physics.vel_air.y += f.captain.dive_vel.y;
        }
        CaptainStatus::SpecialHiCatch => {
            physics::stop_all(&mut f.physics);
            if let (Some(target), Some(kind)) =
                (f.captain.dive_target_pos, f.captain.dive_target_kind)
            {
                let offset = crate::grab::captain_offset(kind);
                let anchor = f.grab.anchor.unwrap_or(f.pos);
                let want = target + Vec3::new(offset.x * f.facing.sign(), offset.y, 0.0)
                    - (anchor - f.pos);
                let delta = want - f.pos;
                let d2 = delta.length_squared();
                f.pos += if d2 > 180.0 * 180.0 {
                    delta * (180.0 / ssb_engine::math::sqrt(d2))
                } else {
                    delta
                };
            }
        }
        _ => return false,
    }
    true
}

pub fn skips_fast_fall(status: AnyStatus) -> bool {
    matches!(status, AnyStatus::Captain(_))
}

pub fn on_ground_lost(f: &mut Fighter) -> bool {
    let AnyStatus::Captain(current) = f.status.status else {
        return false;
    };
    match current {
        CaptainStatus::SpecialN => {
            let frame = f.status.anim_frame;
            f.become_airborne();
            set(f, CaptainStatus::SpecialAirN, frame, 90.0);
            physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
            fteffect::set_lag_pauses_effects(f);
        }
        // `ftCaptainSpecialLwSetAir` from the ground probe, then the rest of
        // `ftCaptainSpecialLwProcMap` in the same pass.
        CaptainStatus::SpecialLw => {
            f.become_airborne();
            f.physics.jumps_used = 1;
            special_lw_proc_map(f);
        }
        _ => return false,
    }
    true
}

pub fn on_landing(f: &mut Fighter, y: f32) -> bool {
    let AnyStatus::Captain(current) = f.status.status else {
        return false;
    };
    match current {
        CaptainStatus::SpecialAirN => {
            let frame = f.status.anim_frame;
            f.land(y);
            set(f, CaptainStatus::SpecialN, frame, 90.0);
            fteffect::set_lag_pauses_effects(f);
        }
        CaptainStatus::SpecialAirLw => {
            f.land(y);
            set(f, CaptainStatus::SpecialLwLanding, 0.0, 45.0);
        }
        CaptainStatus::SpecialLw | CaptainStatus::SpecialLwAir | CaptainStatus::SpecialLwBound => {
            f.land(y);
            special_lw_proc_map(f);
        }
        CaptainStatus::SpecialHi | CaptainStatus::SpecialAirHi => {
            if f.physics.vel_air.y < 0.0 && f.captain.dive_cliff_wait == 0 {
                f.land(y);
                status::set_landing(f);
            } else {
                f.pos.y = y;
                f.floor = None;
            }
        }
        CaptainStatus::SpecialHiThrow => {
            f.land(y);
            status::set_wait(f);
        }
        _ => return false,
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fighter::{FighterKind, Situation};

    fn captain() -> Fighter {
        Fighter::new(FighterKind::Captain, 0, 4)
    }

    /// `ftCaptainSpecialAirNProcPhysics` reads the script's flags:
    /// `FalconPunchAir` launches at frame 40 and damps by the double
    /// `FTCAPTAIN_FALCONPUNCH_VEL_MUL` until flag 2 turns 2 at 55.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn punch_launches_at_script_flag_and_then_damps() {
        let mut f = captain();
        f.become_airborne();
        set_special_air_n(&mut f);
        while f.status.anim_frame < 39.0 {
            status::update(&mut f);
            apply_air_physics(&mut f);
            assert_eq!(f.motion_script.flags[2], 0);
        }
        assert!(f.physics.vel_air.x.abs() < 1.0);
        status::update(&mut f);
        apply_air_physics(&mut f);
        assert_eq!(f.status.anim_frame, 40.0);
        let launched = (65.0f64 * 0.92) as f32;
        assert_eq!(f.physics.vel_air.x, launched);
        assert_eq!(f.motion_script.flags[1], 0);
        while f.status.anim_frame < 55.0 {
            status::update(&mut f);
            apply_air_physics(&mut f);
        }
        assert_eq!(f.motion_script.flags[2], 2);
    }

    /// The double multiplier rounds once from f64, not as an f32 product.
    #[test]
    fn punch_damping_multiplies_in_double() {
        let mut f = captain();
        f.become_airborne();
        f.status.status = AnyStatus::Captain(CaptainStatus::SpecialAirN);
        f.motion_script.flags[..3].copy_from_slice(&[0, 0, 1]);
        f.physics.vel_air = Vec3::new(1.1, 7.77, 0.0);
        apply_air_physics(&mut f);
        let want = |v: f32| (f64::from(v) * 0.92) as f32;
        assert_ne!(want(1.1), 1.1f32 * 0.92f32);
        assert_eq!(f.physics.vel_air.x, want(1.1));
        assert_eq!(f.physics.vel_air.y, want(7.77));
    }

    /// `ftCaptainSpecialNSwitchStatusAir` at frame 45: the ground script
    /// never set flags 1 or 2 and the air script's fast-forward skips its
    /// own, so the punch does not launch and takes air friction until
    /// flag 2 turns 2 at 55.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn punch_off_an_edge_after_frame_40_never_launches() {
        let mut f = captain();
        f.situation = Situation::Ground;
        set_special_n(&mut f);
        while f.status.anim_frame < 45.0 {
            status::update(&mut f);
            apply_ground_physics(&mut f);
        }
        f.physics.vel_air = Vec3::new(10.0, 0.0, 0.0);
        f.floor = None;
        assert!(on_ground_lost(&mut f));
        assert_eq!(
            f.status.status,
            AnyStatus::Captain(CaptainStatus::SpecialAirN)
        );
        assert_eq!(f.motion_script.flags[1..3], [0, 0]);
        while f.status.anim_frame < 54.0 {
            let x = f.physics.vel_air.x;
            status::update(&mut f);
            apply_air_physics(&mut f);
            assert!(f.physics.vel_air.x < x, "frame {}", f.status.anim_frame);
            assert!(f.physics.vel_air.x > 0.0);
        }
        status::update(&mut f);
        apply_air_physics(&mut f);
        assert_eq!(f.status.anim_frame, 55.0);
        assert_eq!(f.motion_script.flags[2], 2);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn punch_flame_lives_from_script_frame_42_to_55() {
        let mut f = captain();
        set_special_n(&mut f);
        let mut made = None;
        let mut stopped = None;
        while f.status.status == AnyStatus::Captain(CaptainStatus::SpecialN) {
            status::update(&mut f);
            apply_ground_physics(&mut f);
            let live = punch_effect_ticks(&f).is_some();
            if live && made.is_none() {
                made = Some(f.status.anim_frame);
                assert_eq!(punch_effect_ticks(&f), Some(1));
            } else if !live && made.is_some() && stopped.is_none() {
                stopped = Some(f.status.anim_frame);
            }
        }
        assert_eq!(made, Some(42.0));
        assert_eq!(stopped, Some(55.0));
        assert_eq!(punch_effect_rotate_y(&f), (-90.0f32).to_radians());
    }

    /// Every Falcon Punch and Falcon Kick setter and switch sets
    /// `proc_lagstart = ftParamProcPauseEffect` after `ftMainSetStatus`
    /// (`ftcaptainspecialn.c:105-173`, `ftcaptainspeciallw.c:221-274`); the
    /// flames set `is_effect_attach` and their stop runs
    /// `ftParamProcStopEffect`.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn falcon_flames_attach_and_hold_through_hitlag() {
        let mut f = captain();
        set_special_n(&mut f);
        assert!(f.lag_pauses_effects && !f.is_effect_attach);
        while punch_effect_ticks(&f).is_none() {
            status::update(&mut f);
            apply_ground_physics(&mut f);
        }
        assert!(f.is_effect_attach);
        f.hitlag = 3;
        update(&mut f);
        assert_eq!(punch_effect_ticks(&f), Some(1), "held by hitlag");
        f.hitlag = 0;
        on_ground_lost(&mut f);
        assert_eq!(
            f.status.status,
            AnyStatus::Captain(CaptainStatus::SpecialAirN)
        );
        assert!(f.lag_pauses_effects && f.is_effect_attach);
        f.effects.clear();
        while punch_effect_ticks(&f).is_some() {
            status::update(&mut f);
            apply_air_physics(&mut f);
        }
        assert!(!f.is_effect_attach, "the second flag 0 stops it");
        assert!(f
            .effects
            .iter()
            .any(|e| matches!(e, crate::fteffect::FighterEffect::StopAttached)));

        for air in [false, true] {
            let mut f = captain();
            if air {
                f.become_airborne();
                set_special_air_lw(&mut f);
            } else {
                set_special_lw(&mut f);
            }
            assert!(f.lag_pauses_effects, "air {air}");
        }
        let mut f = captain();
        set_special_lw(&mut f);
        f.become_airborne();
        f.motion_script.flags[1] = 2;
        special_lw_proc_map(&mut f);
        assert_eq!(
            f.status.status,
            AnyStatus::Captain(CaptainStatus::SpecialLwAir)
        );
        assert!(f.lag_pauses_effects);
    }

    #[test]
    fn punch_flame_survives_the_air_switch_only() {
        let mut f = captain();
        set_special_n(&mut f);
        f.captain.punch_effect = Some(3);
        on_ground_lost(&mut f);
        assert_eq!(
            f.status.status,
            AnyStatus::Captain(CaptainStatus::SpecialAirN)
        );
        assert_eq!(punch_effect_ticks(&f), Some(3));
        status::set_fall(&mut f);
        assert_eq!(punch_effect_ticks(&f), None);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kick_flame_lives_from_script_frame_12_to_32() {
        for air in [false, true] {
            let mut f = captain();
            if air {
                f.become_airborne();
                set_special_air_lw(&mut f);
            } else {
                set_special_lw(&mut f);
            }
            let (mut made, mut stopped) = (None, None);
            while matches!(f.status.status, AnyStatus::Captain(_)) && stopped.is_none() {
                status::update(&mut f);
                if air {
                    apply_air_physics(&mut f);
                } else {
                    apply_ground_physics(&mut f);
                }
                let live = kick_effect_ticks(&f).is_some();
                if live && made.is_none() {
                    made = Some(f.status.anim_frame);
                    assert_eq!(kick_effect_ticks(&f), Some(1));
                } else if !live && made.is_some() {
                    stopped = Some(f.status.anim_frame);
                }
            }
            assert_eq!((made, stopped), (Some(12.0), Some(32.0)), "air {air}");
            let z = if air { -60.0f32.to_radians() } else { 0.0 };
            assert_eq!(kick_effect_rotate(&f), [0.0, 90.0f32.to_radians(), z]);
        }
    }

    /// `ftCaptainSpecialLwSetStatus` sets `proc_shield` to the same
    /// `ftCaptainSpecialLwProcHit` as `proc_hit`; `ftMainProcParams` calls it
    /// on a shield push (`ftmain.c:3935-3939`): a kick into a shield slows
    /// it too.
    #[test]
    fn a_kick_into_a_shield_halves_its_scale() {
        let mut f = captain();
        set_special_lw(&mut f);
        let scale = f.captain.kick_scale;
        f.hits.attack_shield_push = 4;
        crate::combat::proc_params(&mut f);
        assert_eq!(f.captain.kick_hit_count, 1);
        assert_eq!(f.captain.kick_scale, scale / 2.0);
    }

    /// `ftCaptainSpecialLwAirSetStatus` leaves `proc_hit` cleared: a kick
    /// that ran off the edge keeps its multiplier through later contacts.
    #[test]
    fn a_kick_off_the_edge_no_longer_halves_on_hit() {
        let mut f = captain();
        set_special_lw(&mut f);
        on_kick_hit(&mut f);
        assert_eq!(f.captain.kick_hit_count, 1);
        let scale = f.captain.kick_scale;
        f.status.status = AnyStatus::Captain(CaptainStatus::SpecialLwAir);
        on_kick_hit(&mut f);
        assert_eq!(f.captain.kick_hit_count, 1);
        assert_eq!(f.captain.kick_scale, scale);
    }

    #[test]
    fn kick_hit_scale_stops_after_six_contacts() {
        let mut f = captain();
        // Expectations below are in unit size.
        f.attributes.size = 1.0;
        set_special_lw(&mut f);
        for _ in 0..7 {
            on_kick_hit(&mut f);
        }
        assert_eq!(f.captain.kick_hit_count, 6);
        assert_eq!(f.captain.kick_scale, 1.0 / 64.0);
        f.root_motion.delta.z = 20.0;
        apply_ground_physics(&mut f);
        assert_eq!(f.physics.vel_ground.x, 20.0);
        f.become_airborne();
        apply_air_physics(&mut f);
        assert_eq!(f.physics.vel_air.x, 20.0 / 64.0);
    }

    #[test]
    fn kick_stops_using_root_motion_after_flag_zero() {
        let mut f = captain();
        // Expectations below are in unit size.
        f.attributes.size = 1.0;
        set_special_lw(&mut f);
        f.become_airborne();
        f.root_motion.delta.z = 20.0;
        f.status.set_time(35.0);
        apply_air_physics(&mut f);
        assert_eq!(f.physics.vel_air.x, 20.0);
        f.root_motion.delta.z = 100.0;
        f.status.set_time(36.0);
        apply_air_physics(&mut f);
        assert!(f.physics.vel_air.x < 20.0);
    }

    #[test]
    fn dive_catch_moves_toward_grounded_victim_only() {
        let mut f = captain();
        let mut victim = Fighter::new(FighterKind::Mario, 1, 4);
        victim.situation = crate::fighter::Situation::Ground;
        victim.pos = Vec3::new(500.0, 0.0, 0.0);
        set_special_hi(&mut f);
        dive_catch(&mut f, &victim);
        apply_air_physics(&mut f);
        assert!(f.pos.x > 0.0 && f.pos.x <= 180.0);

        let mut airborne = captain();
        victim.become_airborne();
        set_special_hi(&mut airborne);
        dive_catch(&mut airborne, &victim);
        apply_air_physics(&mut airborne);
        assert_eq!(airborne.pos, Vec3::ZERO);
    }
}
