//! Stage hazards on the fighter side: `ftmain.c`'s ground-hit search and
//! obstacle search, plus the Twister (`ftcommontwister.c`) and Barrel Cannon
//! (`ftcommontarucann.c`) statuses.
//!
//! The stage half lives in [`crate::stage`]. It owns the registries
//! (`sFTMainGroundObstacles`, `sFTMainGroundHazards`) and publishes the
//! obstacle positions a captured fighter follows.

use crate::combat::DamageBy;
use crate::combat::{self, Element, HitLogEntry, HitSource, HitStatus};
use crate::fighter::Fighter;
use crate::stage::{Stage, StageObjects};
use crate::status::{self, AnyStatus, Status, StatusTiming};
use ssb_engine::input::N64Buttons;
use ssb_engine::math::Vec3;

/// `GMHitEnvironment`, plus the damage-floor kinds 4–9 that
/// `dFTMainGroundHitCollisionAttributes` stores in the same field.
pub const ENV_ACID: i32 = 0;
pub const ENV_POWER_BLOCK: i32 = 1;
pub const ENV_TWISTER: i32 = 2;
pub const ENV_TARUCANN: i32 = 3;

/// The literal attack handicap of every ground hit except the POW Block.
pub const GROUND_HANDICAP: u8 = 9;

/// `FTCOMMON_TORNADO_RELEASE_WAIT` / `FTCOMMON_TORNADO_PICKUP_WAIT`.
pub const TWISTER_RELEASE_WAIT: i32 = 60;
pub const TWISTER_PICKUP_WAIT: u16 = 60;
/// `FTCOMMON_TARUCANN_*`.
pub const TARUCANN_RELEASE_WAIT: i32 = 180;
pub const TARUCANN_SHOOT_WAIT: i32 = 10;
pub const TARUCANN_PICKUP_WAIT: u16 = 16;
/// `fp->acid_wait = 30` and `fp->damagefloor_wait = 16`.
pub const ACID_WAIT: u16 = 30;
pub const DAMAGEFLOOR_WAIT: u16 = 16;

/// `GRAttackColl`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GroundAttack {
    pub kind: i32,
    pub damage: i32,
    pub angle: i32,
    pub kb_scale: i32,
    pub kb_weight: i32,
    pub kb_base: i32,
    pub element: i32,
}

impl GroundAttack {
    /// Seven big-endian words, in source field order.
    pub fn from_words(w: [i32; 7]) -> Self {
        GroundAttack {
            kind: w[0],
            damage: w[1],
            angle: w[2],
            kb_scale: w[3],
            kb_weight: w[4],
            kb_base: w[5],
            element: w[6],
        }
    }

    fn hitbox(self, damage: i32) -> crate::attack::Hitbox {
        crate::attack::Hitbox {
            damage,
            offset: Vec3::ZERO,
            radius: 0.0,
            angle: self.angle,
            kb_scale: self.kb_scale,
            kb_weight: self.kb_weight,
            kb_base: self.kb_base,
            element: Element::from_raw(self.element as u32),
            shield_damage: 0,
        }
    }
}

/// `FTThrowHitDesc` as the Twister and Barrel Cannon read it from their
/// stage files. `status_id` is ignored by both callers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HazardThrow {
    pub damage: i32,
    pub angle: i32,
    pub kb_scale: i32,
    pub kb_weight: i32,
    pub kb_base: i32,
    pub element: i32,
}

impl HazardThrow {
    /// Seven big-endian words, in source field order (`status_id` first).
    pub fn from_words(w: [i32; 7]) -> Self {
        HazardThrow {
            damage: w[1],
            angle: w[2],
            kb_scale: w[3],
            kb_weight: w[4],
            kb_base: w[5],
            element: w[6],
        }
    }
}

/// `dFTMainGroundHitCollisionAttributes`, from the ROM
/// (`TableId::GroundHitAttacks`).
pub static DAMAGE_FLOORS: ssb_tables::Decoded<[GroundAttack; 6]> = ssb_tables::Decoded::new(|| {
    static WORDS: ssb_tables::Table<[[i32; 7]; 6]> =
        ssb_tables::Table::new(ssb_tables::TableId::GroundHitAttacks);
    WORDS.map(GroundAttack::from_words)
});

/// `nMPMaterial*` values that `ftMainGetGroundHitObstacle` tests.
pub mod material {
    pub const FIRE_WEAK_S1: u16 = 7;
    pub const FIRE_STRONG_S1: u16 = 8;
    pub const FIRE_WEAK_HI1: u16 = 9;
    pub const SPIKES: u16 = 10;
    pub const FIRE_WEAK_HI2: u16 = 11;
    pub const DETECT: u16 = 14;
    pub const FIRE_WEAK_HI3: u16 = 15;
}

/// The hazard fields of `FTStruct` and the two statuses' `status_vars`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct HazardState {
    pub twister_wait: u16,
    pub tarucann_wait: u16,
    pub acid_wait: u16,
    pub damagefloor_wait: u16,
    /// `coll_data.vel_push`: Whispy's wind, added on the first map substep
    /// and cleared at the end of `ftMainProcUpdateInterrupt`.
    pub vel_push: Vec3,
    /// `status_vars.common.{twister,tarucann}.release_wait`.
    pub release_wait: i32,
    /// `status_vars.common.tarucann.shoot_wait`.
    pub shoot_wait: i32,
    /// The captor's `DObj` translation, published by the stage before
    /// fighter physics (the stage process runs first at priority 4).
    pub anchor: Vec3,
    /// The barrel's `rotate.z`, published with [`Self::anchor`].
    pub barrel_rotate: f32,
    /// `grJungleTaruCannAddAnimShoot`, raised by the status and consumed by
    /// the stage before anything reads the barrel's child pose.
    pub shoot_request: bool,
    /// `DObj::rotate.y` while spinning in the Twister. Presentation only.
    pub twister_rotate_y: f32,
    /// The stage file's `FTThrowHitDesc` for its captor, published by the
    /// stage (`llGRHyruleMapTwisterThrowHitDesc`, `llGRJungleMapTaruCannThrowHitDesc`).
    pub throw: Option<HazardThrow>,
}

/// Whether the fighter is inside a stage captor.
pub fn is_captured(s: AnyStatus) -> bool {
    matches!(s, AnyStatus::Common(Status::Twister | Status::TaruCann))
}

/// `ftParamGetBestHitStatusAll`.
pub fn best_hit_status_all(f: &Fighter) -> HitStatus {
    let n = crate::hurtbox::damage_colls(f.kind).map_or(0, |d| d.len());
    let parts = &f.damage_colls.hitstatus[..n.min(f.damage_colls.hitstatus.len())];
    let mut best = parts.first().copied().unwrap_or(HitStatus::Normal);
    if best != HitStatus::Normal {
        for &h in &parts[1..] {
            if h == HitStatus::None {
                break;
            }
            if best > h {
                best = h;
            }
        }
    }
    best.max(f.hitstatus)
        .max(combat::star_hitstatus(f))
        .max(combat::special_hitstatus(f))
}

/// `ftParamGetGroundHazardKnockback` (US only): no damage ratio.
#[allow(clippy::too_many_arguments)]
pub fn ground_hazard_knockback(
    percent_damage: u16,
    recent_damage: i32,
    hit_damage: i32,
    kb_weight: i32,
    kb_scale: i32,
    kb_base: i32,
    weight: f32,
    attack_handicap: u8,
    defend_handicap: u8,
) -> f32 {
    let scale = kb_scale as f32 * 0.01;
    let base = if kb_weight != 0 {
        (((1.0 + (10.0 * kb_weight as f32 * 0.05)) * weight * 1.4) + 18.0) * scale + kb_base as f32
    } else {
        let add = percent_damage as f32 + recent_damage as f32;
        ((((add * 0.1) + (add * hit_damage as f32 * 0.05)) * weight * 1.4) + 18.0) * scale
            + kb_base as f32
    };
    crate::attack::random_knockback(
        crate::stale::apply_ratio_and_handicap(base, 100, attack_handicap, defend_handicap)
            .min(2500.0),
    )
}

// ---------------------------------------------------------------------------
// Search
// ---------------------------------------------------------------------------

/// `ftMainSearchHitHazard`, run first in `ftMainProcSearchCatch`.
/// `others` lists every other fighter's status and barrel link.
pub fn search_hit_hazard(
    f: &mut Fighter,
    stage: &mut Stage,
    objects: &mut dyn StageObjects,
    others: &[AnyStatus],
) {
    // `if (!(fp->is_ghost))` wraps the whole search (`ftmain.c:1685`): a
    // ghost's waits hold and no obstacle's `proc_update` runs for it.
    if f.dead.is_ghost {
        return;
    }
    if f.hitlag == 0 {
        f.hazard.twister_wait = f.hazard.twister_wait.saturating_sub(1);
        f.hazard.tarucann_wait = f.hazard.tarucann_wait.saturating_sub(1);
    }
    let barrel_taken = others.contains(&AnyStatus::Common(Status::TaruCann));
    if let Some((kind, anchor)) = stage.check_obstacles(f, objects, barrel_taken) {
        f.hazard.anchor = anchor;
        match kind {
            ENV_TWISTER => set_twister(f),
            ENV_TARUCANN => {
                f.hazard.barrel_rotate = stage.barrel_rotate();
                set_tarucann(f);
            }
            _ => {}
        }
    }
}

/// `ftMainGetGroundHitObstacle`: the damaging floor under a grounded fighter.
pub fn damage_floor(f: &Fighter) -> Option<GroundAttack> {
    if f.hazard.damagefloor_wait != 0 || !f.is_grounded() {
        return None;
    }
    let floor = f.floor?;
    let index = match floor.flags & crate::collision::flags::MATERIAL {
        material::FIRE_WEAK_S1 => 0,
        material::FIRE_STRONG_S1 => 1,
        material::FIRE_WEAK_HI1 => 2,
        material::SPIKES => 3,
        material::FIRE_WEAK_HI2 => 4,
        material::FIRE_WEAK_HI3 => 5,
        _ => return None,
    };
    Some(DAMAGE_FLOORS[index])
}

/// `ftMainSearchGroundHit`, last in `ftMainProcSearchHitAll`.
pub fn search_ground_hit(f: &mut Fighter, stage: &Stage) {
    // `ftMainSearchHitHazard` and `ftMainProcSearchHitAll` skip a ghost.
    if f.dead.is_ghost {
        return;
    }
    if f.hitlag == 0 {
        f.hazard.acid_wait = f.hazard.acid_wait.saturating_sub(1);
        f.hazard.damagefloor_wait = f.hazard.damagefloor_wait.saturating_sub(1);
    }
    if best_hit_status_all(f) != HitStatus::Normal {
        return;
    }
    if let Some((attack, handicap, damage_port, damage_player_num)) = stage.check_hazards(f) {
        update_damage_stat_ground(
            f,
            attack,
            attack.kind,
            handicap,
            damage_port,
            damage_player_num,
        );
    }
    if let Some(attack) = damage_floor(f) {
        update_damage_stat_ground(f, attack, attack.kind, GROUND_HANDICAP, None, None);
    }
}

/// `ftMainUpdateDamageStatGround`. `damage_port` and `damage_player_num`
/// are the POW Block's `ip->damage_port` and `ip->damage_player_num`,
/// `None` for every other attack.
fn update_damage_stat_ground(
    f: &mut Fighter,
    attack: GroundAttack,
    kind: i32,
    handicap: u8,
    damage_port: Option<u8>,
    damage_player_num: Option<u8>,
) {
    let damage = crate::attack::captured_damage(f, attack.damage);
    let queued = f.hits.damage_queue;
    let accepted = combat::check_get_update_damage(f, damage);
    if accepted {
        let entry = HitLogEntry {
            stat: crate::spgame::live::AttackStat::default(),
            object: if kind == ENV_ACID {
                crate::spgame::bonus::DamageObject::Acid
            } else {
                crate::spgame::bonus::DamageObject::Other
            },
            source: HitSource::Direct {
                lr: f.facing.sign(),
            },
            hitbox: attack.hitbox(attack.damage),
            attacker_pos: f.pos,
            attack_handicap: handicap,
            placement: 0,
            damage_joint: 0,
            // Acid keeps `damage_player`; the POW Block credits its
            // `damage_port` and passes on its `damage_player_num`
            // (`ftmain.c:2966-2972`); the other stage attacks set
            // `GMCOMMON_PLAYERS_MAX` and 0.
            attacker: match (kind, damage_port) {
                (ENV_ACID, _) => combat::DamageBy::Keep,
                (ENV_POWER_BLOCK, Some(p)) => combat::DamageBy::Player(p),
                _ => combat::DamageBy::World,
            },
            attacker_num: if kind == ENV_POWER_BLOCK {
                damage_player_num
            } else {
                None
            },
            // `ftMainProcessHitCollisionStatsMain` makes no effect for the
            // stage.
            effect: None,
        };
        combat::push_log(f, entry);
    }
    match kind {
        ENV_ACID => {
            f.hazard.acid_wait = ACID_WAIT;
            crate::sound::play_fgm(crate::sound::id::nSYAudioFGMFloorDamageFire);
        }
        // `ftParamUpdatePlayerBattleStats(ip->damage_port, fp->player,
        // damage)` with the damage `ftMainCheckGetUpdateDamage` let through.
        ENV_POWER_BLOCK => {
            if accepted {
                f.record_combo_damage(damage_port, f.hits.damage_queue - queued);
            }
        }
        4..=9 => {
            f.hazard.damagefloor_wait = DAMAGEFLOOR_WAIT;
            crate::sound::play_fgm(if kind == 7 {
                crate::sound::id::nSYAudioFGMShockML
            } else {
                crate::sound::id::nSYAudioFGMFloorDamageFire
            });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Statuses
// ---------------------------------------------------------------------------

/// The common entry of both setters: drop a heavy item and the grab, set
/// the status at `anim_speed`, play its first frame and stop.
fn enter(f: &mut Fighter, status: Status, anim_speed: f32) {
    crate::item_throw::drop_heavy_item(f);
    if f.grab.catch.is_some() {
        crate::grab::release_on_hit(f);
    } else {
        crate::grab::release_on_capture_hit(f);
    }
    let timing = StatusTiming {
        anim_speed,
        ..StatusTiming::unknown()
    };
    status::set_status(f, status, 0.0, timing);
    status::play_anim_events(f);
    crate::physics::stop_all(&mut f.physics);
    f.hazard.release_wait = 0;
    f.hazard.shoot_wait = 0;
    f.hazard.shoot_request = false;
    f.grab.capture_immune_mask = crate::grab::catch_kind::ALL;
}

/// `ftCommonTwisterSetStatus` @ 0x80143BC4.
pub fn set_twister(f: &mut Fighter) {
    // `ftParamStopVoiceRunProcDamage`.
    crate::fighter_sound::stop_voice(f);
    if f.is_grounded() {
        f.become_airborne();
    }
    enter(f, Status::Twister, 1.0);
    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMHyruleTwisterTrapped);
}

/// `ftCommonTaruCannSetStatus` @ 0x80143F30.
pub fn set_tarucann(f: &mut Fighter) {
    // `ftParamStopVoiceRunProcDamage`.
    crate::fighter_sound::stop_voice(f);
    // `ftMainSetStatus(..., 0.0F, 0.0F, ...)`: the status has no motion
    // (Script ID -1), so neither the frame nor the speed is applied
    // (`gcSetAnimSpeed` is inside the motion branch): the previous clip
    // plays on at its own rate, and the setter's play advances it once
    // more (N64 trace `b30set/jg3`, frame 226).
    let speed = status::clip_speed(f);
    enter(f, Status::TaruCann, speed);
    crate::hurtbox::set_hit_status_all(f, HitStatus::Intangible);
    f.is_invisible = true;
    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMJungleTaruCannEnter);
}

/// `proc_update` and `proc_interrupt` of both statuses. Returns `false` when
/// neither is current.
pub fn update(f: &mut Fighter, current: Status) -> bool {
    let throw = f.hazard.throw;
    match current {
        Status::Twister => {
            f.hazard.release_wait += 1;
            if f.hazard.release_wait >= TWISTER_RELEASE_WAIT {
                if let Some(t) = throw {
                    shoot_twister(f, t);
                }
            }
            true
        }
        Status::TaruCann => {
            if f.hazard.shoot_wait != 0 {
                f.hazard.shoot_wait -= 1;
                if f.hazard.shoot_wait == TARUCANN_SHOOT_WAIT / 2 {
                    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMJungleTaruCannShoot);
                }
                if f.hazard.shoot_wait == 0 {
                    if let Some(t) = throw {
                        shoot_tarucann(f, t);
                    }
                    return true;
                }
            }
            f.hazard.release_wait += 1;
            if f.hazard.release_wait >= TARUCANN_RELEASE_WAIT && f.hazard.shoot_wait == 0 {
                f.hazard.shoot_wait = TARUCANN_SHOOT_WAIT;
                f.hazard.shoot_request = true;
            }
            // `ftCommonTaruCannProcInterrupt`.
            if f.hazard.shoot_wait == 0 && f.button_tap().contains(N64Buttons::A | N64Buttons::B) {
                f.hazard.shoot_wait = TARUCANN_SHOOT_WAIT;
                f.hazard.shoot_request = true;
            }
            true
        }
        _ => false,
    }
}

/// `ftCommonTwisterShootFighter` @ 0x80143CC4.
fn shoot_twister(f: &mut Fighter, t: HazardThrow) {
    f.pos.z = 0.0;
    let knockback = crate::attack::knockback(
        f.damage,
        t.damage,
        t.damage,
        t.kb_weight,
        t.kb_scale,
        t.kb_base,
        f.attributes.weight,
        GROUND_HANDICAP,
        f.handicap,
    );
    let damage = if best_hit_status_all(f) != HitStatus::Normal {
        0
    } else {
        t.damage
    };
    // `damage_player_num` 0 (ftcommontwister.c:106).
    f.damage_player_num = None;
    crate::attack::init_damage_vars_sfx(
        f,
        None,
        damage,
        knockback,
        t.angle,
        f.facing.sign(),
        0,
        Element::from_raw(t.element as u32),
        true,
        true,
    );
    crate::spgame::live::hit(
        f,
        DamageBy::World,
        crate::spgame::live::AttackStat::default(),
        crate::spgame::bonus::DamageObject::Twister,
    );
    if damage != 0 {
        crate::combat::update_damage(f, damage);
    }
    f.hazard.twister_wait = TWISTER_PICKUP_WAIT;
}

/// `ftCommonTaruCannShootFighter` @ 0x80144038. The barrel damage feeds
/// only the knockback; the source never adds it to the percentage.
fn shoot_tarucann(f: &mut Fighter, t: HazardThrow) {
    f.pos.z = 0.0;
    let knockback = ground_hazard_knockback(
        f.damage,
        t.damage,
        t.damage,
        t.kb_weight,
        t.kb_scale,
        t.kb_base,
        f.attributes.weight,
        GROUND_HANDICAP,
        GROUND_HANDICAP,
    );
    let lr = f.facing.sign();
    // `I_CLC_RTOD32` truncates toward zero, as does the C division.
    let degrees = ((f.hazard.barrel_rotate / core::f32::consts::PI) * 180.0) as i32;
    let mut angle = degrees * -(lr as i32) + 90;
    angle -= (angle / 360) * 360;
    // `damage_player_num` 0 (ftcommontarucann.c:111).
    f.damage_player_num = None;
    crate::attack::init_damage_vars_sfx(
        f,
        Some(AnyStatus::Common(Status::DamageFlyRoll)),
        t.damage,
        knockback,
        angle,
        lr,
        0,
        Element::from_raw(t.element as u32),
        false,
        true,
    );
    crate::spgame::live::hit(
        f,
        DamageBy::World,
        crate::spgame::live::AttackStat::default(),
        crate::spgame::bonus::DamageObject::Other,
    );
    // `fp->playertag_wait = 0` (`ftcommontarucann.c:114`): the tag the
    // launch's `ftParamSetPlayerTagWait` scheduled stays hidden.
    f.interface.tag_wait = 0;
    f.hazard.tarucann_wait = TARUCANN_PICKUP_WAIT;
}

/// `proc_physics` of both statuses: TopN's target this frame, for
/// [`project_map`] after the dead check. `None` when neither is current.
pub fn physics(f: &mut Fighter) -> Option<Vec3> {
    let target = match f.status.status {
        AnyStatus::Common(Status::Twister) => {
            // `ftCommonTwisterProcPhysics` @ 0x80143A20.
            let t = f.hazard.release_wait as f32 * 0.016_666_668;
            let mul = ((400.0 * t) + 100.0) * 0.5;
            let spin = (1800.0 * t) * core::f32::consts::PI / 180.0;
            let (sin, cos) = ssb_engine::math::lb_sin_cos(spin);
            let goal = f.hazard.anchor + Vec3::new(mul * cos, 500.0 * t, mul * sin);
            let mut vel = goal - f.pos;
            let mag = ssb_engine::math::sqrt(vel.x * vel.x + vel.y * vel.y + vel.z * vel.z);
            if mag > 50.0 {
                vel *= 50.0 / mag;
            }
            f.physics.vel_air = vel;
            f.hazard.twister_rotate_y = f.facing.sign() * core::f32::consts::FRAC_PI_2 + spin;
            f.pos + vel
        }
        // `ftCommonTaruCannProcPhysics`: the fighter sits at the barrel.
        AnyStatus::Common(Status::TaruCann) => f.hazard.anchor,
        _ => return None,
    };
    Some(target)
}

/// `proc_map` of both statuses (`mpCommonProcFighterProject`) from TopN to
/// the [`physics`] target.
pub fn project_map<I, F>(f: &mut Fighter, target: Vec3, surfaces: &F)
where
    F: crate::map::SurfaceSet<I>,
    I: IntoIterator<Item = crate::weapon::MapSurface>,
{
    // `MAP_PROC_TYPE_PROJECT` (mpcommon.c:520-533): a floor puts the body
    // on its line (`mpProcessSetCollideFloor`), the substeps go on, and it
    // stays airborne.
    let push = core::mem::take(&mut f.hazard.vel_push);
    let from = f.pos;
    let moved = crate::map::move_air_pushed(
        &f.coll,
        from,
        target,
        push,
        crate::map::AirOptions {
            project: true,
            ..Default::default()
        },
        surfaces.borrowed(),
    );
    f.pos = moved.moved.pos;
    f.floor = None;
    f.map_contacts = moved.contacts;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fighter::FighterKind;

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn damage_floors_follow_the_source_table() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = crate::fighter::Situation::Ground;
        f.floor = Some(crate::ground::Standing {
            line: 0,
            flags: material::SPIKES,
            normal: ssb_engine::math::Vec2::new(0.0, 1.0),
        });
        assert_eq!(damage_floor(&f).unwrap().kind, 7);
        f.hazard.damagefloor_wait = 1;
        assert!(damage_floor(&f).is_none());
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn ground_knockback_skips_the_damage_ratio_and_clamps() {
        let kb = ground_hazard_knockback(0, 0, 0, 0, 100, 3000, 1.0, 9, 9);
        assert_eq!(kb, 2500.0);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn barrel_angle_truncates_like_the_source() {
        // 0.07 rad * 3 = 12.03°; facing right: -12 + 90 = 78.
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.hazard.barrel_rotate = 0.21;
        let t = HazardThrow::from_words([0, 10, 0, 100, 0, 50, 0]);
        shoot_tarucann(&mut f, t);
        assert_eq!(f.hazard.tarucann_wait, TARUCANN_PICKUP_WAIT);
        assert_eq!(f.status.status, AnyStatus::Common(Status::DamageFlyRoll));
        assert_eq!(f.damage, 0, "the barrel adds no percentage");
        assert_eq!(f.damage_player, None);
        assert_eq!(f.stats.damage_count, 1);
        assert_eq!(
            f.stats.damage_object,
            crate::spgame::bonus::DamageObject::Other
        );
    }

    /// `ftMainProcParams` (`ftmain.c:3862-3865`): a hit with knockback on a
    /// fighter in the Twister only flashes it (`nFTDamageKindColAnim`); the
    /// damage counts and the Twister keeps it.
    /// `ftCommonTwisterSetStatus` (`ftcommontwister.c:73-76`): a grounded
    /// fighter leaves through `mpCommonSetFighterAir` and spends its ground
    /// jump; an airborne one keeps its count.
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_twister_spends_a_grounded_fighters_ground_jump() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = crate::fighter::Situation::Ground;
        f.physics.jumps_used = 0;
        set_twister(&mut f);
        assert_eq!(f.physics.jumps_used, 1);

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = crate::fighter::Situation::Air;
        f.physics.jumps_used = 2;
        set_twister(&mut f);
        assert_eq!(f.physics.jumps_used, 2);
    }

    /// `ftCommonTaruCannSetStatus` passes frame 0 and speed 0, but the
    /// status has no motion (Script ID -1): `ftMainSetStatus` applies
    /// neither, so the Fall clip plays on at 1 and the setter's
    /// `ftMainPlayAnimEventsAll` advances it once more (9 -> 0 on Mario's
    /// ten-frame loop; N64 trace `b30set/jg3` frames 225-228).
    /// `ftCommonTwisterSetStatus` has a motion and passes 1: the play leaves
    /// 1, and the clock runs on.
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_barrel_plays_the_previous_clip_on_and_the_twister_restarts() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.situation = crate::fighter::Situation::Air;
        status::set_status(&mut f, Status::Fall, 0.0, status::StatusTiming::unknown());
        for _ in 0..9 {
            status::play_anim(&mut f);
        }
        assert_eq!(f.status.anim_frame, 9.0);
        set_tarucann(&mut f);
        assert_eq!(f.status.anim_frame, 0.0);
        for _ in 0..5 {
            status::update(&mut f);
        }
        assert_eq!(f.status.status, AnyStatus::Common(Status::TaruCann));
        assert_eq!(f.status.anim_frame, 5.0);
        assert_eq!(f.hazard.release_wait, 5);

        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        set_twister(&mut f);
        assert_eq!(f.status.anim_frame, 1.0);
        status::update(&mut f);
        assert_eq!(f.status.anim_frame, 2.0);
    }

    /// Both setters drop a heavy item first (`ftSetupDropItem`); a light
    /// one stays in hand.
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_stage_captures_drop_a_heavy_item() {
        type Setter = fn(&mut Fighter);
        for (set, name) in [
            (set_tarucann as Setter, "barrel"),
            (set_twister as Setter, "twister"),
        ] {
            for weight in [
                crate::item::ItemWeight::Heavy,
                crate::item::ItemWeight::Light,
            ] {
                let mut f = Fighter::new(FighterKind::Mario, 0, 3);
                f.items.held = Some(crate::item::HeldItem {
                    slot: 0,
                    kind: crate::item::ItemKind::Target,
                    ty: crate::item::ItemType::Throw,
                    weight,
                });
                set(&mut f);
                assert_eq!(
                    f.items.held.is_none(),
                    weight == crate::item::ItemWeight::Heavy,
                    "{name} {weight:?}"
                );
            }
        }
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn a_hit_in_the_twister_only_flashes() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        set_twister(&mut f);
        let hit = crate::attack::Hitbox {
            damage: 12,
            offset: Vec3::ZERO,
            radius: 80.0,
            angle: 361,
            kb_scale: 100,
            kb_weight: 0,
            kb_base: 60,
            element: crate::combat::Element::Normal,
            shield_damage: 0,
        };
        let outcome = crate::attack::apply_hitbox_at(&hit, f.pos, 9, &mut f);
        assert_eq!(outcome, crate::attack::HitOutcome::Damaged);
        assert_eq!(f.damage, 12);
        assert_eq!(f.status.status, AnyStatus::Common(Status::Twister));
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn twister_launch_replaces_the_last_player_hit_even_when_intangible() {
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.damage_player = Some(1);
        f.stats.enable();
        crate::hurtbox::set_hit_status_all(&mut f, HitStatus::Intangible);
        shoot_twister(&mut f, HazardThrow::from_words([0, 10, 0, 100, 0, 50, 0]));
        assert_eq!(f.damage, 0);
        assert_eq!(f.damage_player, None);
        assert_eq!(
            f.stats.damage_object,
            crate::spgame::bonus::DamageObject::Twister
        );
        assert_eq!(
            f.stats.drain().collect::<alloc::vec::Vec<_>>(),
            [crate::spgame::live::Event::Defend {
                player: None,
                flags: crate::spgame::live::Flags(0)
            }]
        );
    }

    /// A tumble of 130 or more schedules the tag at 10
    /// (`ftcommondamage.c:646`); the barrel then clears it to 0
    /// (`ftcommontarucann.c:114`), the Tornado does not.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_barrel_shot_clears_the_player_tag_wait() {
        let t = HazardThrow::from_words([0, 10, 0, 100, 0, 3000, 0]);
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.interface.tag_wait = 1;
        shoot_twister(&mut f, t);
        assert_eq!(f.interface.tag_wait, 10, "twister");
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        f.interface.tag_wait = 1;
        shoot_tarucann(&mut f, t);
        assert_eq!(f.interface.tag_wait, 0, "barrel");
    }

    /// The Tornado and the barrel run `ftCommonDamageInitDamageVars`, so
    /// Smash DI is armed (`ftcommontwister.c:106`, `ftcommontarucann.c:111`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_stage_throws_set_smash_di() {
        let t = HazardThrow::from_words([0, 10, 0, 100, 0, 50, 0]);
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        shoot_twister(&mut f, t);
        assert!(f.is_smash_di, "twister");
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        shoot_tarucann(&mut f, t);
        assert!(f.is_smash_di, "barrel");
    }
}
