//! Fighter physics.
//!
//! A direct port of `src/ft/ftphysics.c` from the decompilation. Every
//! function here corresponds to a named original, and the original's address
//! is quoted so the two can be diffed.
//!
//! Two things are preserved deliberately, even where they look like quirks:
//!
//! * **`f32` throughout.** The original is float-based (the N64 has an FPU and
//!   Smash uses it), so there is no fixed-point representation to recover.
//!   Matching float semantics is what makes replay comparison meaningful.
//! * **Asymmetric zero-crossing tests.** Ground friction clamps with `> 0.0`
//!   / `< 0.0` while air friction clamps with `>= 0.0` / `<= 0.0`. That
//!   difference is in the original and is observable: a fighter whose air
//!   speed lands exactly on the friction value stops, where the ground
//!   equivalent would not. Do not "tidy" these into a shared helper.

use ssb_engine::math::Vec3;
use ssb_tables::{Hot, Table, TableId};

/// Per-frame displacement and pitch from a fighter animation's hidden TransN
/// joint. The renderer/runtime supplies this; gameplay deliberately owns only
/// the portable sampled result, never a skeleton or pack dependency.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RootMotion {
    pub delta: Vec3,
    pub rotate_z: f32,
    /// TransN's translation itself, which the battle entry places the
    /// fighter by (`ftCommonAppearProcPhysics`, RE-402).
    pub translate: Vec3,
}

/// The subset of `FTAttributes` the physics functions read.
///
/// The full struct (`src/ft/fttypes.h`) also carries animation lengths, SFX
/// ids, camera offsets and per-move flags; those belong to other systems.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PhysicsAttributes {
    /// `FTAttributes::size`: the TopN scale `ftManagerMakeFighter` gives the
    /// fighter (Donkey Kong 1.25, Giant Donkey Kong 2.0).
    pub size: f32,
    /// Ground deceleration, scaled by the floor material's friction.
    pub traction: f32,
    pub dash_speed: f32,
    pub dash_decel: f32,
    pub run_speed: f32,
    pub walk_speed_mul: f32,
    /// Horizontal velocity imparted by a grounded jump.
    pub jump_vel_x: f32,
    pub jump_height_mul: f32,
    pub jump_height_base: f32,
    pub jumpaerial_vel_x: f32,
    pub jumpaerial_height: f32,
    /// Air drift acceleration per frame.
    pub air_accel: f32,
    /// Cap on horizontal air speed from drift.
    pub air_speed_max_x: f32,
    /// Horizontal air deceleration per frame when not drifting.
    pub air_friction: f32,
    /// Downward acceleration per frame.
    pub gravity: f32,
    /// Normal terminal velocity (a positive magnitude).
    pub tvel_base: f32,
    /// Fast-fall terminal velocity (a positive magnitude).
    pub tvel_fast: f32,
    pub jumps_max: i32,
    /// Knockback multiplier. Higher means *less* launch distance.
    pub weight: f32,

    // Timings the status machine needs. These are animation lengths in the
    // sense of "how many frames the status runs for", and they live in
    // `FTAttributes` rather than in animation data — which is why jumpsquat
    // and dash-to-run work while dash, turn and landing cannot yet end on
    // their own (see `crate::status::StatusTiming`).
    /// Jumpsquat length in frames. Mario 3, Link 7, Metal Mario 8.
    pub kneebend_anim_length: f32,
    /// Frames of dash before it may become a run. Mario 14.
    pub dash_to_run: f32,
    /// Walk animation lengths, used to keep the legs in phase when switching
    /// between walk speeds. Mario 90 / 60 / 40.
    pub walkslow_anim_length: f32,
    pub walkmiddle_anim_length: f32,
    pub walkfast_anim_length: f32,
}

impl PhysicsAttributes {
    /// Mario's: `dMarioMain_attr`, file 203 at `0x428` (US `size` 1.12;
    /// the JP build's is 1.0). ROM data in the pack's `TABLES` section
    /// (`TableId::MarioPhysics`), never committed; zeros in stub builds.
    #[inline]
    pub fn mario() -> PhysicsAttributes {
        MARIO.get().0
    }

    /// The fields from `TableId::MarioPhysics`' words, in its order.
    const fn from_words(w: &[u32; MARIO_WORDS]) -> Self {
        PhysicsAttributes {
            size: f32::from_bits(w[0]),
            traction: f32::from_bits(w[1]),
            dash_speed: f32::from_bits(w[2]),
            dash_decel: f32::from_bits(w[3]),
            run_speed: f32::from_bits(w[4]),
            walk_speed_mul: f32::from_bits(w[5]),
            jump_vel_x: f32::from_bits(w[6]),
            jump_height_mul: f32::from_bits(w[7]),
            jump_height_base: f32::from_bits(w[8]),
            jumpaerial_vel_x: f32::from_bits(w[9]),
            jumpaerial_height: f32::from_bits(w[10]),
            air_accel: f32::from_bits(w[11]),
            air_speed_max_x: f32::from_bits(w[12]),
            air_friction: f32::from_bits(w[13]),
            gravity: f32::from_bits(w[14]),
            tvel_base: f32::from_bits(w[15]),
            tvel_fast: f32::from_bits(w[16]),
            jumps_max: w[17] as i32,
            weight: f32::from_bits(w[18]),
            kneebend_anim_length: f32::from_bits(w[19]),
            dash_to_run: f32::from_bits(w[20]),
            walkslow_anim_length: f32::from_bits(w[21]),
            walkmiddle_anim_length: f32::from_bits(w[22]),
            walkfast_anim_length: f32::from_bits(w[23]),
        }
    }
}

/// `TableId::MarioPhysics`: `ssb_tablegen`'s `physics::FIELDS` words in
/// [`PhysicsAttributes`]' field order, then `map_coll`'s four.
const MARIO_WORDS: usize = 28;
static MARIO_TABLE: Table<[u32; MARIO_WORDS]> = Table::new(TableId::MarioPhysics);

fn decode_mario() -> (PhysicsAttributes, [f32; 4]) {
    let w = MARIO_TABLE.get();
    (
        PhysicsAttributes::from_words(w),
        [24, 25, 26, 27].map(|i| f32::from_bits(w[i])),
    )
}

/// Mario's physics head and `map_coll`. A new fighter copies the head
/// ([`Default`]), as `ftManagerMakeFighter` does from `FTAttributes`.
pub(crate) static MARIO: Hot<(PhysicsAttributes, [f32; 4])> = Hot::new(
    (PhysicsAttributes::from_words(&[0; MARIO_WORDS]), [0.0; 4]),
    decode_mario,
);

/// `dMarioMain_attr.map_coll`: `top`, `center`, `bottom`, `width`.
#[inline]
pub(crate) fn mario_map_coll() -> [f32; 4] {
    MARIO.get().1
}

impl Default for PhysicsAttributes {
    /// Mario's. He is the roster's reference character and the one every
    /// on-device test uses, so defaulting to real numbers beats defaulting to
    /// invented ones that quietly rescale every result.
    fn default() -> Self {
        PhysicsAttributes::mario()
    }
}

/// A fighter's velocity state.
///
/// Ground and air velocity are stored separately, exactly as the original
/// does: `vel_ground` is a single X axis along the floor, `vel_air` is a full
/// 3D vector. Transitioning between them is an explicit transfer, not a shared
/// representation — see [`transfer_ground_to_air`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PhysicsState {
    /// Along-floor velocity. Only X is meaningful.
    pub vel_ground: Vec3,
    /// Airborne velocity.
    pub vel_air: Vec3,
    /// `vel_damage_air`: velocity from being hit, which decays
    /// independently of the status's own physics ([`update_damage_velocity`]).
    pub vel_knockback: Vec3,
    /// `vel_damage_ground`: the along-floor magnitude a grounded fighter's
    /// damage velocity decays through.
    pub vel_damage_ground: f32,
    pub is_fastfall: bool,
    pub jumps_used: i32,
    /// `vel_jostle_x`/`vel_jostle_z`: the push from overlapping another
    /// grounded fighter on the same floor line ([`crate::fighter::jostle`]).
    pub vel_jostle_x: f32,
    pub vel_jostle_z: f32,
}

/// The depth axis is clamped to this magnitude.
///
/// From `ftPhysicsSetGroundVelTransferAir`: a fighter's Z position is held
/// within ±60 units. Smash is a 2D fighter staged in a 3D scene, and this is
/// what keeps it that way.
pub const Z_LIMIT: f32 = 60.0;

/// `ftPhysicsApplyGroundVelTransN` @ 0x800D8C14, reduced to the port's
/// X-only ground plane. Mario's model-forward axis is animation Z; facing
/// turns that local displacement into the stage's X axis.
///
/// `facing` is the sign of TopN's yaw ([`crate::fighter::Fighter::topn_lr`]),
/// which `lr * rotate.y < 0` makes the step follow. The step is scaled by
/// TopN's scale, the fighter's `attr->size`
/// (`DObjGetStruct(fighter_gobj)->scale`): a roll or a tilt carries Mario
/// 1.12 times its clip's TransN (RE-466).
///
/// The depth step (`ftphysics.c:173-178`) is TransN's local X times
/// `-lr * scale`, flipped with X when `lr * rotate.y < 0`: `-lr` times
/// that flip is `-facing`, the same axis map as the airborne
/// [`apply_air_vel_transn_all`]. `ftPhysicsSetGroundVelTransferAir` adds it
/// to `vel_air.z` after the jostle's clamp (`ftphysics.c:35`); the port's
/// ground step reads it from `vel_ground.z`. `ftMainSetStatus` zeroes it
/// (`ftmain.c:4484`).
pub fn apply_ground_vel_transn(p: &mut PhysicsState, motion: RootMotion, facing: f32, size: f32) {
    p.vel_ground.x = motion.delta.z * size * facing;
    p.vel_ground.z = -motion.delta.x * facing * size;
}

/// `ftPhysicsApplyAirVelTransNAll` @ 0x800D93E4 via
/// `ftPhysicsGetAirVelTransN` @ 0x800D9260. The original's local Z/Y climb is
/// rotated by TransN's pitch, while local X remains the shallow stage axis.
/// Each step is scaled by TopN's scale, `attr->size` (RE-468).
pub fn apply_air_vel_transn_all(p: &mut PhysicsState, motion: RootMotion, facing: f32, size: f32) {
    let (sin, cos) = ssb_engine::math::sin_cos(motion.rotate_z);
    let local_forward = motion.delta.z * facing * size;
    let up = motion.delta.y * size;
    p.vel_air.x = local_forward * cos - up * sin;
    p.vel_air.y = local_forward * sin + up * cos;
    p.vel_air.z = -motion.delta.x * facing * size;
}

/// `ftPhysicsSetGroundVelTransferAir` @ 0x800D8880 (Z clamp portion).
///
/// Clamps the Z component of air velocity so that applying it cannot carry the
/// fighter past ±[`Z_LIMIT`]. Note it adjusts the *velocity*, not the
/// position, so the fighter decelerates into the boundary.
pub fn clamp_z_velocity(pos_z: f32, vel_z: f32) -> f32 {
    if vel_z > 0.0 && pos_z + vel_z > Z_LIMIT {
        Z_LIMIT - pos_z
    } else if pos_z + vel_z < -Z_LIMIT {
        -Z_LIMIT - pos_z
    } else {
        vel_z
    }
}

/// `ftPhysicsClampGroundVel` @ 0x800D8930.
pub fn clamp_ground_vel(p: &mut PhysicsState, clamp: f32) {
    p.vel_ground.x = p.vel_ground.x.clamp(-clamp, clamp);
}

/// `ftPhysicsApplyClampGroundVelStickRange` @ 0x800D89E0: an acceleration
/// scaled by the full stick range. The original adds `stick * vel * lr` to
/// its facing-relative `vel_ground`; the port's is world-space, so the stick
/// adds without the facing (RE-468: a left-facing Tornado sped up where the
/// N64's slowed).
pub fn apply_clamp_ground_vel_stick_range(
    p: &mut PhysicsState,
    stick_x: i8,
    stick_min: i32,
    vel: f32,
    clamp: f32,
) {
    if (stick_x as i32).abs() >= stick_min {
        p.vel_ground.x += stick_x as f32 * vel;
        clamp_ground_vel(p, clamp);
    }
}

/// `ftPhysicsSetGroundVelStickRange` (`ftphysics.c:113`) on the port's
/// world-space ground speed: the facing-relative speed moves to
/// `stick_x * vel` toward the stick, at once when that is faster in its
/// direction, else by `friction` a frame. `lr` is the facing sign.
pub fn set_ground_vel_stick_range(
    p: &mut PhysicsState,
    stick_x: i8,
    lr: f32,
    vel: f32,
    friction: f32,
) {
    let v = stick_x as f32 * vel * lr;
    let mut x = p.vel_ground.x * lr;
    if x >= 0.0 {
        if x < v {
            x = v;
        } else {
            x -= friction;
            if x < v {
                x = v;
            }
        }
    } else if x > v {
        x = v;
    } else {
        x += friction;
        if v < x {
            x = v;
        }
    }
    p.vel_ground.x = x * lr;
}

/// `ftPhysicsSetGroundVelFriction` @ 0x800D8978.
///
/// Decays X toward zero by `friction`, stopping exactly at zero rather than
/// overshooting into a reversal. The original runs on the facing-relative
/// speed; `lr` (the facing sign) takes the port's world speed there and
/// back, so a stop leaves the original's `+0 * lr` (a facing-left stop is
/// `-0`, which signs `vel_air.y` through `ftPhysicsSetGroundVelTransferAir`).
pub fn apply_ground_friction(p: &mut PhysicsState, friction: f32, lr: f32) {
    let mut x = p.vel_ground.x * lr;
    if x < 0.0 {
        x += friction;
        if x > 0.0 {
            x = 0.0;
        }
    } else {
        x -= friction;
        if x < 0.0 {
            x = 0.0;
        }
    }
    p.vel_ground.x = x * lr;
}

/// `ftPhysicsApplyGroundVelFriction` @ 0x800D8B98.
///
/// The floor material scales the character's traction, so ice slides and
/// normal ground does not.
pub fn apply_ground_friction_with_material(
    p: &mut PhysicsState,
    attr: &PhysicsAttributes,
    material_friction: f32,
    lr: f32,
) {
    apply_ground_friction(p, material_friction * attr.traction, lr);
}

/// `ftPhysicsClampAirVelY` @ 0x800D8CF8.
pub fn clamp_air_vel_y(p: &mut PhysicsState, clamp: f32) {
    if p.vel_air.y > clamp {
        p.vel_air.y = clamp;
    }
}

/// `ftPhysicsAddClampAirVelY` @ 0x800D8D34.
pub fn add_clamp_air_vel_y(p: &mut PhysicsState, vel: f32, clamp: f32) {
    p.vel_air.y += vel;
    if p.vel_air.y > clamp {
        p.vel_air.y = clamp;
    }
}

/// `ftPhysicsApplyGravityClampTVel` @ 0x800D8D68.
///
/// Gravity is subtracted every frame and the result floored at `-tvel`. Note
/// this is a *velocity* clamp, not a drag force: a fighter reaches terminal
/// velocity abruptly, not asymptotically.
pub fn apply_gravity_clamp_tvel(p: &mut PhysicsState, gravity: f32, tvel: f32) {
    p.vel_air.y -= gravity;
    if p.vel_air.y < -tvel {
        p.vel_air.y = -tvel;
    }
}

/// `ftPhysicsApplyGravityDefault` @ 0x800D8E50.
pub fn apply_gravity_default(p: &mut PhysicsState, attr: &PhysicsAttributes) {
    apply_gravity_clamp_tvel(p, attr.gravity, attr.tvel_base);
}

/// `ftPhysicsApplyFastFall` @ 0x800D8DA0.
///
/// Fast-falling *sets* Y velocity outright rather than adding to it, so it is
/// an immediate snap to the fast terminal velocity.
pub fn apply_fast_fall(p: &mut PhysicsState, attr: &PhysicsAttributes) {
    p.vel_air.y = -attr.tvel_fast;
}

/// `ftPhysicsClampAirVelX` @ 0x800D8E78.
pub fn clamp_air_vel_x(p: &mut PhysicsState, clamp: f32) {
    p.vel_air.x = p.vel_air.x.clamp(-clamp, clamp);
}

/// `ftPhysicsCheckClampAirVelXDec` @ 0x800D8EDC.
///
/// Bleeds excess horizontal air speed off at a fixed 1.0 units/frame — used
/// after moves that launch a fighter faster than their normal drift cap.
/// Returns whether any decay happened.
pub fn check_clamp_air_vel_x_dec(p: &mut PhysicsState, clamp: f32) -> bool {
    if p.vel_air.x.abs() > clamp {
        p.vel_air.x += if p.vel_air.x >= 0.0 { -1.0 } else { 1.0 };
        if p.vel_air.x.abs() < clamp {
            p.vel_air.x = if p.vel_air.x >= 0.0 { clamp } else { -clamp };
        }
        true
    } else {
        false
    }
}

/// `ftPhysicsApplyAirVelXFriction` @ 0x800D9034.
///
/// The zero-crossing comparisons are `>=` / `<=` here, where the ground
/// equivalent uses `>` / `<`. That asymmetry is in the original.
pub fn apply_air_friction(p: &mut PhysicsState, attr: &PhysicsAttributes) {
    if p.vel_air.x < 0.0 {
        p.vel_air.x += attr.air_friction;
        if p.vel_air.x >= 0.0 {
            p.vel_air.x = 0.0;
        }
    } else {
        p.vel_air.x -= attr.air_friction;
        if p.vel_air.x <= 0.0 {
            p.vel_air.x = 0.0;
        }
    }
}

/// Minimum stick deflection that counts as drifting at all —
/// `FTPHYSICS_AIRDRIFT_CLAMP_RANGE_MIN`.
pub const AIRDRIFT_STICK_MIN: i32 = 8;

/// `ftPhysicsClampAirVelXStickRange` @ 0x800D8FE0.
///
/// Drift is scaled by **how far** the stick is pushed, not just which way:
/// `vel_air.x += stick_x * vel`. At full deflection that is 80 times the
/// per-unit figure, which is why `air_accel` looks so small (Mario's is
/// `0.025`, giving `2.0` per frame at full tilt).
pub fn clamp_air_vel_x_stick_range(
    p: &mut PhysicsState,
    stick_x: i8,
    stick_min: i32,
    vel: f32,
    clamp: f32,
) {
    if (stick_x as i32).abs() >= stick_min {
        p.vel_air.x += stick_x as f32 * vel;
        clamp_air_vel_x(p, clamp);
    }
}

/// `ftPhysicsApplyAirVelDrift` @ 0x800D90F4, minus the gravity it calls first.
///
/// Three things here are easy to get wrong, and the first port got two of them:
///
/// * Drift scales with stick magnitude — see
///   [`clamp_air_vel_x_stick_range`]. Using only the sign makes drift 80x too
///   weak, which looks like "drifting is a bit sluggish" rather than a bug.
/// * Friction is applied **every** frame, including while the stick is held.
///   So the real steady-state drift speed is not the clamp but the clamp minus
///   one frame of friction, and releasing the stick does not change which
///   function runs — only whether acceleration is added first.
/// * Below `|stick_x| < 8` no acceleration is added at all, so the deadzone is
///   a band and not just zero.
///
/// `check_clamp_air_vel_x_dec` runs first and, when a fighter is over their
/// cap from a launch, takes the frame entirely: no drift and no friction until
/// the excess has bled off.
pub fn apply_air_drift(p: &mut PhysicsState, attr: &PhysicsAttributes, stick_x: i8) {
    if check_clamp_air_vel_x_dec(p, attr.air_speed_max_x) {
        return;
    }
    clamp_air_vel_x_stick_range(
        p,
        stick_x,
        AIRDRIFT_STICK_MIN,
        attr.air_accel,
        attr.air_speed_max_x,
    );
    apply_air_friction(p, attr);
}

/// `ftPhysicsApplyAirVelFriction` (`ftphysics.c:379`): gravity, or the
/// fast fall already under way, then air friction. No stick drift and no
/// fast-fall input.
pub fn apply_air_vel_friction(p: &mut PhysicsState, attr: &PhysicsAttributes) {
    if p.is_fastfall {
        apply_fast_fall(p, attr);
    } else {
        apply_gravity_default(p, attr);
    }
    if !check_clamp_air_vel_x_dec(p, attr.air_speed_max_x) {
        apply_air_friction(p, attr);
    }
}

/// `ftPhysicsApplyAirVelDrift` (`ftphysics.c:347`): as
/// [`apply_air_vel_friction`] with the stick's drift. No fast-fall input.
pub fn apply_air_vel_drift(p: &mut PhysicsState, attr: &PhysicsAttributes, stick_x: i8) {
    if p.is_fastfall {
        apply_fast_fall(p, attr);
    } else {
        apply_gravity_default(p, attr);
    }
    apply_air_drift(p, attr, stick_x);
}

/// `ftPhysicsApplyGroundVelTransferAir` @ 0x800D8B78.
///
/// Leaving the ground moves the along-floor velocity into the air vector and
/// zeroes the ground one.
pub fn transfer_ground_to_air(p: &mut PhysicsState) {
    p.vel_air.x = p.vel_ground.x;
    p.vel_ground = Vec3::ZERO;
}

/// `ftPhysicsStopVelAll` @ 0x800D93F0.
pub fn stop_all(p: &mut PhysicsState) {
    p.vel_ground = Vec3::ZERO;
    p.vel_air = Vec3::ZERO;
    p.vel_knockback = Vec3::ZERO;
    p.vel_damage_ground = 0.0;
}

/// `FTPHYSICS_DAMAGE_AIR_DECEL`: the damage velocity an airborne fighter
/// loses per frame along its own direction (`ftMainProcPhysicsMap`).
pub const DAMAGE_AIR_DECEL: f32 = 1.7;

/// `ftMainUpdateVelDamageGround` @ 0x800E1FE0.
fn decay_damage_ground(p: &mut PhysicsState, decel: f32) {
    if p.vel_damage_ground < 0.0 {
        p.vel_damage_ground += decel;
        if p.vel_damage_ground > 0.0 {
            p.vel_damage_ground = 0.0;
        }
    } else {
        p.vel_damage_ground -= decel;
        if p.vel_damage_ground < 0.0 {
            p.vel_damage_ground = 0.0;
        }
    }
}

/// The damage-velocity half of `ftMainProcPhysicsMap` @ 0x800E2048, run
/// after the status's `proc_physics` on every frame outside hitlag,
/// whatever the status. Airborne, the vector shrinks by
/// [`DAMAGE_AIR_DECEL`] along its own angle and stops when either axis
/// changes sign. Grounded, the X component seeds `vel_damage_ground`, which
/// decays by `material * traction * 0.25` and is laid back along the floor
/// (`floor_normal` is `coll_data.floor_angle`).
pub fn update_damage_velocity(
    p: &mut PhysicsState,
    grounded: bool,
    floor_normal: ssb_engine::math::Vec2,
    material_friction: f32,
    traction: f32,
) {
    let v = &mut p.vel_knockback;
    if v.x == 0.0 && v.y == 0.0 {
        return;
    }
    if !grounded {
        let angle = ssb_engine::math::sy_arc_tan2(v.y, v.x);
        let (sin, cos) = ssb_engine::math::sin_cos(angle);
        let (old_x, old_y) = (v.x, v.y);
        v.x -= DAMAGE_AIR_DECEL * cos;
        v.y -= DAMAGE_AIR_DECEL * sin;
        if v.x * old_x < 0.0 || v.y * old_y < 0.0 {
            v.x = 0.0;
            v.y = 0.0;
        }
        p.vel_damage_ground = 0.0;
    } else {
        if p.vel_damage_ground == 0.0 {
            p.vel_damage_ground = p.vel_knockback.x;
        }
        decay_damage_ground(p, material_friction * traction * 0.25);
        p.vel_knockback.x = floor_normal.y * p.vel_damage_ground;
        p.vel_knockback.y = -floor_normal.x * p.vel_damage_ground;
    }
}

/// Total per-frame displacement from every velocity source.
pub fn total_velocity(p: &PhysicsState, grounded: bool) -> Vec3 {
    let base = if grounded { p.vel_ground } else { p.vel_air };
    base + p.vel_knockback
}

/// `pos` advanced by one frame of `ftMainProcPhysicsMap`: the base velocity
/// first (`syVectorAdd3D(topn_translate, &vel_air)`, its depth clamped),
/// then the damage velocity's X and Y on their own. The order is the C's:
/// summing the two velocities first rounds differently (RE-511: Mario's
/// DamageFly height off by one ulp).
pub fn integrated_position(pos: Vec3, p: &PhysicsState, grounded: bool) -> Vec3 {
    let base = if grounded { p.vel_ground } else { p.vel_air };
    let mut out = Vec3::new(
        pos.x + base.x,
        pos.y + base.y,
        pos.z + clamp_z_velocity(pos.z, base.z),
    );
    out.x += p.vel_knockback.x;
    out.y += p.vel_knockback.y;
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn airborne_damage_velocity_loses_1_7_along_its_angle() {
        let mut p = PhysicsState {
            vel_knockback: Vec3::new(30.0, 40.0, 0.0),
            ..Default::default()
        };
        update_damage_velocity(
            &mut p,
            false,
            ssb_engine::math::Vec2::new(0.0, 1.0),
            1.0,
            1.0,
        );
        assert!((p.vel_knockback.x - (30.0 - 1.7 * 0.6)).abs() < 1e-3);
        assert!((p.vel_knockback.y - (40.0 - 1.7 * 0.8)).abs() < 1e-3);
    }

    #[test]
    fn airborne_damage_velocity_stops_instead_of_reversing() {
        let mut p = PhysicsState {
            vel_knockback: Vec3::new(-1.0, 0.0, 0.0),
            ..Default::default()
        };
        update_damage_velocity(
            &mut p,
            false,
            ssb_engine::math::Vec2::new(0.0, 1.0),
            1.0,
            1.0,
        );
        assert_eq!(p.vel_knockback, Vec3::ZERO);
    }

    #[test]
    fn grounded_damage_velocity_slides_down_by_quarter_traction() {
        let mut p = PhysicsState {
            vel_knockback: Vec3::new(-10.0, 0.0, 0.0),
            ..Default::default()
        };
        let flat = ssb_engine::math::Vec2::new(0.0, 1.0);
        update_damage_velocity(&mut p, true, flat, 1.0, 2.0);
        assert_eq!(p.vel_damage_ground, -9.5);
        assert_eq!(p.vel_knockback.x, -9.5);
        for _ in 0..30 {
            update_damage_velocity(&mut p, true, flat, 1.0, 2.0);
        }
        assert_eq!(p.vel_knockback.x, 0.0);
        assert_eq!(p.vel_damage_ground, 0.0);
    }

    fn state() -> PhysicsState {
        PhysicsState::default()
    }

    #[test]
    fn gravity_accumulates_then_pins_at_terminal_velocity() {
        let attr = PhysicsAttributes::default();
        let mut p = state();

        apply_gravity_default(&mut p, &attr);
        assert_eq!(p.vel_air.y, -attr.gravity);

        // Fall long enough to saturate.
        for _ in 0..100 {
            apply_gravity_default(&mut p, &attr);
        }
        assert_eq!(p.vel_air.y, -attr.tvel_base);

        // Further frames do not push past it.
        apply_gravity_default(&mut p, &attr);
        assert_eq!(p.vel_air.y, -attr.tvel_base);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn terminal_velocity_is_reached_in_the_expected_frame_count() {
        let attr = PhysicsAttributes::default();
        let mut p = state();
        let mut frames = 0;
        while p.vel_air.y > -attr.tvel_base {
            apply_gravity_default(&mut p, &attr);
            frames += 1;
            assert!(frames < 1000, "never reached terminal velocity");
        }
        // ceil(1.7 / 0.09) = 19
        assert_eq!(frames, 19);
    }

    #[test]
    fn fast_fall_snaps_rather_than_accelerating() {
        let attr = PhysicsAttributes::default();
        let mut p = state();
        p.vel_air.y = 1.0; // rising
        apply_fast_fall(&mut p, &attr);
        assert_eq!(p.vel_air.y, -attr.tvel_fast);
    }

    #[test]
    fn ground_friction_stops_exactly_at_zero_from_both_signs() {
        let mut p = state();
        p.vel_ground.x = 0.05;
        apply_ground_friction(&mut p, 0.06, 1.0);
        assert_eq!(p.vel_ground.x, 0.0, "should not reverse");

        p.vel_ground.x = -0.05;
        apply_ground_friction(&mut p, 0.06, 1.0);
        assert_eq!(p.vel_ground.x, 0.0, "should not reverse");
    }

    #[test]
    fn ground_friction_leaves_an_exact_match_untouched() {
        // The `> 0.0` test means landing exactly on zero is kept, and a value
        // exactly equal to friction decays to exactly zero.
        let mut p = state();
        p.vel_ground.x = 0.06;
        apply_ground_friction(&mut p, 0.06, 1.0);
        assert_eq!(p.vel_ground.x, 0.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn ice_slides_further_than_normal_ground() {
        // At Mario's run speed: the common material takes 1.5/frame off and
        // stops him in 30 frames, ice takes a fifth of that and does not.
        let attr = PhysicsAttributes::default();
        let mut normal = state();
        let mut ice = state();
        normal.vel_ground.x = attr.run_speed;
        ice.vel_ground.x = attr.run_speed;

        for _ in 0..5 {
            apply_ground_friction_with_material(&mut normal, &attr, 1.0, 1.0);
            apply_ground_friction_with_material(&mut ice, &attr, 0.2, 1.0);
        }
        assert!(ice.vel_ground.x > normal.vel_ground.x);
        assert!(normal.vel_ground.x > 0.0, "5 frames should not stop him");
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn air_friction_decays_toward_zero_without_reversing() {
        let attr = PhysicsAttributes::default();
        let mut p = state();
        p.vel_air.x = 0.005;
        apply_air_friction(&mut p, &attr); // air_friction = 0.01
        assert_eq!(p.vel_air.x, 0.0);
    }

    #[test]
    fn air_drift_accelerates_and_caps() {
        let attr = PhysicsAttributes::default();
        let mut p = state();
        for _ in 0..100 {
            apply_air_drift(&mut p, &attr, 80);
        }
        // Not the clamp itself: drift adds, the clamp pins to
        // `air_speed_max_x`, and then friction takes its cut in the same
        // frame. The steady state is one frame of friction below the cap.
        assert_eq!(p.vel_air.x, attr.air_speed_max_x - attr.air_friction);

        // Reversing drift pulls back the other way and settles symmetrically.
        for _ in 0..100 {
            apply_air_drift(&mut p, &attr, -80);
        }
        assert_eq!(p.vel_air.x, -(attr.air_speed_max_x - attr.air_friction));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn full_stick_drift_scales_with_how_far_it_is_pushed() {
        // Half deflection accelerates at half the rate. Using only the stick's
        // sign would make these two identical, which is the bug the real
        // attributes exposed: at `air_accel = 0.025` a sign-only drift takes
        // 1200 frames to reach a cap the game reaches in 17.
        let attr = PhysicsAttributes::default();
        let mut full = state();
        let mut half = state();
        apply_air_drift(&mut full, &attr, 80);
        apply_air_drift(&mut half, &attr, 40);
        assert_eq!(full.vel_air.x, 80.0 * attr.air_accel - attr.air_friction);
        assert_eq!(half.vel_air.x, 40.0 * attr.air_accel - attr.air_friction);
        assert!(full.vel_air.x > half.vel_air.x);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_stick_inside_the_deadzone_only_gets_friction() {
        // 7 is below `AIRDRIFT_STICK_MIN`, so no acceleration is added at all
        // — but friction still runs, exactly as it does at neutral.
        let attr = PhysicsAttributes::default();
        let mut p = state();
        let mut neutral = state();
        p.vel_air.x = 5.0;
        neutral.vel_air.x = 5.0;
        apply_air_drift(&mut p, &attr, 7);
        apply_air_drift(&mut neutral, &attr, 0);
        assert_eq!(p.vel_air.x, 5.0 - attr.air_friction);
        assert_eq!(p.vel_air.x, neutral.vel_air.x);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn neutral_stick_applies_friction_instead_of_drift() {
        let attr = PhysicsAttributes::default();
        let mut p = state();
        p.vel_air.x = 0.5;
        apply_air_drift(&mut p, &attr, 0);
        assert_eq!(p.vel_air.x, 0.5 - attr.air_friction);
    }

    #[test]
    fn excess_air_speed_bleeds_off_one_unit_per_frame() {
        let mut p = state();
        p.vel_air.x = 3.0;
        assert!(check_clamp_air_vel_x_dec(&mut p, 0.8));
        assert_eq!(p.vel_air.x, 2.0);
        assert!(check_clamp_air_vel_x_dec(&mut p, 0.8));
        assert_eq!(p.vel_air.x, 1.0);
        // The last step would undershoot, so it snaps to the clamp.
        assert!(check_clamp_air_vel_x_dec(&mut p, 0.8));
        assert_eq!(p.vel_air.x, 0.8);
        // At the clamp, nothing further happens.
        assert!(!check_clamp_air_vel_x_dec(&mut p, 0.8));
    }

    #[test]
    fn z_velocity_decelerates_into_the_depth_boundary() {
        // Approaching the +Z wall: velocity is trimmed to land exactly on it.
        assert_eq!(clamp_z_velocity(55.0, 10.0), 5.0);
        assert_eq!(clamp_z_velocity(-55.0, -10.0), -5.0);
        // Well inside, untouched.
        assert_eq!(clamp_z_velocity(0.0, 10.0), 10.0);
    }

    #[test]
    fn leaving_the_ground_carries_momentum_into_the_air() {
        let mut p = state();
        p.vel_ground.x = 1.5;
        transfer_ground_to_air(&mut p);
        assert_eq!(p.vel_air.x, 1.5);
        assert_eq!(p.vel_ground.x, 0.0);
    }

    #[test]
    fn knockback_adds_to_whichever_base_velocity_applies() {
        let mut p = state();
        p.vel_ground.x = 1.0;
        p.vel_air.x = 2.0;
        p.vel_knockback = Vec3::new(0.5, 0.5, 0.0);

        assert_eq!(total_velocity(&p, true).x, 1.5);
        assert_eq!(total_velocity(&p, false).x, 2.5);
        assert_eq!(total_velocity(&p, true).y, 0.5);
    }

    #[test]
    fn stop_all_clears_every_source() {
        let mut p = state();
        p.vel_ground.x = 1.0;
        p.vel_air = Vec3::new(1.0, 1.0, 1.0);
        p.vel_knockback = Vec3::new(1.0, 1.0, 1.0);
        stop_all(&mut p);
        assert_eq!(p, PhysicsState::default());
    }

    /// The determinism property the whole port is aiming at: same input plus
    /// same initial state must give the same result, bit for bit.
    #[test]
    fn simulation_is_deterministic() {
        let attr = PhysicsAttributes::default();
        let inputs = [0i8, 40, 80, 0, -80, -40, 0, 80];

        let run = || {
            let mut p = PhysicsState::default();
            p.vel_air.y = 3.0;
            for frame in 0..240 {
                apply_air_drift(&mut p, &attr, inputs[frame % inputs.len()]);
                apply_gravity_default(&mut p, &attr);
            }
            p
        };

        assert_eq!(run(), run());
    }

    #[test]
    fn transn_air_velocity_rotates_the_sampled_forward_and_up_delta() {
        let mut p = PhysicsState::default();
        apply_air_vel_transn_all(
            &mut p,
            RootMotion {
                delta: Vec3::new(3.0, 5.0, 10.0),
                rotate_z: core::f32::consts::FRAC_PI_2,
                ..Default::default()
            },
            1.0,
            1.0,
        );
        assert!((p.vel_air.x + 5.0).abs() < 0.001);
        assert!((p.vel_air.y - 10.0).abs() < 0.001);
        assert_eq!(p.vel_air.z, -3.0);
    }

    #[test]
    fn transn_ground_motion_follows_facing() {
        let mut p = PhysicsState::default();
        apply_ground_vel_transn(
            &mut p,
            RootMotion {
                delta: Vec3::new(0.0, 0.0, 12.0),
                rotate_z: 0.0,
                ..Default::default()
            },
            -1.0,
            1.0,
        );
        assert_eq!(p.vel_ground.x, -12.0);
    }

    /// `ftphysics.c:173-178`: `vel_ground.z = dx * -lr * scale`, negated
    /// with X when `lr * rotate.y < 0`. Every `lr`/yaw pair against the
    /// port's `facing` (the sign of TopN's yaw), bit for bit.
    #[test]
    fn transn_ground_depth_follows_the_decomp_sign_flip() {
        let (dx, dz, scale) = (3.3_f32, 7.1_f32, 1.12_f32);
        for lr in [1.0_f32, -1.0] {
            for rotate_y in [core::f32::consts::FRAC_PI_2, -core::f32::consts::FRAC_PI_2] {
                let (mut gx, mut gz) = (dz * scale, dx * -lr * scale);
                if lr * rotate_y < 0.0 {
                    gx = -gx;
                    gz = -gz;
                }
                let mut p = PhysicsState::default();
                let motion = RootMotion {
                    delta: Vec3::new(dx, 0.0, dz),
                    ..Default::default()
                };
                apply_ground_vel_transn(&mut p, motion, rotate_y.signum(), scale);
                // The port's ground X is world-space: the decomp's `lr * x`.
                assert_eq!(p.vel_ground.x.to_bits(), (lr * gx).to_bits());
                assert_eq!(p.vel_ground.z.to_bits(), gz.to_bits());
            }
        }
    }

    #[test]
    fn ground_stick_clamp_uses_full_deflection_in_world_space() {
        // World-space `vel_ground`: the stick pushes its own way whatever the
        // facing (the original's `lr` cancels against its relative frame).
        let mut p = PhysicsState::default();
        apply_clamp_ground_vel_stick_range(&mut p, 80, 0, 0.025, 17.0);
        assert_eq!(p.vel_ground.x, 2.0);
        apply_clamp_ground_vel_stick_range(&mut p, -80, 0, 0.025, 17.0);
        assert_eq!(p.vel_ground.x, 0.0);
        p.vel_ground.x = -16.5;
        apply_clamp_ground_vel_stick_range(&mut p, -80, 0, 0.025, 17.0);
        assert_eq!(p.vel_ground.x, -17.0);
    }
}
