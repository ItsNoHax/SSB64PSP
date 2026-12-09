//! The real battle camera, ported from `gm/gmcamera.c`'s
//! `gmCameraDefaultFuncCamera` and the functions it calls directly (RE-131).
//!
//! Simplified for this project's current scope, each simplification
//! deliberate and documented rather than silent:
//!
//! * **No weapons.** `gmCameraUpdateInterests` also unions camera-following
//!   weapons. Combat and weapons remain gated, so only its one-to-four fighter
//!   path is represented here.
//! * **Callers currently supply no per-move camera zoom.** [`Interest`]
//!   represents the original multiplier, but the current gameplay slice has
//!   not yet ported the status writes that change it. The 120-tick Wait
//!   zoom-out is represented.
//! * **No entry/explain/dead-up modes.** Always the plain "watch the
//!   fighter" case (`FTCamera`'s `default` arm), since this project has no
//!   match-start/KO camera states yet.
//! * **Pause camera.** [`Camera::pause_eye`] is `gGMCameraPauseCameraEyeX`/`Y`,
//!   which the pause menu steers and [`Camera::tick_player_zoom`] reads
//!   (`gmCameraPlayerZoomFuncCamera`, RE-398).

use ssb_engine::math::{f_clc_dtor32, sy_persp_cot, Vec3};

mod rig;
pub use rig::{
    interest_of, BonusFollow, CameraRig, CameraStage, CameraStatus, DemoZoom, EntryFocusTarget,
    EntryZoom, Framing,
};

/// The rectangle the camera's look-at target may not leave --
/// `MPGroundData.camera_bounds` (`crates/ssb-rom/src/stage.rs`'s
/// `GroundData::camera_bounds`, packed as `pack::StageDesc::camera`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub top: f32,
    pub bottom: f32,
    pub left: f32,
    pub right: f32,
}

impl Bounds {
    /// `gmCameraSetBoundsPosition` (`gm/gmcamera.c:101`): checks and fixes
    /// one axis at a time, in this exact priority order (left, right,
    /// bottom, top), looping until nothing is left to fix. A valid
    /// (non-degenerate) rectangle converges in at most two iterations; this
    /// mirrors the real function's own unbounded `while (TRUE)` rather than
    /// asserting a bound on it.
    pub fn clamp(&self, mut p: Vec3) -> Vec3 {
        loop {
            if p.x < self.left {
                p.x = self.left;
            } else if p.x > self.right {
                p.x = self.right;
            } else if p.y < self.bottom {
                p.y = self.bottom;
            } else if p.y > self.top {
                p.y = self.top;
            } else {
                break;
            }
        }
        p
    }
}

/// `gmCameraGetClampDimensionsMax`'s own distance clamp.
const MIN_DIST: f32 = 2500.0;
const MAX_DIST: f32 = 30000.0;

/// `dGMCameraPlayerZoomRanges[1]` -- the single-player zoom multiplier.
static ONE_PLAYER_ZOOM: ssb_tables::DArr<f32> =
    crate::d_arrays::GM_CAMERA_PLAYER_ZOOM_RANGES.at(core::mem::size_of::<f32>());

/// The final battle-camera state produced by `gmCameraMakeDefaultCamera`.
///
/// The constructor briefly copies `dGMCameraCObjVecDefault`, then explicitly
/// replaces its eye/at vectors and sets `target_dist` to 10000 before the
/// first camera tick (`gm/gmcamera.c:1157-1171`). These are therefore the
/// observable initial values; the intermediate `{1500, 0, 0}` eye is not.
pub const DEFAULT_EYE: Vec3 = Vec3::new(0.0, 300.0, 10000.0);
pub const DEFAULT_AT: Vec3 = Vec3::new(0.0, 300.0, 0.0);
pub static DEFAULT_FOVY_DEGREES: ssb_tables::DArr<f32> =
    crate::d_arrays::GM_CAMERA_PERSP_DEFAULT_FOVY.at(0);
/// `dGMCameraPerspDefault.near` and `.far` (`gm/gmcamera.c`): the battle
/// camera's clip planes, which the PSP's battle projection uses too. A star
/// KO flies 15,000 units away and stays inside them (RE-420). The shield
/// bubble and the other link-15/18 effects cover their fighter because the
/// original draws them with no depth test, not by a depth tie (RE-421).
pub static DEFAULT_NEAR: ssb_tables::DArr<f32> =
    crate::d_arrays::GM_CAMERA_PERSP_DEFAULT_NEAR.at(0);
pub static DEFAULT_FAR: ssb_tables::DArr<f32> = crate::d_arrays::GM_CAMERA_PERSP_DEFAULT_FAR.at(0);
const DEFAULT_TARGET_DIST: f32 = 10000.0;

/// One fighter entry consumed by `gmCameraUpdateInterests`.
/// `gmCameraCalcFighterZoomRange`'s 0.75 test: in Wait for 120 of
/// `status_total_tics`, which stand still while control is disabled (no
/// idle zoom-out during the entry, RE-543).
pub fn idle_zoomed_out(f: &crate::fighter::Fighter) -> bool {
    f.status.status == crate::status::Status::Wait && f.status.total_tics >= 120
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Interest {
    /// Fighter position with `FTAttributes.cam_offset_y` already applied.
    pub target_pos: Vec3,
    /// `FTStruct.lr == -1`; the wider side of the interest box faces forward.
    pub facing_left: bool,
    /// `FTStruct.camera_zoom_frame`, initialized from `FTAttributes.camera_zoom`.
    pub zoom_frame: f32,
    /// `FTStruct.camera_zoom_range`: 1.0, or 0.6 while reborn
    /// ([`crate::dead::CameraZoomRange`]).
    pub zoom_range: f32,
    /// The original applies a further 0.75 multiplier after 120 Wait ticks
    /// ([`idle_zoomed_out`]).
    pub idle_zoomed_out: bool,
    /// `nFTCameraModeDeadUp`: `target_pos` is already
    /// `gmCameraSetDeadUpStarPosition`'s, which replaces the bounds clamp.
    pub dead_up: bool,
    /// A 1P Game enemy (`is_spgame_enemy`): `gmCameraSetTeamBoundsPosition`
    /// clamps it to `camera_bound_team_*` in every camera mode, including
    /// DeadUp, instead of the stage bounds.
    pub team_bounds: Option<Bounds>,
}

/// The real camera's own smoothly-updated state -- one `CObj` plus
/// `GMCamera`'s `target_dist`/`fovy` fields, reduced to what
/// [`Camera::tick`] actually needs.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub eye: Vec3,
    pub at: Vec3,
    pub fovy_degrees: f32,
    /// `gGMCameraStruct.target_dist`: the eye's distance from `at`, eased
    /// toward the framing's.
    pub target_dist: f32,
    /// `gGMCameraPauseCameraEyeX`, `gGMCameraPauseCameraEyeY`: radians the
    /// pause menu turns the view by.
    pub pause_eye: (f32, f32),
    /// A quake's `gmCameraSetVelAt` since the last camera update: its
    /// `DObj`'s translation `(y, z)` (`efManagerQuakeProcUpdate`), which
    /// [`Self::vel_at`] scales and `gmCameraApplyVel` adds to `at`.
    pub quake: Option<(f32, f32)>,
    /// `gmCameraSetViewportDimensions`: the battle cameras' `ulx, uly,
    /// lrx, lry`, [`BATTLE_VIEWPORT`] but in How to Play.
    pub viewport: [f32; 4],
    /// `game_type == nSCBattleGameTypeExplain`:
    /// `gmCameraGetPlayerNumZoomRange` frames three quarters as wide.
    pub is_explain: bool,
    /// `gmCameraMakeMovieCamera` with its processes ended: an opening
    /// scene moves `eye`, `at` and the roll itself (RE-467).
    pub movie: Option<MovieView>,
    /// The weapons with `is_camera_follow` set, as the battle last saw
    /// them: `gmCameraUpdateInterests`' weapon loop reads their `DObj`
    /// translations. The battle refreshes this before every camera update.
    pub weapon_interests: WeaponInterests,
    /// `gGMCameraStruct.status_default`: the stage's own battle camera
    /// (`gmCameraMakeDefaultCamera`, `gm/gmcamera.c:1175`).
    pub stage_camera: StageCamera,
    /// `grZebesAcidGetLevelInfo`'s `(current, step)` as the acid's process
    /// left them this tick, read only by [`StageCamera::Zebes`]. The battle
    /// refreshes this before every camera update.
    pub acid_level: (f32, f32),
}

/// `gGMCameraStruct.status_default` by stage kind: `nGMCameraStatusZebes`
/// on Planet Zebes, `nGMCameraStatusInishie` on Mushroom Kingdom,
/// `nGMCameraStatusDefault` elsewhere (`gmCameraMakeDefaultCamera`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StageCamera {
    /// `gmCameraDefaultFuncCamera`.
    #[default]
    Default,
    /// `gmCameraInishieFuncCamera`: the eye direction ignores `at`
    /// (`gmCameraUpdateInishieFocus`).
    Inishie,
    /// `gmCameraZebesFuncCamera`: the eye stays above the acid
    /// (`gmCameraUpdateAcidZoom`).
    Zebes,
}

/// The most camera-followed weapons at once: one Boomerang, Egg Throw egg or
/// PK Thunder head per fighter, with room for a reflected one per port.
pub const MAX_WEAPON_INTERESTS: usize = 8;

/// The `DObj` translations of the weapons with `wp->is_camera_follow`
/// (Link's Boomerang, Yoshi's Egg Throw egg, Ness's PK Thunder head), in
/// weapon-link order.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct WeaponInterests {
    positions: [Vec3; MAX_WEAPON_INTERESTS],
    count: u8,
}

impl WeaponInterests {
    /// Collects `positions`; more than [`MAX_WEAPON_INTERESTS`] is a
    /// capacity bug, not a rule of the original.
    pub fn collect(positions: impl IntoIterator<Item = Vec3>) -> Self {
        let mut out = WeaponInterests::default();
        for p in positions {
            debug_assert!(
                usize::from(out.count) < MAX_WEAPON_INTERESTS,
                "more camera-followed weapons than MAX_WEAPON_INTERESTS"
            );
            if let Some(slot) = out.positions.get_mut(usize::from(out.count)) {
                *slot = p;
                out.count += 1;
            }
        }
        out
    }

    pub fn as_slice(&self) -> &[Vec3] {
        &self.positions[..usize::from(self.count)]
    }
}

/// The movie camera's own viewport, projection and roll
/// (`syMatrixModLookAt`'s `up.x`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MovieView {
    pub viewport: [f32; 4],
    pub aspect: f32,
    pub near: f32,
    pub far: f32,
    pub up_x: f32,
}

/// `EFCOMMON_QUAKE_MAGNITUDE`.
pub const QUAKE_MAGNITUDE: f32 = 6500.0;

impl Default for Camera {
    fn default() -> Self {
        Camera {
            eye: DEFAULT_EYE,
            at: DEFAULT_AT,
            fovy_degrees: *DEFAULT_FOVY_DEGREES,
            target_dist: DEFAULT_TARGET_DIST,
            pause_eye: (0.0, 0.0),
            quake: None,
            viewport: BATTLE_VIEWPORT,
            is_explain: false,
            movie: None,
            weapon_interests: WeaponInterests::default(),
            stage_camera: StageCamera::Default,
            acid_level: (0.0, 0.0),
        }
    }
}

impl Camera {
    /// `gGMCameraStruct.vel_at` as `efManagerQuakeProcUpdate` set it, taken:
    /// the quake's `(z, y)` translation, scaled by the eye's distance from
    /// `at` past [`QUAKE_MAGNITUDE`]. The quake's process ran after the last
    /// camera update, so the eye and `at` it read are the current ones.
    pub fn vel_at(&mut self) -> Vec3 {
        let Some((y, z)) = self.quake.take() else {
            return Vec3::ZERO;
        };
        let mag = (self.at - self.eye).length();
        let k = if mag > QUAKE_MAGNITUDE {
            mag / QUAKE_MAGNITUDE
        } else {
            1.0
        };
        Vec3::new(z * k, y * k, 0.0)
    }

    /// One frame of `gmCameraDefaultFuncCamera` (`gm/gmcamera.c:624`),
    /// ported call for call in the same order:
    /// `gmCameraUpdateInterests`, `gmCameraAdjustFOV`,
    /// `gmCameraGetClampDimensionsMax`, `func_ovl2_8010C670`,
    /// `gmCameraPan`, `func_ovl2_8010C3C0`, `func_ovl2_8010C5C0`.
    /// (`gmCameraApplyVel`/`gmCameraApplyFOV` are trivial field
    /// assignments the caller does not need a separate step for here.)
    ///
    /// `fighter_pos`: the tracked fighter's position (`DObj` translate,
    /// `FTStruct::attr.cam_offset_y` already added by the caller, matching
    /// `gmCameraUpdateInterests`' own `target_pos.y += fp->attr->cam_offset_y`).
    /// `fighter_facing_left`: `fp->lr == -1`.
    /// `bounds`: the stage's own camera bounds.
    /// `light_angle_z_radians`: `MPGroundData.light_angle.z`, already
    /// radians (RE-131 -- unlike `.x`/`.y`, which are degrees).
    /// `viewport_aspect`: width / height, `gGMCameraStruct.viewport_width /
    /// .viewport_height`.
    pub fn tick(
        &mut self,
        fighter_pos: Vec3,
        fighter_facing_left: bool,
        bounds: Bounds,
        light_angle_z_radians: f32,
        viewport_aspect: f32,
    ) {
        self.tick_interests(
            &[Interest {
                target_pos: fighter_pos,
                facing_left: fighter_facing_left,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: false,
                dead_up: false,
                team_bounds: None,
            }],
            bounds,
            light_angle_z_radians,
            viewport_aspect,
        );
    }

    /// The one-to-four fighter path through `gmCameraUpdateInterests`.
    pub fn tick_interests(
        &mut self,
        interests: &[Interest],
        bounds: Bounds,
        light_angle_z_radians: f32,
        viewport_aspect: f32,
    ) {
        debug_assert!(
            interests.len() <= 4,
            "the original battle supports at most four fighters"
        );
        let count = interests.len().min(4);
        let zoom_scale = if self.is_explain { 0.75 } else { 1.0 };
        let (interest, hz, vt) = calculate_interest_scaled(
            &interests[..count],
            self.weapon_interests.as_slice(),
            bounds,
            zoom_scale,
        );

        let vel = self.vel_at();
        self.advance(interest, hz, vt, light_angle_z_radians, viewport_aspect);
        // gmCameraApplyVel.
        self.at += vel;
    }

    fn advance(
        &mut self,
        interest: Vec3,
        hz: f32,
        vt: f32,
        light_angle_z_radians: f32,
        viewport_aspect: f32,
    ) {
        // gmCameraAdjustFOV(38.0): a 10%-per-frame lerp toward the real
        // default, not an instant snap -- matters once a mode other than
        // this one (not ported) has pulled `fovy` away from 38.
        self.fovy_degrees += (*DEFAULT_FOVY_DEGREES - self.fovy_degrees) * 0.1;

        // gmCameraGetClampDimensionsMax: the distance at which the
        // interest box exactly fits the viewport, clamped to the real
        // hard range.
        // gmcamera.c: `lbCommonTan(F_CLC_DTOR32(fovy * 0.5F))`.
        let half_fovy_tan = original_tan(f_clc_dtor32(self.fovy_degrees * 0.5));
        let vt_dist = vt / half_fovy_tan;
        let hz_dist = hz / (half_fovy_tan * viewport_aspect);
        let dist = vt_dist.max(hz_dist).clamp(MIN_DIST, MAX_DIST);

        // func_ovl2_8010C670: snap outward immediately, or damp an inward
        // move 7.5% of the way toward `dist` each frame.
        self.target_dist = approach_target_distance(self.target_dist, dist);

        // gmCameraPan: `syVectorDiff`/`Mag`/`Norm`/`Scale`/`Add` compose
        // into exactly `at.lerp(interest, scale)` when `interest != at`
        // (and are a no-op, matching `lerp`, when they are equal).
        self.at = self.at.lerp(interest, pan_scale(self.target_dist));

        // func_ovl2_8010C3C0 + gmCameraGetAdjustAtAngle: a unit
        // eye-direction vector derived from `at` and the stage's own
        // light-angle nudge. Mushroom Kingdom's
        // gmCameraUpdateInishieFocus passes no `at` tilt at all.
        let direction = match self.stage_camera {
            StageCamera::Inishie => {
                adjust_at_angle(0.0, 0.0, light_angle_z_radians, self.pause_eye)
            }
            StageCamera::Default | StageCamera::Zebes => {
                eye_direction(self.at, light_angle_z_radians, self.pause_eye)
            }
        };

        // func_ovl2_8010C5C0: move the eye 10% of the way toward the ideal
        // position for the current `target_dist`/direction -- the same
        // `lerp` shape as `gmCameraPan` above.
        let mut ideal_eye = self.at + direction * self.target_dist;
        // gmCameraUpdateAcidZoom: the same move, toward a position raised
        // to `step + 3000` above the acid's current level.
        if self.stage_camera == StageCamera::Zebes {
            let (current, step) = self.acid_level;
            ideal_eye.y = ideal_eye.y.max(current + (step + 3000.0));
        }
        self.eye = self.eye.lerp(ideal_eye, 0.1);

        // gmCameraApplyVel: the caller adds the quake's `vel_at`.
        // gmCameraApplyFOV: `self.fovy_degrees` above already *is* the
        // value a caller reads, unlike the real `CObj`/`GMCamera` split.
    }

    /// `gmCameraUpdatePlayerZoom` (`gmCameraSetStatusPlayerZoom`'s camera):
    /// close in on `pos` (with `cam_offset_y` added) at `dist`, easing the
    /// field of view toward `fov`, panned by `pan_scale`, the eye turned by
    /// [`Camera::pause_eye`] plus `eye` (`pzoom_eye_x`, `pzoom_eye_y`).
    pub fn tick_player_zoom(
        &mut self,
        pos: Vec3,
        eye: (f32, f32),
        dist: f32,
        pan_scale: f32,
        fov: f32,
    ) {
        let vel = self.vel_at();
        self.fovy_degrees += (fov - self.fovy_degrees) * 0.1;
        self.target_dist = dist;
        self.at = self.at.lerp(pos, pan_scale);
        let turn_y = self.pause_eye.0 + eye.0;
        let turn_x = self.pause_eye.1 + eye.1;
        let mut vz = original_cos(turn_x);
        let vy = -original_sin(turn_x);
        let vx = original_sin(turn_y) * vz;
        vz *= original_cos(turn_y);
        let ideal_eye = self.at + Vec3::new(vx, vy, vz) * self.target_dist;
        self.eye = self.eye.lerp(ideal_eye, 0.1);
        // gmCameraApplyVel.
        self.at += vel;
    }

    /// `gmCameraPlayerZoomFuncCamera`: [`Camera::tick_player_zoom`] on the
    /// zoomed fighter's `TopN` translate `pos` as its own process left it
    /// this tick (fighters run before the camera), with `cam_offset_y`
    /// added. Returns `false` without moving the camera while `pos`
    /// (before the offset) is out of `bounds` or more than 1000 units off
    /// the stage plane: the caller then runs the battle camera.
    #[allow(clippy::too_many_arguments)]
    pub fn tick_player_zoom_in_bounds(
        &mut self,
        pos: Vec3,
        cam_offset_y: f32,
        bounds: Bounds,
        eye: (f32, f32),
        dist: f32,
        pan_scale: f32,
        fov: f32,
    ) -> bool {
        if crate::pause::kind_for(pos, bounds) == crate::pause::PauseKind::PlayerNA {
            return false;
        }
        let target = Vec3::new(pos.x, pos.y + cam_offset_y, pos.z);
        self.tick_player_zoom(target, eye, dist, pan_scale, fov);
        true
    }

    /// `gmCameraMapZoomFuncCamera`: ease the look-at point toward the
    /// authored `zoom_start`, the eye toward `zoom_end`, and the FOV to 38.
    pub fn tick_map_zoom(&mut self, origin: Vec3, target: Vec3) {
        let vel = self.vel_at();
        self.fovy_degrees += (*DEFAULT_FOVY_DEGREES - self.fovy_degrees) * 0.1;
        self.at = self.at.lerp(origin, pan_scale(self.target_dist));
        self.eye = self.eye.lerp(target, 0.1);
        self.at += vel;
    }

    /// `gmCameraSetStatusMapZoom`'s initial target distance.
    pub fn begin_map_zoom(&mut self, origin: Vec3, target: Vec3) {
        self.target_dist = (origin - target).length();
    }

    /// `func_ovl2_800EB924` through `gGMCameraMatrix`: a world point's
    /// offset from the battle viewport's centre in N64 pixels, Y up.
    ///
    /// `gGMCameraMatrix` is `syMatrixLookAtReflectF` (`guLookAtF`, up +Y)
    /// times `syMatrixPerspFastF`, whose cotangent comes from `gSYSinTable`
    /// ([`sy_persp_cot`], RE-505), not from a tangent. Only the X, Y and W
    /// columns matter, and the perspective's `scale` cancels between them
    /// except in the `|w| < 0.1` clamp; this keeps the default scale of 1.
    /// `gmCameraLookAtFuncMatrix` lowers it only when a matrix element passes
    /// 32000.
    pub fn project(&self, p: Vec3) -> (f32, f32) {
        let (width, height) = self.viewport_size();
        let aspect = width / height;
        let cot = sy_persp_cot(self.fovy_degrees);
        // `guLookAtF`: Look points from `at` back to the eye.
        let look = (self.at - self.eye).normalized() * -1.0;
        let right = Vec3::Y.cross(look).normalized();
        let up = look.cross(right).normalized();
        let rel = p - self.eye;
        let x = rel.dot(right) * (cot / aspect);
        let y = rel.dot(up) * cot;
        let mut w = -rel.dot(look);
        if w.abs() < 0.1 {
            w = if w < 0.0 { -0.1 } else { 0.1 };
        }
        // `viewport.vp.vscale / 4`: half the viewport in pixels.
        (width * 0.5 * (x / w), height * 0.5 * (y / w))
    }

    /// `gGMCameraStruct.viewport_center_x` and `_y`.
    pub fn viewport_center(&self) -> (f32, f32) {
        (
            ((self.viewport[0] + self.viewport[2]) * 0.5) as i32 as f32,
            ((self.viewport[1] + self.viewport[3]) * 0.5) as i32 as f32,
        )
    }

    /// `gmCameraCheckTargetInBounds`: a [`Self::project`]ed point inside
    /// the viewport.
    pub fn in_viewport(&self, (x, y): (f32, f32)) -> bool {
        let (w, h) = self.viewport_size();
        let (w, h) = ((w * 0.5) as i32 as f32, (h * 0.5) as i32 as f32);
        (-w..=w).contains(&x) && (-h..=h).contains(&y)
    }

    /// `gGMCameraStruct.viewport_width` and `viewport_height`.
    pub fn viewport_size(&self) -> (f32, f32) {
        (
            self.viewport[2] - self.viewport[0],
            self.viewport[3] - self.viewport[1],
        )
    }
}

/// `gmCameraSetViewportDimensions(10, 10, 310, 230)`, which every battle
/// scene makes: `gGMCameraStruct.viewport_width` and `viewport_height`.
/// The camera's `persp.aspect` is their ratio.
/// `gmCameraSetViewportDimensions(10, 10, 310, 230)`: the battle cameras'
/// `ulx, uly, lrx, lry` on the 320 x 240 screen.
pub const BATTLE_VIEWPORT: [f32; 4] = [10.0, 10.0, 310.0, 230.0];
pub const BATTLE_VIEWPORT_WIDTH: f32 = 300.0;
pub const BATTLE_VIEWPORT_HEIGHT: f32 = 220.0;

/// `gcRunAll`'s process queue from the Effect link's priority-3 processes
/// on: the effects' (link 6), whose magnitude-0 quakes write `vel_at`
/// before the camera; `tick_camera`, the camera's (link 9, priority 3),
/// which applies and clears it; then the quakes of magnitude 1 to 3
/// (priorities 2 to 0), whose write the next camera update applies unless
/// a magnitude-0 quake overwrites it first ([`crate::effect::QuakeSlot`]).
/// `translate` is the quake animation's `DObj` translation `(y, z)` after
/// the given plays; `camera` finds the camera in `scene`.
pub fn effects_then_camera<S: ?Sized>(
    scene: &mut S,
    effects: &mut dyn crate::effect::HitEffectSink,
    translate: &dyn Fn(u8, u16) -> Option<(f32, f32)>,
    camera: &dyn Fn(&mut S) -> Option<&mut Camera>,
    tick_camera: &mut dyn FnMut(&mut S),
) {
    use crate::effect::QuakeSlot;
    let set_vel_at = |scene: &mut S, effects: &mut dyn crate::effect::HitEffectSink, slot| {
        if let Some((magnitude, ticks)) = effects.take_quake(slot) {
            if let Some(c) = camera(scene) {
                // `gmCameraSetVelAt` overwrites what no camera update took.
                c.quake = translate(magnitude, ticks).or(c.quake);
            }
        }
    };
    effects.process();
    set_vel_at(scene, effects, QuakeSlot::BeforeCamera);
    tick_camera(scene);
    set_vel_at(scene, effects, QuakeSlot::AfterCamera);
}

/// `gmCameraUpdateInterests`: clamp and union every fighter's asymmetric box.
#[cfg(test)]
fn calculate_interest(interests: &[Interest], bounds: Bounds) -> (Vec3, f32, f32) {
    calculate_interest_scaled(interests, &[], bounds, 1.0)
}

/// [`calculate_interest`] with `gmCameraGetPlayerNumZoomRange`'s range
/// times `zoom_scale`, then the camera-followed `weapons`.
fn calculate_interest_scaled(
    interests: &[Interest],
    weapons: &[Vec3],
    bounds: Bounds,
    zoom_scale: f32,
) -> (Vec3, f32, f32) {
    let zoom = [0.0, *ONE_PLAYER_ZOOM, 1.32, 1.16, 1.0][interests.len()] * zoom_scale;
    let (mut gm_left, mut gm_right, mut gm_bottom, mut gm_top) =
        (65536.0f32, -65536.0f32, 65536.0f32, -65536.0f32);
    // The fighters' clamped targets' extents (the decomp's `ft_right`,
    // `ft_left`, `ft_top`, `ft_bottom` hold the minimum x, maximum x,
    // minimum y and maximum y).
    let (mut min_x, mut max_x, mut min_y, mut max_y) =
        (65536.0f32, -65536.0f32, 65536.0f32, -65536.0f32);
    for interest in interests {
        let target_pos = if let Some(team) = interest.team_bounds {
            team.clamp(interest.target_pos)
        } else if interest.dead_up {
            interest.target_pos
        } else {
            bounds.clamp(interest.target_pos)
        };
        let idle = if interest.idle_zoomed_out { 0.75 } else { 1.0 };
        let adjust = zoom * interest.zoom_frame * interest.zoom_range * idle;
        let (left_off, right_off) = if interest.facing_left {
            (1000.0 * adjust, 700.0 * adjust)
        } else {
            (700.0 * adjust, 1000.0 * adjust)
        };
        gm_left = gm_left.min(target_pos.x - left_off);
        gm_right = gm_right.max(target_pos.x + right_off);
        gm_bottom = gm_bottom.min(target_pos.y - 700.0 * adjust);
        gm_top = gm_top.max(target_pos.y + 700.0 * adjust);
        min_x = min_x.min(target_pos.x);
        max_x = max_x.max(target_pos.x);
        min_y = min_y.min(target_pos.y);
        max_y = max_y.max(target_pos.y);
    }
    // The weapon loop, only with a fighter in the list: each weapon is
    // clamped to the camera bounds, then to 1000 units past the fighters'
    // extents, and widens the box by 1000 on every side.
    if !interests.is_empty() {
        for &pos in weapons {
            let p = bounds.clamp(pos);
            let x = p.x.max(min_x - 1000.0).min(max_x + 1000.0);
            let y = p.y.max(min_y - 1000.0).min(max_y + 1000.0);
            gm_left = gm_left.min(x - 1000.0);
            gm_right = gm_right.max(x + 1000.0);
            gm_bottom = gm_bottom.min(y - 1000.0);
            gm_top = gm_top.max(y + 1000.0);
        }
    }
    if interests.is_empty() {
        gm_left = -2000.0;
        gm_right = 2000.0;
        gm_bottom = -2000.0;
        gm_top = 2000.0;
    }
    let hz = (gm_right - gm_left) * 0.5;
    let vt = (gm_top - gm_bottom) * 0.5;
    let interest = Vec3::new(
        (gm_left + gm_right) * 0.5,
        (0.5 - target_at_y(if vt < hz { hz } else { vt })) * (gm_bottom + gm_top),
        0.0,
    );
    (interest, hz, vt)
}

/// `gmCameraGetTargetAtY` (`gm/gmcamera.c:217`): how far to bias the look-at
/// point's `y` toward the interest box's own vertical centre, tapering in
/// as `dist` shrinks from 2000 to 1000 game units.
fn target_at_y(dist: f32) -> f32 {
    if dist > 2000.0 {
        0.0682
    } else if dist < 1000.0 {
        0.0
    } else {
        (dist - 1000.0) / 1000.0 * 0.0682
    }
}

/// `func_ovl2_8010C4D0` (`gm/gmcamera.c:539`): how much of the distance
/// between `at` and the interest centre to close each frame.
///
/// Deliberately keeps the real formula's own two discontinuities at
/// `target_dist == 2000`/`15000` rather than smoothing them away -- the
/// decompilation's own comment on this function ("Needs to be two
/// different 0.05s lol") already flags this as an original-game oddity,
/// not a decompiler artifact, so reproducing it exactly is more faithful
/// than "fixing" it.
fn pan_scale(target_dist: f32) -> f32 {
    if target_dist > 15000.0 {
        0.1
    } else if target_dist < 2000.0 {
        0.05
    } else {
        (1.0 - (target_dist - 2000.0) / 13000.0) * 0.05 + 0.05
    }
}

/// `func_ovl2_8010C670` (`gm/gmcamera.c:587`) exactly as written. When the
/// requested distance is farther away, the original snaps outward in one
/// tick (`delta < 0`, therefore `delta <= delta * 0.075`). It only damps a
/// move inward. Using absolute values here changes that asymmetric behavior.
fn approach_target_distance(current: f32, requested: f32) -> f32 {
    let delta = current - requested;
    let step = delta * 0.075;
    if delta <= step {
        requested
    } else {
        current - step
    }
}

/// `func_ovl2_8010C3C0` + `gmCameraGetAdjustAtAngle` combined
/// (`gm/gmcamera.c:507`/`320`): a unit eye-direction vector derived from
/// the look-at point `at`, nudged by the stage's own `light_angle.z`.
/// Every conversion is `F_CLC_DTOR32` (gmcamera.c:511-529).
fn eye_direction(at: Vec3, light_angle_z_radians: f32, pause_eye: (f32, f32)) -> Vec3 {
    use ssb_engine::math::f_clc_dtor32;
    let y = (-f_clc_dtor32((at.y + -900.0) / 133.0)).clamp(f_clc_dtor32(-7.0), f_clc_dtor32(5.0));
    let x = (-f_clc_dtor32(at.x / 133.0)).clamp(f_clc_dtor32(-17.5), f_clc_dtor32(17.5));
    adjust_at_angle(x, y, light_angle_z_radians, pause_eye)
}

/// `gmCameraGetAdjustAtAngle` (`gm/gmcamera.c:320`): the unit eye
/// direction for turns `x` (about Y) and `y` (pitch), after the pause turn
/// and the stage's `light_angle.z` nudge.
fn adjust_at_angle(x: f32, y: f32, light_angle_z_radians: f32, pause_eye: (f32, f32)) -> Vec3 {
    // `gmCameraGetAdjustAtAngle`: the pause turn, then the stage's nudge.
    let angle_x = pause_eye.1 + y + light_angle_z_radians;
    let sin_x = original_sin(angle_x);
    let cos_x = original_cos(angle_x);
    let vy = -sin_x;
    let mut vz = cos_x;

    let angle_y = pause_eye.0 + x;
    let sin_y = original_sin(angle_y);
    let cos_y = original_cos(angle_y);
    let vx = sin_y * vz;
    vz *= cos_y;

    Vec3::new(vx, vy, vz)
}

// The original does not call the platform's trigonometry routines here:
// `lbCommonSin`/`Cos`/`Tan` read a quantized table (`math::lb_sin`).
use ssb_engine::math::{lb_cos as original_cos, lb_sin as original_sin, lb_tan as original_tan};

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn default_matches_the_post_constructor_battle_camera_state() {
        let camera = Camera::default();
        assert_eq!(camera.at, Vec3::new(0.0, 300.0, 0.0));
        assert_eq!(camera.eye, Vec3::new(0.0, 300.0, 10000.0));
        assert_eq!(camera.target_dist, 10000.0);
        assert_eq!(camera.fovy_degrees, 38.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn original_camera_trig_uses_the_roms_quantized_table_words() {
        use ssb_engine::math::lb_sine_sample;
        // tan(19 degrees) reads entries 216 and 807 of the ROM-generated
        // table. Entry 372 is one of the authored words that differs from
        // the rounded mathematical sine.
        let tan19 = lb_sine_sample(216) / lb_sine_sample(807);
        assert_eq!(
            original_tan(19.0f32.to_radians()).to_bits(),
            tan19.to_bits()
        );
        assert!((tan19 - 0.3442044).abs() < 1e-7);
        let rounded = |i: u16| {
            let s = f64::from(i as f32 / 651.898_6).sin();
            ((s * 1_000_000.0).round() / 1_000_000.0) as f32
        };
        assert_eq!(lb_sine_sample(216).to_bits(), rounded(216).to_bits());
        assert_ne!(lb_sine_sample(372).to_bits(), rounded(372).to_bits());
    }

    /// RE-543: `status_total_tics` stands still while control is disabled,
    /// so a fighter waiting through the locked entry is not zoomed out
    /// (the N64 roster-A2 trace at rec 361); unlocked, the 0.75 applies on
    /// the 120th tick in Wait, and a new status starts the count again.
    #[test]
    fn idle_zoom_out_counts_only_ticks_with_control() {
        use crate::fighter::{Fighter, FighterKind};
        let surfaces = || core::iter::empty::<crate::weapon::MapSurface>();
        let mut f = Fighter::new(FighterKind::Mario, 0, 3);
        crate::status::set_wait(&mut f);
        f.interface.control_disable = true;
        for _ in 0..200 {
            f.tick_interrupt(&surfaces);
        }
        assert!(!idle_zoomed_out(&f));
        f.interface.control_disable = false;
        for _ in 0..119 {
            f.tick_interrupt(&surfaces);
        }
        assert!(!idle_zoomed_out(&f));
        f.tick_interrupt(&surfaces);
        assert!(idle_zoomed_out(&f));
        crate::status::set_wait(&mut f);
        assert!(!idle_zoomed_out(&f));
    }

    /// RE-543: Kirby's entry star descends through the top camera bound
    /// while `ifCommonEntryFocusThread` holds the zoom on him. The zoom
    /// takes over on the tick his position *of that tick* enters the
    /// bounds (`gmCameraPlayerZoomFuncCamera` reads the live `TopN`), not
    /// a tick later as it would on the previous tick's position.
    #[test]
    fn player_zoom_switches_on_the_tick_the_live_position_enters_the_bounds() {
        let bounds = Bounds {
            top: 2000.0,
            bottom: -1000.0,
            left: -3000.0,
            right: 3000.0,
        };
        let cam_offset_y = 300.0;
        let star = |t: u32| Vec3::new(400.0, 2300.0 - 100.0 * t as f32, 0.0);
        let mut camera = Camera::default();
        let mut first_zoom = None;
        for t in 0..6 {
            let before = (camera.eye, camera.at, camera.fovy_degrees);
            let zoomed = camera.tick_player_zoom_in_bounds(
                star(t),
                cam_offset_y,
                bounds,
                (0.0, 0.0),
                1000.0,
                0.1,
                28.0,
            );
            if zoomed {
                first_zoom.get_or_insert(t);
            } else {
                // Out of bounds: the caller's battle camera runs instead.
                assert_eq!(
                    (camera.eye, camera.at, camera.fovy_degrees),
                    before,
                    "tick {t}"
                );
            }
            assert_eq!(zoomed, star(t).y <= bounds.top, "tick {t}");
        }
        // y 2000 on tick 3; the previous tick's 2100 is still out.
        assert_eq!(first_zoom, Some(3));
        assert!(star(2).y > bounds.top);
        // The bounds test is on the translate before `cam_offset_y`.
        assert!(star(3).y + cam_offset_y > bounds.top);
        // More than 1000 units off the stage plane: the battle camera.
        let off_plane = Vec3::new(0.0, 0.0, 1000.5);
        assert!(!camera.tick_player_zoom_in_bounds(
            off_plane,
            0.0,
            bounds,
            (0.0, 0.0),
            1000.0,
            0.1,
            28.0
        ));
    }

    #[test]
    fn target_distance_snaps_outward_and_damps_inward_like_the_original() {
        assert_eq!(approach_target_distance(2500.0, 4000.0), 4000.0);
        assert!((approach_target_distance(10000.0, 4000.0) - 9550.0).abs() < f32::EPSILON);
        assert_eq!(approach_target_distance(4000.0, 4000.0), 4000.0);
    }

    #[test]
    fn bounds_clamp_leaves_an_interior_point_alone() {
        let b = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        let p = Vec3::new(100.0, 200.0, 0.0);
        assert_eq!(b.clamp(p), p);
    }

    #[test]
    fn bounds_clamp_pulls_a_point_back_on_every_axis() {
        let b = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        assert_eq!(
            b.clamp(Vec3::new(9000.0, 9000.0, 0.0)),
            Vec3::new(3900.0, 4000.0, 0.0)
        );
        assert_eq!(
            b.clamp(Vec3::new(-9000.0, -9000.0, 0.0)),
            Vec3::new(-3900.0, -2000.0, 0.0)
        );
    }

    #[test]
    fn pan_scale_matches_the_real_formula_at_its_own_named_points() {
        // The two boundary constants the real function returns outright.
        assert_eq!(pan_scale(15001.0), 0.1);
        assert_eq!(pan_scale(1999.0), 0.05);
        // The midpoint of the interpolated range: (1 - 0.5) * 0.05 + 0.05.
        assert!((pan_scale(8500.0) - 0.075).abs() < 1e-6);
        // The two real discontinuities this function deliberately keeps
        // (see its own doc comment): approaching 2000 and 15000 from
        // inside the interpolated range does *not* approach the boundary
        // constants smoothly.
        assert!((pan_scale(2001.0) - 0.099996).abs() < 1e-4);
        assert!((pan_scale(14999.0) - 0.050004).abs() < 1e-4);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn a_stationary_fighter_lets_the_camera_settle_and_stay_settled() {
        // No hand-derived target position here (that both duplicates the
        // formula under test and is easy to get subtly wrong -- an earlier
        // version of this test did exactly that, forgetting the single-
        // player zoom multiplier). Instead: run long enough to converge,
        // then confirm a further stretch of identical input barely moves
        // it at all.
        let mut cam = Camera::default();
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        for _ in 0..300 {
            cam.tick(Vec3::ZERO, false, bounds, 0.0, 15.0 / 11.0);
        }
        let settled = cam;
        for _ in 0..30 {
            cam.tick(Vec3::ZERO, false, bounds, 0.0, 15.0 / 11.0);
        }
        assert!(
            (cam.at.x - settled.at.x).abs() < 1.0,
            "at.x drifted from {} to {}",
            settled.at.x,
            cam.at.x
        );
        assert!((cam.eye - settled.eye).length() < 1.0);
        assert!(cam.eye.x.is_finite() && cam.eye.y.is_finite() && cam.eye.z.is_finite());
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_camera_follows_a_fighter_that_walks_away() {
        let mut cam = Camera::default();
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        for _ in 0..120 {
            cam.tick(Vec3::new(2000.0, 0.0, 0.0), false, bounds, 0.0, 15.0 / 11.0);
        }
        // 120 frames (2 seconds) is long enough for the 10%/7.5% lerps to
        // have converged close to the interest box's own centre -- the
        // fighter's position plus the facing-dependent asymmetric offset
        // (RE-131: right-facing is `-700`/`+1000` around the fighter, times
        // the 1-player zoom of `1.5`), not just taken one small step
        // toward it.
        let expected_x = 2000.0 + (1000.0 - 700.0) * 0.5 * 1.5;
        assert!(
            (cam.at.x - expected_x).abs() < 5.0,
            "at.x = {}, expected close to {expected_x}",
            cam.at.x
        );
        assert!(cam.eye.x.is_finite() && cam.eye.y.is_finite() && cam.eye.z.is_finite());
    }

    fn settle(stage_camera: StageCamera, acid_level: (f32, f32), target: Vec3) -> Camera {
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        let mut cam = Camera {
            stage_camera,
            acid_level,
            ..Camera::default()
        };
        for _ in 0..400 {
            cam.tick(target, false, bounds, 0.05, 15.0 / 11.0);
        }
        cam
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_inishie_camera_looks_straight_down_the_z_axis_wherever_at_is() {
        // gmCameraUpdateInishieFocus: `gmCameraGetAdjustAtAngle(at, 0, 0)`.
        // Only the stage's light angle tilts the eye; the default camera
        // turns it by up to 17.5 degrees for an off-centre `at`.
        let target = Vec3::new(3000.0, 2500.0, 0.0);
        let inishie = settle(StageCamera::Inishie, (0.0, 0.0), target);
        let default = settle(StageCamera::Default, (0.0, 0.0), target);
        let off = inishie.eye - inishie.at;
        assert!(off.x.abs() < 1.0, "Inishie eye turned by {}", off.x);
        let dir = adjust_at_angle(0.0, 0.0, 0.05, (0.0, 0.0));
        let expected = dir.y / dir.z;
        assert!(
            (off.y / off.z - expected).abs() < 1e-3,
            "pitch {} vs {expected}",
            off.y / off.z
        );
        let turned = default.eye - default.at;
        assert!(turned.x < -500.0, "default eye turn {}", turned.x);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn the_zebes_camera_keeps_its_eye_target_above_the_acid() {
        let target = Vec3::new(0.0, 0.0, 0.0);
        let default = settle(StageCamera::Default, (0.0, 0.0), target);
        // A low acid leaves the default camera bit for bit.
        let low = settle(StageCamera::Zebes, (-6000.0, 0.0), target);
        assert_eq!(
            low,
            Camera {
                stage_camera: StageCamera::Zebes,
                acid_level: (-6000.0, 0.0),
                ..default
            }
        );
        // gmCameraUpdateAcidZoom: `current + (step + 3000)` floors the
        // eye's target height.
        let floor = 2000.0 + (4.0 + 3000.0);
        assert!(default.eye.y < floor);
        let high = settle(StageCamera::Zebes, (2000.0, 4.0), target);
        assert!(
            (high.eye.y - floor).abs() < 1.0,
            "eye.y {} vs {floor}",
            high.eye.y
        );
        assert_eq!(high.at, default.at);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn one_fighter_wrapper_matches_the_general_interest_path() {
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        let target = Vec3::new(1200.0, 250.0, 0.0);
        let mut wrapped = Camera::default();
        let mut general = Camera::default();
        wrapped.tick(target, true, bounds, 0.03, 15.0 / 11.0);
        general.tick_interests(
            &[Interest {
                target_pos: target,
                facing_left: true,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: false,
                dead_up: false,
                team_bounds: None,
            }],
            bounds,
            0.03,
            15.0 / 11.0,
        );
        assert_eq!(wrapped, general);
    }

    #[test]
    fn a_dead_up_interest_skips_the_bounds_clamp() {
        let bounds = Bounds {
            top: 2000.0,
            bottom: -2000.0,
            left: -3000.0,
            right: 3000.0,
        };
        let above = Interest {
            target_pos: Vec3::new(0.0, 2600.0, 0.0),
            zoom_frame: 1.0,
            zoom_range: 1.0,
            ..Interest::default()
        };
        let clamped = calculate_interest(&[above], bounds).0;
        let star = calculate_interest(
            &[Interest {
                dead_up: true,
                team_bounds: None,
                ..above
            }],
            bounds,
        )
        .0;
        assert!(star.y > clamped.y);
    }

    #[test]
    fn a_team_enemy_clamps_to_the_team_bounds_even_when_dead_up() {
        let bounds = Bounds {
            top: 2000.0,
            bottom: -2000.0,
            left: -3000.0,
            right: 3000.0,
        };
        let team = Bounds {
            top: 1000.0,
            bottom: -1000.0,
            left: -1500.0,
            right: 1500.0,
        };
        let at = |pos| Interest {
            target_pos: pos,
            zoom_frame: 1.0,
            zoom_range: 1.0,
            ..Interest::default()
        };
        let enemy = |pos| Interest {
            team_bounds: Some(team),
            dead_up: true,
            ..at(pos)
        };
        let far = Vec3::new(2600.0, 2600.0, 0.0);
        let want = calculate_interest(&[at(Vec3::new(1500.0, 1000.0, 0.0))], bounds);
        assert_eq!(calculate_interest(&[enemy(far)], bounds), want);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn a_followed_weapon_widens_the_box_within_1000_of_the_fighters() {
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        let fighter = Interest {
            target_pos: Vec3::new(0.0, 0.0, 0.0),
            zoom_frame: 1.0,
            zoom_range: 1.0,
            ..Interest::default()
        };
        // ONE_PLAYER_ZOOM 1.5: the fighter alone spans x -1050..1500.
        let (alone, hz, vt) = calculate_interest_scaled(&[fighter], &[], bounds, 1.0);
        assert_eq!((alone.x, hz, vt), (225.0, 1275.0, 1050.0));
        // A Boomerang 3000 to the right is clamped to 1000 past the
        // fighter, then adds 1000: right edge 2000.
        let weapon = [Vec3::new(3000.0, 500.0, 0.0)];
        let (with, hz, vt) = calculate_interest_scaled(&[fighter], &weapon, bounds, 1.0);
        assert_eq!((with.x, hz), (475.0, 1525.0));
        // y 500 adds 1000: top 1500, bottom stays the fighter's -1050.
        assert_eq!(vt, 1275.0);
        // Above the fighters' extents y clamps to 1000: top 2000.
        let high = [Vec3::new(0.0, 3000.0, 0.0)];
        let (_, _, vt) = calculate_interest_scaled(&[fighter], &high, bounds, 1.0);
        assert_eq!(vt, 1525.0);
        // No fighters: the weapon loop never runs.
        assert_eq!(
            calculate_interest_scaled(&[], &weapon, bounds, 1.0),
            calculate_interest_scaled(&[], &[], bounds, 1.0)
        );
    }

    #[test]
    fn two_fighters_union_their_original_asymmetric_interest_boxes() {
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        let interests = [
            Interest {
                target_pos: Vec3::new(-1000.0, 150.0, 0.0),
                facing_left: false,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: false,
                dead_up: false,
                team_bounds: None,
            },
            Interest {
                target_pos: Vec3::new(1000.0, 250.0, 0.0),
                facing_left: true,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: false,
                dead_up: false,
                team_bounds: None,
            },
        ];
        let (interest, hz, vt) = calculate_interest(&interests, bounds);

        // With dGMCameraPlayerZoomRanges[2] == 1.32, the outer edges are
        // -1000 - 700*1.32 and 1000 + 700*1.32. The vertical union is
        // 150 - 700*1.32 through 250 + 700*1.32.
        assert!((hz - 1924.0).abs() < f32::EPSILON);
        assert!((vt - 974.0).abs() < f32::EPSILON);
        assert!(interest.x.abs() < f32::EPSILON);
        let expected_y = (0.5 - target_at_y(hz)) * 400.0;
        assert!((interest.y - expected_y).abs() < 1e-4);
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn settled_dream_land_camera_matches_the_original_rom_trace() {
        let bounds = Bounds {
            top: 4000.0,
            bottom: -2000.0,
            left: -3900.0,
            right: 3900.0,
        };
        // Player 1 Mario on the centre floor and player 2 Pikachu on the
        // left platform, including their packed camera offsets and the Wait
        // zoom applied after 120 ticks. These are the exact stable inputs in
        // the scripted original-ROM trace recorded by RE-151.
        let interests = [
            Interest {
                target_pos: Vec3::new(0.0, 250.0, 0.0),
                facing_left: true,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: true,
                dead_up: false,
                team_bounds: None,
            },
            Interest {
                target_pos: Vec3::new(-1397.0, 1054.0, 0.0),
                facing_left: false,
                zoom_frame: 1.0,
                zoom_range: 1.0,
                idle_zoomed_out: true,
                dead_up: false,
                team_bounds: None,
            },
        ];
        let mut camera = Camera::default();
        for _ in 0..1000 {
            camera.tick_interests(&interests, bounds, (-10.0f32).to_radians(), 15.0 / 11.0);
        }

        let original_at = Vec3::new(-698.5003, 617.1825, 0.0);
        let original_eye = Vec3::new(-413.7114, 1045.3188, 3137.6443);
        assert!(
            (camera.target_dist - 3181.2507).abs() < 0.1,
            "target_dist = {}",
            camera.target_dist
        );
        assert!(
            (camera.at - original_at).length() < 0.1,
            "at = {:?}",
            camera.at
        );
        // The original's `syVectorMag3D` + `syVectorNorm3D` implementation
        // leaves a sub-unit steady-state residual where the algebraically
        // equivalent lerp converges fully. It is 0.67 game units here, under
        // one tenth of a pixel in the captured viewport.
        assert!(
            (camera.eye - original_eye).length() < 1.0,
            "eye = {:?}",
            camera.eye
        );
        assert!((camera.fovy_degrees - 38.0).abs() < 0.001);
    }
}
