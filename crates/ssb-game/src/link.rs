//! Link's own statuses: `ftlinkspecialn.c` (Boomerang), `ftlinkspecialhi.c`
//! (Spin Attack), `ftlinkspeciallw.c` (Bomb), the jab finisher and the
//! rapid jab (`ftcommonattack1.c`, `ftcommonattack100.c`), with the motion
//! script events from `relocData/224_LinkMainMotion.c` (US).
//!
//! Callbacks run in the source order: `proc_update` ([`update`]), then
//! `proc_physics` ([`apply_air_physics`], or ground friction), then
//! `proc_map` ([`on_ground_lost`] / [`on_landing`]).
//!
//! The Boomerang is a match-owned weapon (`crate::weapon`). The pool reports
//! back through [`crate::weapon::WeaponPool::sync_owner`], which keeps
//! [`LinkState::boomerang_out`] and the catch status in step with it.
//!
//! The Spin Attack weapon is parented to Link and only Link's physics
//! callback drives it: its size, its position history and its lifetime.
//! The port keeps it as [`LinkState::spin`] and resolves its hits with
//! [`apply_spin_attack_hits`]. It therefore takes no slot in the weapon pool.
//!
//! The Bomb is a match-owned item (`crate::item`). Its pull script requests
//! creation in Link's hand; down-B with a Bomb held uses the common forward
//! smash item throw, while any other held item suppresses the move.

use ssb_engine::input::N64Buttons;
use ssb_engine::math::{sin_cos, Vec2, Vec3};

use crate::attack::Hitbox;
use crate::fighter::{Fighter, Situation};
use crate::physics;
use crate::status::{self, AnyStatus, LinkStatus, StatusTiming};
use crate::weapon::{WeaponKind, WeaponSpawn};

/// `FTLINK_BOOMERANG_SMASH_STICK_MIN` and `..._SMASH_BUFFER`.
pub const BOOMERANG_SMASH_STICK_MIN: i32 = 56;
pub const BOOMERANG_SMASH_BUFFER: u8 = 8;

/// `FTLINK_SPINATTACK_*` (US).
pub const SPINATTACK_GRAVITY_MUL: f32 = 0.23;
pub const SPINATTACK_AIR_DRIFT_MUL: f32 = 0.5;
pub const SPINATTACK_AIR_VEL_Y: f32 = 69.0;
pub const SPINATTACK_FALLSPECIAL_DRIFT: f32 = 0.6;
pub const SPINATTACK_LANDING_LAG: f32 = 0.65;

/// `WPSPINATTACK_*` (`wpvars.h`).
pub const WPSPINATTACK_LIFETIME: u16 = 100;
pub const WPSPINATTACK_VEL: f32 = 28.0;
pub const WPSPINATTACK_VEL_CLAMP: f32 = 0.4;
pub const WPSPINATTACK_OFF_X: f32 = 40.0;
pub const WPSPINATTACK_OFF_Y: f32 = 80.0;
pub const WPSPINATTACK_ANGLE: f32 = 0.174_532_94; // 10 degrees

/// `llLinkMainSpinAttackWeaponAttributes` (file 225 + 0x0C, US), generated
/// from the ROM at build time. Its size is replaced by the motion script's
/// flag-2 sizes.
pub static SPIN_ATTACK_HITBOX: ssb_tables::Decoded<Hitbox> = ssb_tables::Decoded::new(|| Hitbox {
    radius: 0.0,
    ..crate::monster_weapon::weapon_attributes::LINK_SPIN_ATTACK.hitbox()
});

/// Figatree lengths (`ssb_rom::anim::EXPECTED_FRAMES`).
const ATTACK100_START_LENGTH: f32 = 8.0;
const ATTACK100_END_LENGTH: f32 = 11.0;
const SPECIAL_HI_LENGTH: f32 = 60.0;
const SPECIAL_HI_END_LENGTH: f32 = 40.0;
const SPECIAL_AIR_HI_LENGTH: f32 = 100.0;
const SPECIAL_N_LENGTH: f32 = 46.0;
const SPECIAL_N_GET_LENGTH: f32 = 20.0;
const SPECIAL_LW_LENGTH: f32 = 45.0;

/// `MissingBoomerang` (`0x1D2C`): `WaitAsync(26)` then `SetFlag0(1)`.
const BOOMERANG_SPAWN_FRAME: f32 = 26.0;
/// `UpSpecial`: `SetFlag1(1)` at frame 12 restores full gravity.
const SPIN_FLAG1_FRAME: f32 = 12.0;
/// `UpSpecial`'s `SetFlag2` events: frame and weapon radius. `None` turns
/// the weapon's attack off (flag 2 = 13).
const SPIN_FLAG2_EVENTS: [(f32, Option<f32>); 4] = [
    (12.0, Some(120.0)),
    (20.0, Some(100.0)),
    (26.0, Some(80.0)),
    (30.0, None),
];

/// The Spin Attack weapon (`wpLinkSpinAttack`) and the fighter-side vars
/// that drive it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SpinAttack {
    /// The weapon's `translate`.
    pub position: Vec3,
    /// `physics.vel_air`, set by its map callback for the next frame.
    pub vel: Vec2,
    /// `weapon_vars.spin_attack.pos_x/pos_y`: Link's `translate` for the
    /// last four physics frames, stored as `s16`.
    pub pos_x: [i16; 4],
    pub pos_y: [i16; 4],
    pub pos_index: usize,
    /// `weapon_vars.spin_attack.vel`: how far the two boxes spread.
    pub spread: Vec2,
    /// `attack_coll.offsets[0..2]`.
    pub offsets: [Vec2; 2],
    /// `attack_coll.size`, or `None` while the attack is off.
    pub radius: Option<f32>,
    pub lifetime: u16,
    /// Ports in the attack record. `can_rehit_fighter` is clear and the
    /// record is never cleared, so each target is hit at most once.
    pub hit_ports: u8,
    /// `gcPlayAnimAll` calls so far: the frame its graphic's transform and
    /// material scripts (file 225 + 0x0C) have reached. Like the rest of
    /// `wpProcessProcWeaponMain`, it holds while the weapon is in hitlag.
    pub anim_ticks: u16,
}

impl SpinAttack {
    /// `wpLinkSpinAttackMakeWeapon`: TopN plus 80 up, boxes 40 either side.
    fn new(f: &Fighter) -> Self {
        let (sin, cos) = sin_cos(WPSPINATTACK_ANGLE);
        let x = f.pos.x as i16;
        let y = f.pos.y as i16;
        SpinAttack {
            position: f.pos + Vec3::new(0.0, WPSPINATTACK_OFF_Y, 0.0),
            vel: Vec2::new(0.0, 0.0),
            pos_x: [x; 4],
            pos_y: [y; 4],
            pos_index: 0,
            spread: Vec2::new(cos * WPSPINATTACK_VEL, sin * WPSPINATTACK_VEL),
            offsets: [
                Vec2::new(WPSPINATTACK_OFF_X, 0.0),
                Vec2::new(-WPSPINATTACK_OFF_X, 0.0),
            ],
            radius: None,
            lifetime: WPSPINATTACK_LIFETIME,
            hit_ports: 0,
            anim_ticks: 0,
        }
    }

    /// `wpLinkSpinAttackProcUpdate`, the manager's move, then
    /// `wpLinkSpinAttackProcMap`.
    fn step(&mut self) {
        self.anim_ticks = self.anim_ticks.saturating_add(1);
        let speed =
            ssb_engine::math::sqrt(self.spread.x * self.spread.x + self.spread.y * self.spread.y);
        if speed > 0.0 {
            let slowed = if speed < WPSPINATTACK_VEL_CLAMP {
                0.0
            } else {
                speed - WPSPINATTACK_VEL_CLAMP
            };
            self.spread.x = self.spread.x * slowed / speed;
            self.spread.y = self.spread.y * slowed / speed;
            self.offsets[0].x += self.spread.x;
            self.offsets[0].y += self.spread.y;
            self.offsets[1].x -= self.spread.x;
            self.offsets[1].y += self.spread.y;
        }
        self.position.x += self.vel.x;
        self.position.y += self.vel.y;
        let oldest = (self.pos_index + 1) % 4;
        self.vel.x = f32::from(self.pos_x[oldest]) - self.position.x;
        self.vel.y = f32::from(self.pos_y[oldest]) + WPSPINATTACK_OFF_Y - self.position.y;
    }

    /// World centres of the two boxes while the attack is on.
    pub fn hit_positions(&self) -> Option<[Vec3; 2]> {
        self.radius?;
        Some(
            self.offsets
                .map(|o| self.position + Vec3::new(o.x, o.y, 0.0)),
        )
    }
}

/// `FTLinkPassiveVars`, Link's status vars and the Attack100 vars.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct LinkState {
    /// `passive_vars.link.boomerang_gobj != NULL`.
    pub boomerang_out: bool,
    /// `status_vars.link.specialn.is_smash`.
    pub is_smash: bool,
    /// Motion flag 0 of the Boomerang, Bomb or Spin Attack script was
    /// consumed.
    pub flag0_done: bool,
    /// `status_vars.link.specialhi.spin_attack_gobj`.
    pub spin: Option<SpinAttack>,
    /// The `efManagerLinkSpinAttackMakeEffect` swirl: how many
    /// `gcPlayAnimAll` calls it has run. Presentation only; read it through
    /// [`spin_effect_ticks`], which drops it once the status ends.
    pub spin_effect: Option<u16>,
    /// `status_vars.common.attack100.is_anim_end` and `.is_goto_loop`.
    pub rapid_is_anim_end: bool,
    pub rapid_is_goto_loop: bool,
    /// `status_vars.common.attackair.rehit_timer`.
    pub dair_rehit_timer: u8,
    /// The down air's boxes were cleared by a hit and not yet refreshed.
    pub dair_cleared: bool,
}

/// `JabLoop` figatree cycle. The script pauses after its fifth pulse and
/// resumes when the animation wraps.
pub const RAPID_LOOP_LENGTH: f32 = 35.0;
/// The pulse ends, where the script sets flag 1. The fifth flag 1 fires when
/// the paused script resumes at the wrap.
pub const RAPID_FLAG1_FRAMES: [f32; 5] = [5.0, 12.0, 19.0, 26.0, RAPID_LOOP_LENGTH];

/// `FTCOMMON_ATTACKAIRLW_LINK_REHIT_*`.
pub const DAIR_REHIT_TIMER: u8 = 30;
pub const DAIR_REHIT_FRAME_BEGIN: f32 = 35.0;
pub const DAIR_REHIT_FRAME_END: f32 = 65.0;
pub const DAIR_REHIT_BOUNCE_VEL_Y: f32 = 40.0;

/// `ftCommonAttackAirLwProcHit`'s Link branch: the down air bounces off
/// what it hits and clears its boxes. Past frame 35 the status restarts at
/// frame 35, whose fast-forward skips the frame-5 `MakeAttackColl`.
pub fn on_attack_hit(f: &mut Fighter) {
    if f.kind.character() != crate::fighter::FighterKind::Link
        || f.status.status != status::Status::AttackAirLw
    {
        return;
    }
    crate::combat::clear_attack_colls(f);
    f.physics.is_fastfall = false;
    f.physics.vel_air.y = DAIR_REHIT_BOUNCE_VEL_Y;
    if f.status.anim_frame > DAIR_REHIT_FRAME_BEGIN {
        let timing = f.status.timing;
        status::set_status(
            f,
            status::Status::AttackAirLw,
            DAIR_REHIT_FRAME_BEGIN,
            timing,
        );
    }
    f.link.dair_rehit_timer = DAIR_REHIT_TIMER;
}

/// `ftCommonAttackAirLwProcUpdate`'s Link branch: 30 frames after a hit,
/// the boxes come back with a fresh record if the swing is still before
/// frame 65. A hit past frame 35 therefore never refreshes.
pub fn update_attack_air_lw(f: &mut Fighter) {
    if f.link.dair_rehit_timer != 0 {
        f.link.dair_rehit_timer -= 1;
        if f.link.dair_rehit_timer == 0 && f.status.anim_frame < DAIR_REHIT_FRAME_END {
            // `ftParamRefreshAttackCollID(0)` and `(1)`.
            for coll in &mut f.attack_colls[..2] {
                coll.state = crate::combat::AttackState::New;
                coll.clear_records();
            }
        }
    }
    if f.status.animation_ended() {
        status::anim_end_set_fall(f);
    }
}

/// Whether the down air's boxes are all gone (cleared by its own
/// `proc_hit`).
pub fn attack_colls_cleared(f: &Fighter) -> bool {
    f.status.status == status::Status::AttackAirLw
        && f.attack_colls
            .iter()
            .all(|c| c.state == crate::combat::AttackState::Off)
}

fn set(f: &mut Fighter, status: LinkStatus, frame: f32, length: f32) {
    status::set_any_status(
        f,
        AnyStatus::Link(status),
        frame,
        StatusTiming::frames(length),
    );
}

/// The motion script's clock passing `at` this play: the status clock,
/// which runs on past the figatree's end (RE-474).
fn crossed(f: &Fighter, at: f32) -> bool {
    let frame = f.status.clock;
    frame >= at && frame - f.status.timing.anim_speed < at
}

/// `ftLinkSpecialNProcStatus`.
fn special_n_proc_status(f: &mut Fighter) {
    f.link.flag0_done = false;
    f.link.is_smash = i32::from(f.input.stick_x).abs() >= BOOMERANG_SMASH_STICK_MIN
        && f.stick.hold_x < BOOMERANG_SMASH_BUFFER;
}

/// `ftLinkSpecialNSetStatus`.
pub fn set_special_n(f: &mut Fighter) {
    special_n_proc_status(f);
    if f.link.boomerang_out {
        set(f, LinkStatus::SpecialNEmpty, 0.0, SPECIAL_N_LENGTH);
        f.is_special_interrupt = true;
    } else {
        set(f, LinkStatus::SpecialN, 0.0, SPECIAL_N_LENGTH);
    }
    // The setter plays the first frame (RE-473: the N64's first frame shows
    // `anim_frame` 1, the Boomerang leaves 25 frames on).
    status::play_anim_events(f);
}

/// `ftLinkSpecialAirNSetStatus`.
pub fn set_special_air_n(f: &mut Fighter) {
    special_n_proc_status(f);
    if f.link.boomerang_out {
        set(f, LinkStatus::SpecialAirNEmpty, 0.0, SPECIAL_N_LENGTH);
        f.is_special_interrupt = true;
    } else {
        set(f, LinkStatus::SpecialAirN, 0.0, SPECIAL_N_LENGTH);
    }
    status::play_anim_events(f);
}

/// `ftLinkSpecialNGetSetStatus`, called by the weapon pool when a returning
/// Boomerang reaches a fighter whose `is_special_interrupt` is set.
pub fn set_special_n_get(f: &mut Fighter) {
    if f.situation == Situation::Air {
        set(f, LinkStatus::SpecialAirNReturn, 0.0, SPECIAL_N_GET_LENGTH);
    } else {
        set(f, LinkStatus::SpecialNGet, 0.0, SPECIAL_N_GET_LENGTH);
    }
    status::play_anim_events(f);
}

/// `ftLinkSpecialNMakeBoomerang`: TopN, with the stick read at flag 0.
fn make_boomerang(f: &mut Fighter) {
    if f.link.flag0_done || f.status.clock < BOOMERANG_SPAWN_FRAME {
        return;
    }
    f.link.flag0_done = true;
    f.queue_weapon_spawn(WeaponSpawn {
        kind: WeaponKind::LinkBoomerang {
            is_smash: f.link.is_smash,
            stick_x: f.input.stick_x,
            stick_y: f.input.stick_y,
        },
        owner_port: f.port,
        team: f.team,
        stale: crate::stale::WeaponStale::of(f),
        position: f.joint_query(0, Vec3::ZERO),
        facing: f.facing.sign(),
    });
    f.link.boomerang_out = true;
}

/// `ftLinkSpecialHiProcStatus` and `ftLinkSpecialHiSetStatus`. Flag 0 is
/// set at frame 0, so the weapon is made on this frame's physics.
pub fn set_special_hi(f: &mut Fighter) {
    destroy_spin(f);
    set(f, LinkStatus::SpecialHi, 0.0, SPECIAL_HI_LENGTH);
    // The setter plays the first frame (RE-473: 59 frames on the N64).
    status::play_anim_events(f);
    let mut spin = SpinAttack::new(f);
    spin.step();
    f.link.spin = Some(spin);
    f.link.flag0_done = true;
    make_spin_effect(f);
}

/// `ftLinkSpecialAirHiSetStatus`. The aerial Spin Attack makes no weapon
/// (`ftLinkSpecialHiMakeWeapon(fighter_gobj, TRUE)`).
pub fn set_special_air_hi(f: &mut Fighter) {
    destroy_spin(f);
    set(f, LinkStatus::SpecialAirHi, 0.0, SPECIAL_AIR_HI_LENGTH);
    status::play_anim_events(f);
    f.link.flag0_done = true;
    make_spin_effect(f);
    f.physics.vel_air.y = SPINATTACK_AIR_VEL_Y;
    f.physics.jumps_used = f.attributes.jumps_max;
}

/// `efManagerLinkSpinAttackMakeEffect`, from `ftLinkSpecialHiMakeWeapon`
/// on both Spin Attacks' flag-0 frame. The effect's own update plays its
/// animation once on the frame it is made. The maker sets `proc_lagstart`
/// and `proc_lagend` (`efmanager.c:5552`) and the caller
/// `is_effect_attach`; the `SpecialHi` to `SpecialAirHi` switch keeps the
/// swirl but clears both procs, so it plays through hitlag from there.
fn make_spin_effect(f: &mut Fighter) {
    f.link.spin_effect = Some(1);
    crate::fteffect::set_lag_pauses_effects(f);
    f.is_effect_attach = true;
}

/// The Spin Attack swirl's played animation frames, while it exists.
///
/// `ftMainSetStatus` stops it on any status change except the
/// `SpecialHi` to `SpecialAirHi` switch, which passes
/// `FTSTATUS_PRESERVE_EFFECT`. Its animation outlasts both statuses.
pub fn spin_effect_ticks(f: &Fighter) -> Option<u16> {
    f.link.spin_effect.filter(|_| {
        matches!(
            f.status.status,
            AnyStatus::Link(LinkStatus::SpecialHi | LinkStatus::SpecialAirHi)
        )
    })
}

/// `efManagerLinkSpinAttackMakeEffect`'s root `rotate.y`: 30 degrees
/// facing right, 210 facing left, each `F_CLC_DTOR32` (efmanager.c:5559).
pub fn spin_effect_rotate_y(f: &Fighter) -> f32 {
    if f.facing.sign() > 0.0 {
        ssb_engine::math::f_clc_dtor32(30.0)
    } else {
        ssb_engine::math::f_clc_dtor32(210.0)
    }
}

/// `ftLinkSpecialHiEndSetStatus`.
fn set_special_hi_end(f: &mut Fighter) {
    set(f, LinkStatus::SpecialHiEnd, 0.0, SPECIAL_HI_END_LENGTH);
    status::play_anim_events(f);
}

/// `ftLinkSpecialHiDestroyWeapon`.
fn destroy_spin(f: &mut Fighter) {
    f.link.spin = None;
}

/// `ftLinkSpecialHiProcDamage`, which all three Spin Attack statuses
/// install.
pub fn on_damage(f: &mut Fighter) {
    if is_spin_status(f.status.status) {
        destroy_spin(f);
    }
}

fn is_spin_status(status: AnyStatus) -> bool {
    matches!(
        status,
        AnyStatus::Link(
            LinkStatus::SpecialHi | LinkStatus::SpecialHiEnd | LinkStatus::SpecialAirHi
        )
    )
}

/// The Spin Attack weapon's graphic while it lives: the weapon's
/// `translate` and its animation plays so far.
pub fn spin_weapon_display(f: &Fighter) -> Option<(Vec3, u16)> {
    f.link.spin.map(|spin| (spin.position, spin.anim_ticks))
}

/// `ftLinkSpecialHiUpdateWeaponVars`: flag-2 size, position history and
/// lifetime, from `ftLinkSpecialHiProcPhysics` / `...AirHiProcPhysics`.
fn update_spin_vars(f: &mut Fighter) {
    let pos = f.pos;
    let events: [bool; 4] = SPIN_FLAG2_EVENTS.map(|(at, _)| crossed(f, at));
    let Some(spin) = f.link.spin.as_mut() else {
        return;
    };
    for (event, (_, radius)) in events.iter().zip(SPIN_FLAG2_EVENTS) {
        if *event {
            spin.radius = radius;
        }
    }
    spin.pos_index = (spin.pos_index + 1) % 4;
    spin.pos_x[spin.pos_index] = pos.x as i16;
    spin.pos_y[spin.pos_index] = pos.y as i16;
    spin.lifetime -= 1;
    if spin.lifetime == 0 {
        f.link.spin = None;
    }
}

/// `ftLinkSpecialLwCheckGotoItemThrow`.
fn check_goto_item_throw(f: &mut Fighter, is_ground: bool) -> bool {
    let Some(item) = f.items.held else {
        return false;
    };
    if item.kind == crate::item::ItemKind::LinkBomb {
        crate::item_throw::set_item_throw(
            f,
            if is_ground {
                status::Status::LightThrowF4
            } else {
                status::Status::LightThrowAirF4
            },
        );
    }
    true
}

/// `ftLinkSpecialLwSetStatus`.
pub fn set_special_lw(f: &mut Fighter) {
    if check_goto_item_throw(f, true) {
        return;
    }
    f.motion_script.flags[0] = 0;
    f.link.flag0_done = false;
    set(f, LinkStatus::SpecialLw, 0.0, SPECIAL_LW_LENGTH);
    // The setter plays the first frame (RE-473: the Bomb comes out 28
    // frames on, the status lasts 44).
    status::play_anim_events(f);
}

/// `ftLinkSpecialAirLwSetStatus`.
pub fn set_special_air_lw(f: &mut Fighter) {
    if check_goto_item_throw(f, false) {
        return;
    }
    f.motion_script.flags[0] = 0;
    f.link.flag0_done = false;
    set(f, LinkStatus::SpecialAirLw, 0.0, SPECIAL_LW_LENGTH);
    status::play_anim_events(f);
}

/// `ftLinkSpecialLwMakeBomb`.
fn make_bomb(f: &mut Fighter) {
    if f.motion_script.flags[0] != 0 {
        f.motion_script.flags[0] = 0;
        f.link.flag0_done = true;
        crate::item::mark_hold_query(f, crate::item::ItemWeight::Light);
        f.items
            .request(crate::item::ItemRequest::MakeLinkBomb { pos: f.pos });
    }
}

/// `ftCommonAttack100StartSetStatus`'s Link case.
pub fn set_attack100_start(f: &mut Fighter) {
    if crate::item_throw::check_get(f) {
        return;
    }
    set(f, LinkStatus::Attack100Start, 0.0, ATTACK100_START_LENGTH);
    // `ftCommonAttack100StartSetStatus` plays the first frame (RE-474).
    status::play_anim_events(f);
    f.link.rapid_is_anim_end = false;
    f.link.rapid_is_goto_loop = false;
    f.motion_script.flags[1] = 0;
    f.motion_script.flags[2] = 0;
}

/// `ftCommonAttack100LoopSetStatus`. The vars carry over.
fn set_attack100_loop(f: &mut Fighter) {
    set(f, LinkStatus::Attack100Loop, 0.0, RAPID_LOOP_LENGTH);
    // `ftCommonAttack100LoopProcUpdate` calls `ftParamSetMotionID` at the
    // start of every loop, so each cycle is a new motion.
    f.set_motion_id(crate::stale::MotionAttackId::Attack100);
    f.stats.restart();
}

/// `efManagerHaveStructProcUpdate` on the swirl: [`Fighter`]'s update
/// calls this in hitlag too, where `ftParamProcPauseEffect` holds it only
/// while `proc_lagstart` is set.
pub fn tick_spin_effect(f: &mut Fighter) {
    if spin_effect_ticks(f).is_some() && !crate::fteffect::effects_held(f) {
        f.link.spin_effect = f.link.spin_effect.map(|t| t.saturating_add(1));
    }
}

/// Link's `proc_update` and `proc_interrupt` callbacks, then the physics
/// half that drives the Spin Attack weapon.
pub fn update(f: &mut Fighter) {
    let AnyStatus::Link(current) = f.status.status else {
        return;
    };
    tick_spin_effect(f);
    match current {
        // The battle entry runs in `crate::appear`.
        LinkStatus::AppearR | LinkStatus::AppearL => {}
        // `ftCommonAttack13ProcUpdate`: the `Attack100` branch is Captain's.
        LinkStatus::Attack13 | LinkStatus::Attack100End | LinkStatus::SpecialNGet => {
            if f.status.animation_ended() {
                status::anim_end_set_wait(f);
            }
        }
        LinkStatus::Attack100Start => {
            if f.status.animation_ended() {
                set_attack100_loop(f);
            }
        }
        LinkStatus::Attack100Loop => update_attack100_loop(f),
        LinkStatus::SpecialN => {
            make_boomerang(f);
            if f.status.animation_ended() {
                status::anim_end_set_wait(f);
            }
        }
        LinkStatus::SpecialAirN => {
            make_boomerang(f);
            if f.status.animation_ended() {
                status::anim_end_set_fall(f);
            }
        }
        LinkStatus::SpecialNEmpty => {
            if f.status.animation_ended() {
                status::anim_end_set_wait(f);
            }
        }
        LinkStatus::SpecialAirNReturn | LinkStatus::SpecialAirNEmpty => {
            if f.status.animation_ended() {
                status::anim_end_set_fall(f);
            }
        }
        LinkStatus::SpecialLw => {
            make_bomb(f);
            if f.status.animation_ended() {
                status::anim_end_set_wait(f);
            }
        }
        LinkStatus::SpecialAirLw => {
            make_bomb(f);
            if f.status.animation_ended() {
                status::anim_end_set_fall(f);
            }
        }
        LinkStatus::SpecialHi => {
            if f.status.animation_ended() {
                set_special_hi_end(f);
            } else {
                update_spin_vars(f);
            }
        }
        LinkStatus::SpecialHiEnd => {
            if f.status.animation_ended() {
                destroy_spin(f);
                status::anim_end_set_wait(f);
            }
        }
        LinkStatus::SpecialAirHi => {
            if f.status.animation_ended() {
                destroy_spin(f);
                status::set_fall_special(
                    f,
                    SPINATTACK_FALLSPECIAL_DRIFT,
                    true,
                    true,
                    SPINATTACK_LANDING_LAG,
                    false,
                );
            } else {
                update_spin_vars(f);
            }
        }
    }
    step_spin(f);
}

/// The weapon manager's pass over the Spin Attack weapon. A weapon whose
/// owner has left the Spin Attack statuses is removed: nothing would
/// update or destroy it any more.
fn step_spin(f: &mut Fighter) {
    if !is_spin_status(f.status.status) {
        f.link.spin = None;
    }
    if let Some(spin) = f.link.spin.as_mut() {
        spin.step();
    }
}

/// `ftCommonAttack100LoopProcUpdate` and `...ProcInterrupt`. The loop
/// figatree wraps every 35 frames; the paused script's fifth flag 1 fires on
/// the wrap, which is also the frame `is_anim_end` becomes set.
fn update_attack100_loop(f: &mut Fighter) {
    let wrapped = f.status.animation_ended();
    if wrapped {
        f.link.rapid_is_anim_end = true;
    }
    let flag1 = RAPID_FLAG1_FRAMES.iter().any(|&at| crossed(f, at));
    if flag1 {
        if f.link.rapid_is_anim_end && !f.link.rapid_is_goto_loop {
            set(f, LinkStatus::Attack100End, 0.0, ATTACK100_END_LENGTH);
            return;
        }
        // `else if (ftCommonGetCheckInterruptCommon() == FALSE)`: an item in
        // reach is picked up instead (RE-513).
        if crate::item_throw::check_get(f) {
            return;
        }
        f.link.rapid_is_goto_loop = false;
    }
    if wrapped {
        set_attack100_loop(f);
    }
    if f.button_tap().contains(N64Buttons::A) || f.button_release().contains(N64Buttons::A) {
        f.link.rapid_is_goto_loop = true;
    }
}

/// Aerial `proc_physics` for Link's airborne statuses. Returns `false` for
/// statuses this module does not own.
pub fn apply_air_physics(f: &mut Fighter) -> bool {
    let AnyStatus::Link(current) = f.status.status else {
        return false;
    };
    let attr = f.attributes;
    match current {
        // `ftPhysicsApplyAirVelFriction`: no drift input.
        LinkStatus::SpecialAirN
        | LinkStatus::SpecialAirNReturn
        | LinkStatus::SpecialAirNEmpty
        | LinkStatus::SpecialAirLw => {
            if f.physics.is_fastfall {
                physics::apply_fast_fall(&mut f.physics, &attr);
            } else {
                physics::apply_gravity_default(&mut f.physics, &attr);
            }
            if !physics::check_clamp_air_vel_x_dec(&mut f.physics, attr.air_speed_max_x) {
                physics::apply_air_friction(&mut f.physics, &attr);
            }
        }
        // `ftLinkSpecialAirHiProcPhysics`.
        LinkStatus::SpecialAirHi => {
            let gravity = if f.status.clock >= SPIN_FLAG1_FRAME {
                attr.gravity
            } else {
                attr.gravity * SPINATTACK_GRAVITY_MUL
            };
            physics::apply_gravity_clamp_tvel(&mut f.physics, gravity, attr.tvel_base);
            if !physics::check_clamp_air_vel_x_dec(&mut f.physics, attr.air_speed_max_x) {
                physics::clamp_air_vel_x_stick_range(
                    &mut f.physics,
                    f.input.stick_x,
                    physics::AIRDRIFT_STICK_MIN,
                    attr.air_accel * SPINATTACK_AIR_DRIFT_MUL,
                    attr.air_speed_max_x,
                );
                physics::apply_air_friction(&mut f.physics, &attr);
            }
        }
        _ => return false,
    }
    true
}

/// Grounded `proc_map` callbacks after the floor ran out. Returns `false`
/// when the common fall applies (`mpCommonSetFighterFallOnEdgeBreak`,
/// `...OnGroundBreak`).
pub fn on_ground_lost(f: &mut Fighter) -> bool {
    let AnyStatus::Link(current) = f.status.status else {
        return false;
    };
    let frame = f.status.anim_frame;
    match current {
        // `ftLinkSpecialNSwitchStatusAir`.
        LinkStatus::SpecialN => {
            f.become_airborne();
            set(f, LinkStatus::SpecialAirN, frame, SPECIAL_N_LENGTH);
        }
        // `ftLinkSpecialNEmptySwitchStatusAir`.
        LinkStatus::SpecialNEmpty => {
            f.become_airborne();
            set(f, LinkStatus::SpecialAirNEmpty, frame, SPECIAL_N_LENGTH);
            f.is_special_interrupt = true;
        }
        // `ftLinkSpecialLwProcMap`.
        LinkStatus::SpecialLw => {
            f.become_airborne();
            set(f, LinkStatus::SpecialAirLw, frame, SPECIAL_LW_LENGTH);
        }
        // `ftLinkSpecialHiProcMap`: the attack (`FTSTATUS_PRESERVE_HIT`)
        // and the weapon carry over (`proc_status` already ran and was
        // cleared, `ftmain.c:4594-4597`); its `proc_damage` is
        // [`on_damage`]'s `SpecialAirHi` arm.
        LinkStatus::SpecialHi => {
            f.become_airborne();
            status::set_any_status_preserve(
                f,
                AnyStatus::Link(LinkStatus::SpecialAirHi),
                frame,
                StatusTiming::frames(SPECIAL_AIR_HI_LENGTH),
                status::Preserve::HIT,
            );
            f.physics.jumps_used = f.attributes.jumps_max;
        }
        // `ftLinkSpecialHiEndProcMap`.
        LinkStatus::SpecialHiEnd => {
            destroy_spin(f);
            return false;
        }
        _ => return false,
    }
    true
}

/// Aerial `proc_map` callbacks on floor contact. The caller has already
/// recorded the floor. Returns `false` when the common landing applies.
pub fn on_landing(f: &mut Fighter, floor_y: f32) -> bool {
    let AnyStatus::Link(current) = f.status.status else {
        return false;
    };
    let frame = f.status.anim_frame;
    match current {
        // `ftLinkSpecialAirNSwitchStatusGround`.
        LinkStatus::SpecialAirN => {
            f.land(floor_y);
            set(f, LinkStatus::SpecialN, frame, SPECIAL_N_LENGTH);
        }
        // `ftLinkSpecialAirNEmptySwitchStatusGround`.
        LinkStatus::SpecialAirNEmpty => {
            f.land(floor_y);
            set(f, LinkStatus::SpecialNEmpty, frame, SPECIAL_N_LENGTH);
            f.is_special_interrupt = true;
        }
        // `ftLinkSpecialAirLwProcMap`.
        LinkStatus::SpecialAirLw => {
            f.land(floor_y);
            set(f, LinkStatus::SpecialLw, frame, SPECIAL_LW_LENGTH);
        }
        // `ftLinkSpecialAirHiProcMap`; its ledge catch is
        // `crate::map::allows_cliff`.
        LinkStatus::SpecialAirHi => {
            destroy_spin(f);
            f.land(floor_y);
            // A bare `ftMainSetStatus`: no first-frame play (RE-473: the
            // N64 lands at `anim_frame` 0).
            set(f, LinkStatus::SpecialHiEnd, 0.0, SPECIAL_HI_END_LENGTH);
        }
        _ => return false,
    }
    true
}

/// No Link status calls `ftPhysicsCheckSetFastFall`.
pub fn skips_fast_fall(status: AnyStatus) -> bool {
    matches!(status, AnyStatus::Link(_))
}

/// The Spin Attack weapon's collision phase against one fighter.
/// `ftMainSearchHitWeapon`'s first test spares the owner and, with team
/// attack off, its teammates.
pub fn apply_spin_attack_hits(
    attacker: &mut Fighter,
    defender: &mut Fighter,
    rules: crate::team::TeamRules,
) {
    if attacker.port == defender.port || rules.spares(defender.team, attacker.team) {
        return;
    }
    // `wp->handicap` is the owner's. The spin weapon lives inside one
    // `SpecialHi` motion, so the owner's current staling is the one
    // `wpManagerMakeWeapon` captured unless Link lands another hit first.
    let handicap = attacker.handicap;
    let stale = crate::stale::WeaponStale::of(attacker);
    let Some(spin) = attacker.link.spin.as_mut() else {
        return;
    };
    let Some(radius) = spin.radius else {
        return;
    };
    let bit = 1u8 << (defender.port & 7);
    if spin.hit_ports & bit != 0 {
        return;
    }
    let hitbox = Hitbox {
        radius,
        damage: stale.damage(SPIN_ATTACK_HITBOX.damage),
        ..*SPIN_ATTACK_HITBOX
    };
    for position in spin.hit_positions().into_iter().flatten() {
        // Registered in the defender's hit log; the damage lands in its
        // `ftMainProcParams` with the rest of the frame's hits.
        let outcome = crate::attack::HitOutcome::of(crate::combat::weapon_hit(
            defender,
            crate::combat::WeaponAttack {
                stat: stale.stat,
                object: crate::spgame::bonus::DamageObject::Other,
                hitbox,
                pos_curr: position,
                pos_prev: position,
                source: crate::combat::HitSource::Weapon { vel_x: 0.0 },
                handicap,
                can_shield: true,
                owner: Some(attacker.port),
                is_hitlag_victim: None,
                fgm_id: Some(*crate::item_sounds::weapon::LINK_SPIN_ATTACK),
            },
        ));
        if outcome.registered() {
            spin.hit_ports |= bit;
            if outcome == crate::attack::HitOutcome::Damaged {
                attacker.stale.push(stale.attack_id, stale.motion_count);
            }
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fighter::FighterKind;
    use crate::status::Status;
    use ssb_engine::input::ControllerState;

    fn link(ground: bool) -> Fighter {
        let mut f = Fighter::new(FighterKind::Link, 0, 3);
        f.attributes.jumps_max = 2;
        f.attributes.gravity = 2.0;
        f.attributes.tvel_base = 60.0;
        f.attributes.air_speed_max_x = 30.0;
        if ground {
            f.situation = Situation::Ground;
        }
        f
    }

    fn press(f: &mut Fighter, buttons: u16) {
        let input = ControllerState {
            buttons: N64Buttons(buttons),
            ..Default::default()
        };
        f.set_input(input, false, false);
    }

    /// `ftLinkSpecialHiProcMap` passes `FTSTATUS_PRESERVE_HIT`: a Spin
    /// Attack that runs off the floor keeps its hitbox, which the motion
    /// replay from `anim_frame` would not remake.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_spin_attack_off_the_floor_keeps_its_hitbox() {
        use crate::combat::AttackState;
        let active = |f: &Fighter| f.attack_colls.iter().any(|c| c.state != AttackState::Off);
        let mut f = link(true);
        set_special_hi(&mut f);
        let mut n = 0;
        while !active(&f) {
            status::update(&mut f);
            n += 1;
            assert!(n < 60, "the spin makes a hitbox");
        }
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialHi));
        assert!(on_ground_lost(&mut f));
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialAirHi));
        assert!(active(&f));
    }

    /// The weapon's play count runs with Link's figatree: on the creation
    /// frame Link stands at frame 1 and `wpProcessProcWeaponMain` has made
    /// the weapon's first `gcPlayAnimAll`, so the graphic shows that count
    /// minus one (`ssb_rom::skeleton::GraphicPlayers`). The N64 trace
    /// (`cpufx-u`, RE-540) logs Link 1 / weapon 0 at el 31 through Link
    /// 32 / weapon 31 at el 62.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_spin_weapon_counts_one_play_per_link_frame_from_its_creation() {
        let mut f = link(true);
        set_special_hi(&mut f);
        for _ in 0..32 {
            let ticks = f.link.spin.as_ref().expect("the weapon lives").anim_ticks;
            assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialHi));
            assert_eq!(f32::from(ticks), f.status.anim_frame);
            status::update(&mut f);
        }
    }

    /// `ftLinkSpecialHiProcMap` sets `proc_damage` again after its switch
    /// (`ftlinkspecialhi.c:277`), and `ftMainSetStatus` ran and cleared
    /// `ftLinkSpecialHiProcStatus` on the Spin Attack's own set
    /// (`ftmain.c:4594-4597`), so the weapon survives the switch and a hit
    /// in the air destroys it.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_hit_after_the_air_switch_destroys_the_spin_weapon() {
        let mut f = link(true);
        set_special_hi(&mut f);
        let mut n = 0;
        while f.link.spin.is_none() {
            status::update(&mut f);
            n += 1;
            assert!(n < 60, "the spin makes its weapon");
        }
        assert!(on_ground_lost(&mut f));
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialAirHi));
        assert!(f.link.spin.is_some(), "the switch keeps the weapon");
        on_damage(&mut f);
        assert!(f.link.spin.is_none(), "proc_damage destroys it");
    }

    #[test]
    fn boomerang_leaves_on_frame_26_and_an_outstanding_one_empties_the_throw() {
        let mut f = link(true);
        set_special_n(&mut f);
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialN));
        // The setter played frame 1; the N64 makes the Boomerang 25 frames
        // after the press, at `anim_frame` 26 (RE-473).
        assert_eq!(f.status.anim_frame, 1.0);
        for _ in 0..24 {
            status::update(&mut f);
            assert!(f.weapon_spawn.is_none());
        }
        status::update(&mut f);
        assert_eq!(f.status.anim_frame, 26.0);
        let spawn = f.take_weapon_spawn().expect("flag 0 at frame 26");
        assert!(matches!(
            spawn.kind,
            WeaponKind::LinkBoomerang {
                is_smash: false,
                ..
            }
        ));
        assert!(f.link.boomerang_out);
        while f.status.status != Status::Wait {
            status::update(&mut f);
        }
        assert!(f.is_special_interrupt);
        set_special_n(&mut f);
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialNEmpty));
        assert!(f.is_special_interrupt);
        for _ in 0..30 {
            status::update(&mut f);
        }
        assert!(f.weapon_spawn.is_none());
    }

    #[test]
    fn a_fresh_full_stick_press_makes_a_smash_boomerang() {
        let mut f = link(true);
        f.set_input(
            ControllerState {
                stick_x: 80,
                ..Default::default()
            },
            false,
            false,
        );
        assert_eq!(f.stick.hold_x, 1);
        set_special_n(&mut f);
        assert!(f.link.is_smash);
        let mut held = link(true);
        for _ in 0..8 {
            held.set_input(
                ControllerState {
                    stick_x: 80,
                    ..Default::default()
                },
                false,
                false,
            );
        }
        set_special_n(&mut held);
        assert!(!held.link.is_smash);
    }

    #[test]
    fn ground_spin_attack_grows_its_weapon_on_the_flag2_frames() {
        let mut f = link(true);
        set_special_hi(&mut f);
        let spin = f.link.spin.expect("flag 0 at frame 0 makes the weapon");
        assert_eq!(spin.radius, None);
        for frame in 1..=40 {
            status::update(&mut f);
            let radius = f.link.spin.and_then(|s| s.radius);
            // The setter played frame 1 (RE-473), so update `frame` stands
            // at `anim_frame` `frame + 1`.
            let expected = match frame {
                11..=18 => Some(120.0),
                19..=24 => Some(100.0),
                25..=28 => Some(80.0),
                _ => None,
            };
            assert_eq!(radius, expected, "frame {frame}");
        }
        // The boxes spread outward from ±40 as the spread speed decays.
        let spin = f.link.spin.unwrap();
        assert!(spin.offsets[0].x > 500.0);
        assert_eq!(spin.offsets[1].x, -spin.offsets[0].x);
        while f.status.status == AnyStatus::Link(LinkStatus::SpecialHi) {
            status::update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialHiEnd));
        while f.status.status == AnyStatus::Link(LinkStatus::SpecialHiEnd) {
            status::update(&mut f);
        }
        assert_eq!(f.status.status, Status::Wait);
        assert!(f.link.spin.is_none());
    }

    #[test]
    fn spin_attack_swirl_plays_through_special_hi_and_stops_at_its_end() {
        let mut f = link(true);
        set_special_hi(&mut f);
        // Made on the flag-0 frame, whose effect update plays it once.
        assert_eq!(spin_effect_ticks(&f), Some(1));
        assert_eq!(spin_effect_rotate_y(&f), 30.0f32.to_radians());
        for frame in 2..=12 {
            status::update(&mut f);
            assert_eq!(spin_effect_ticks(&f), Some(frame));
        }
        f.hitlag = 2;
        status::update(&mut f);
        assert_eq!(spin_effect_ticks(&f), Some(12), "paused by hitlag");
        f.hitlag = 0;
        while f.status.status == AnyStatus::Link(LinkStatus::SpecialHi) {
            status::update(&mut f);
        }
        // `SpecialHiEnd` is set with `FTSTATUS_PRESERVE_NONE`.
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialHiEnd));
        assert_eq!(spin_effect_ticks(&f), None);
    }

    /// `efManagerLinkSpinAttackMakeEffect` sets `proc_lagstart` (`:5552`)
    /// and its caller `is_effect_attach`. The ground-to-air switch keeps the
    /// swirl (`FTSTATUS_PRESERVE_EFFECT`) but `ftMainSetStatus` clears the
    /// procs (`ftmain.c:4815`), so in `SpecialAirHi` it plays through hitlag;
    /// the aerial Spin Attack's own maker sets them again.
    #[test]
    fn spin_swirl_holds_through_hitlag_until_the_air_switch_clears_lagstart() {
        let mut f = link(true);
        set_special_hi(&mut f);
        assert!(f.is_effect_attach && f.lag_pauses_effects);
        f.hitlag = 2;
        status::update(&mut f);
        assert_eq!(spin_effect_ticks(&f), Some(1), "held");
        f.hitlag = 0;
        assert!(on_ground_lost(&mut f));
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialAirHi));
        assert!(f.is_effect_attach && !f.lag_pauses_effects);
        let before = spin_effect_ticks(&f).expect("the switch keeps the swirl");
        f.hitlag = 2;
        status::update(&mut f);
        assert_eq!(spin_effect_ticks(&f), Some(before + 1), "plays on");

        let mut g = link(false);
        set_special_air_hi(&mut g);
        assert!(g.is_effect_attach && g.lag_pauses_effects);
        // `SpecialHiEnd` (`FTSTATUS_PRESERVE_NONE`) stops it.
        g.effects.clear();
        set_special_hi_end_status_for_test(&mut g);
        assert!(!g.is_effect_attach && !g.lag_pauses_effects);
        assert!(g
            .effects
            .iter()
            .any(|e| matches!(e, crate::fteffect::FighterEffect::StopAttached)));
    }

    fn set_special_hi_end_status_for_test(f: &mut Fighter) {
        set(f, LinkStatus::SpecialHiEnd, 0.0, 10.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn spin_attack_weapon_hits_each_fighter_once() {
        let mut f = link(true);
        set_special_hi(&mut f);
        for _ in 0..12 {
            status::update(&mut f);
        }
        let spin = f.link.spin.unwrap();
        let [right, _] = spin.hit_positions().unwrap();
        let mut target = Fighter::new(FighterKind::Mario, 1, 3);
        target.situation = Situation::Ground;
        target.pos = right;
        apply_spin_attack_hits(&mut f, &mut target, crate::team::TeamRules::FREE_FOR_ALL);
        crate::combat::resolve(&mut target);
        assert_eq!(target.damage, 5);
        target.hitlag = 0;
        apply_spin_attack_hits(&mut f, &mut target, crate::team::TeamRules::FREE_FOR_ALL);
        crate::combat::resolve(&mut target);
        assert_eq!(target.damage, 5);
    }

    #[test]
    fn aerial_spin_attack_launches_floats_then_falls_helplessly() {
        let mut f = link(false);
        set_special_air_hi(&mut f);
        assert_eq!(f.physics.vel_air.y, SPINATTACK_AIR_VEL_Y);
        assert!(f.link.spin.is_none());
        apply_air_physics(&mut f);
        assert_eq!(
            f.physics.vel_air.y,
            SPINATTACK_AIR_VEL_Y - 2.0 * SPINATTACK_GRAVITY_MUL
        );
        f.status.set_time(12.0);
        let before = f.physics.vel_air.y;
        apply_air_physics(&mut f);
        assert_eq!(f.physics.vel_air.y, before - 2.0);
        f.status.set_time(99.0);
        status::update(&mut f);
        assert_eq!(f.status.status, Status::FallSpecial);
        assert!(f.fall_special.is_goto_landing);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn aerial_spin_attack_lands_into_spin_end() {
        let mut f = link(false);
        set_special_air_hi(&mut f);
        assert!(on_landing(&mut f, 0.0));
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialHiEnd));
        // `ftLinkSpecialAirHiProcMap` sets the status without a play (the
        // N64 lands at `anim_frame` 0, RE-473).
        assert_eq!(f.status.anim_frame, 0.0);
        assert!(f.is_grounded());
    }

    #[test]
    fn rapid_jab_ends_only_after_a_full_loop_without_input() {
        let mut f = link(true);
        set_attack100_start(&mut f);
        // The start's setter played its first frame: 7 more (RE-474).
        for _ in 0..7 {
            press(&mut f, 0);
            status::update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack100Loop));
        // No input: the first cycle still plays through to the wrap.
        for _ in 0..34 {
            press(&mut f, 0);
            status::update(&mut f);
            assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack100Loop));
        }
        press(&mut f, 0);
        status::update(&mut f);
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack100End));

        // Mashing keeps it looping past the wrap.
        set_attack100_start(&mut f);
        let mut held = false;
        for _ in 0..(8 + 35 + 20) {
            held = !held;
            press(&mut f, if held { N64Buttons::A } else { 0 });
            status::update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::Attack100Loop));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn down_air_bounces_and_rehits_only_when_hit_early() {
        let mut f = link(false);
        let mut target = Fighter::new(FighterKind::Mario, 1, 3);
        target.situation = Situation::Ground;
        status::set_air_attack(&mut f, Status::AttackAirLw);
        // The setter plays frame 1 (`ftMainPlayAnimEventsAll`).
        for _ in 0..9 {
            status::update(&mut f);
        }
        target.pos = f.joint_query(11, Vec3::new(0.0, 0.0, 100.0));
        // `proc_hit` runs in the attacker's `ftMainProcParams`.
        assert!(crate::attack::apply_hit_from(&mut f, &mut target));
        assert_eq!(f.physics.vel_air.y, DAIR_REHIT_BOUNCE_VEL_Y);
        assert_eq!(f.status.anim_frame, 10.0);
        target.hitlag = 0;
        for _ in 0..29 {
            status::update(&mut f);
            assert!(!crate::attack::apply_hit_from(&mut f, &mut target));
        }
        status::update(&mut f);
        assert_eq!(f.status.anim_frame, 40.0);
        assert!(crate::attack::apply_hit_from(&mut f, &mut target));

        // A hit past frame 35 restarts the swing at 35 and never refreshes.
        let mut late = link(false);
        status::set_air_attack(&mut late, Status::AttackAirLw);
        late.status.set_time(50.0);
        on_attack_hit(&mut late);
        assert_eq!(late.status.anim_frame, DAIR_REHIT_FRAME_BEGIN);
        for _ in 0..30 {
            status::update(&mut late);
        }
        assert!(attack_colls_cleared(&late));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn bomb_pull_plays_through_and_switches_situation_with_its_frame() {
        let mut f = link(true);
        set_special_lw(&mut f);
        for _ in 0..10 {
            status::update(&mut f);
        }
        assert!(on_ground_lost(&mut f));
        assert_eq!(f.status.status, AnyStatus::Link(LinkStatus::SpecialAirLw));
        assert_eq!(f.status.anim_frame, 11.0);
        while f.status.status == AnyStatus::Link(LinkStatus::SpecialAirLw) {
            status::update(&mut f);
        }
        assert!(f.link.flag0_done);
        assert!(matches!(
            f.status.status,
            AnyStatus::Common(Status::Fall | Status::FallAerial)
        ));
    }
}
