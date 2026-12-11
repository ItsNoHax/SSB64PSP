//! Grabs, captures and throws — the shared `ftcommoncatch*.c`,
//! `ftcommoncapture*.c`, `ftcommonthrow*.c` and `ftcommonthrown*.c` statuses,
//! plus Donkey Kong's cargo carry (`ftdonkeythrowf*.c`).
//!
//! ## Two fighters, one link
//!
//! The original links a grabbing fighter (`catch_gobj`) and the fighter it
//! holds (`capture_gobj`) by pointer, and each side's callbacks write the
//! other's status directly. Here a [`Fighter`] holds no reference to another
//! fighter, so a callback that must act on the partner queues a
//! [`GrabEvent`] in [`GrabState::outbox`] instead. The match loop calls
//! [`exchange`] right after each fighter's tick. That delivers the events
//! before the partner runs its own tick, which is the order the original's
//! direct writes give: a fighter processed later in the frame sees its new
//! status in the same frame. [`exchange`] also refreshes each side's
//! [`Holder`] snapshot, which is what a held fighter reads where the original
//! reads `capture_fp`.
//!
//! [`search_catch`] is `ftMainProcSearchCatch`. The match loop calls it in the
//! hit-collision phase, after every fighter has ticked, as the original does.
//!
//! ## Documented deviations
//!
//! * **Attachment joint.** The runtime samples the catcher's heavy-item
//!   joint matrix and the held fighter's first child translation. Gameplay
//!   applies the negative child translation through that matrix; rendering
//!   uses its rotation. Host tests without a skeleton use the catcher root.
//! * **Catch collision.** Catch boxes use their posed joint transform,
//!   including hand rotations and offsets, against the target's grabbable
//!   joint hurtboxes; intangible or invincible parts and bodies are skipped
//!   (`ftMainSearchFighterCatch`).
//! * **No 1P stats.** Throw damage is staled by the catcher's queue
//!   ([`crate::stale`]) when the catcher queues the release, and the
//!   catcher's queue records the throw when the damage lands.
//! * **Throw attack colls.** Mario's and Fox's back throws make attack
//!   collisions from their motion scripts ([`crate::motion`]).
//!   [`crate::combat::search_fighter_hits`] skips the held fighter, as
//!   `ftMainSearchFighterAttack` skips `capture_gobj`, so
//!   only bystanders can be hit.
//! * **Held fighters hit by a third party.** `ftCommonDamageUpdateMain`
//!   keeps the hold below [`crate::attack::CATCH_RELEASE_THRESHOLD`] and
//!   otherwise drops it, sending the catcher
//!   [`GrabEvent::CaptureHitRelease`]. Hits are gathered per frame
//!   ([`crate::combat`]) and a kept hold hands the catcher the hitlag
//!   ([`GrabEvent::CatcherHitlag`]). The catcher's branches that read the
//!   held partner's same-frame `damage_knockback` still take the
//!   single-hit path: each fighter resolves without the other's state.
//! * **Losing grip.** `ftCommonThrownReleaseFighterLoseGrip` snaps a thrown
//!   fighter to its joint 4 minus 300 and runs the catcher-relative floor
//!   collision. Here the fighter keeps its held position and the normal
//!   airborne collision runs from there on its next tick.

use ssb_engine::input::N64Buttons;
use ssb_engine::math::Vec3;

use crate::attack::{self, Hitbox};
use crate::collision::{self, Segment};
use crate::fighter::{Facing, Fighter, FighterKind, JointTransform, Situation};
use crate::physics;
use crate::stale::MotionAttackId;
use crate::status::{self, AnyStatus, DonkeyStatus, JumpInput, Status, StatusTiming};

/// `FTCOMMON_CATCH_THROW_WAIT` — frames before a held fighter is thrown
/// forward automatically.
pub const CATCH_THROW_WAIT: i32 = 60;
/// `FTCOMMON_CATCH_THROW_STICK_RANGE_MIN`.
pub const CATCH_THROW_STICK_RANGE_MIN: i32 = 20;
/// `FTCOMMON_CAPTURE_MASH_STICK_RANGE_MIN`.
pub const CAPTURE_MASH_STICK_RANGE_MIN: i32 = 40;
/// `FTCOMMON_THROWFF_TURN_STICK_RANGE_MIN`.
pub const THROWFF_TURN_STICK_RANGE_MIN: i32 = 20;
/// `FTCOMMON_THROWFF_TURN_FRAMES`.
pub const THROWFF_TURN_FRAMES: i32 = 6;
/// `FTCOMMON_THROWFFALL_SKIPLANDING_VEL_Y_MAX`.
pub const THROWFFALL_SKIPLANDING_VEL_Y_MAX: f32 = -20.0;

/// `FTThrowHitDesc`: the knockback a throw deals. `[0]` is the throw itself;
/// `[1]` is used when the catcher is hit and lets go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThrowHitDesc {
    /// `status_id`: a forced damage status, or `None` for the table's own.
    pub status: Option<Status>,
    pub damage: i32,
    pub angle: i32,
    pub kb_scale: i32,
    pub kb_weight: i32,
    pub kb_base: i32,
    pub element: crate::combat::Element,
}

const fn desc(
    status: Option<Status>,
    damage: i32,
    angle: i32,
    kbs: i32,
    kbw: i32,
    kbb: i32,
) -> ThrowHitDesc {
    ThrowHitDesc {
        status,
        damage,
        angle,
        kb_scale: kbs,
        kb_weight: kbw,
        kb_base: kbb,
        element: crate::combat::Element::Normal,
    }
}

/// Each fighter's `FTThrowHitDesc[2]` tables from its `*MainMotion` file:
/// the catch, the forward and back throws, and the special moves that
/// `SetThrow` (`ftMotionCommandSetThrow`).
pub(crate) mod throw_descs {
    use super::ThrowHitDesc;
    use crate::combat::Element;
    use crate::status::Status;
    use ssb_tables::{Decoded, Table, TableId};

    /// `TableId::ThrowDescs`: `ssb_tablegen::throw_descs::DESCS`' pairs of
    /// `[status index, damage, angle, kb_scale, kb_weight, kb_base,
    /// element]` (ROM data from the pack; zeros in a stub build).
    static WORDS: Table<[[[i32; 7]; 2]; 40]> = Table::new(TableId::ThrowDescs);

    /// Pair `i` of [`WORDS`], decoded once per static.
    fn decode(i: usize) -> [ThrowHitDesc; 2] {
        const STATUSES: [Option<Status>; 4] = [
            None,
            Some(Status::DamageFlyN),
            Some(Status::DamageFlyTop),
            Some(Status::DamageFlyRoll),
        ];
        WORDS[i].map(
            |[status, damage, angle, kb_scale, kb_weight, kb_base, element]| ThrowHitDesc {
                status: STATUSES[status as usize % STATUSES.len()],
                damage,
                angle,
                kb_scale,
                kb_weight,
                kb_base,
                element: Element::from_raw(element as u32),
            },
        )
    }

    macro_rules! descs {
        ($($i:literal $name:ident),* $(,)?) => {
            $(
                #[allow(dead_code)]
                pub static $name: Decoded<[ThrowHitDesc; 2]> = Decoded::new(|| decode($i));
            )*
            const _: () = assert!([$($i),*].len() == 40);
        };
    }
    descs!(
        0 MARIO_CATCH, 1 MARIO_THROW_F, 2 MARIO_THROW_B, 3 FOX_CATCH, 4 FOX_THROW_F, 5 FOX_THROW_B,
        6 DONKEY_CATCH, 7 DONKEY_THROW_FF, 8 DONKEY_THROW_B, 9 SAMUS_CATCH, 10 SAMUS_THROW_F,
        11 SAMUS_THROW_B, 12 LUIGI_CATCH, 13 LUIGI_THROW_F, 14 LUIGI_THROW_B, 15 LINK_CATCH,
        16 LINK_THROW_F, 17 LINK_THROW_B, 18 KIRBY_CATCH, 19 KIRBY_THROW_F, 20 KIRBY_THROW_B,
        21 KIRBY_INHALE, 22 KIRBY_EGG_LAY, 23 PURIN_CATCH, 24 PURIN_THROW_F, 25 PURIN_THROW_B,
        26 CAPTAIN_CATCH, 27 CAPTAIN_THROW_F, 28 CAPTAIN_THROW_B, 29 CAPTAIN_DIVE, 30 NESS_CATCH,
        31 NESS_THROW_F, 32 NESS_THROW_B, 33 PIKACHU_CATCH, 34 PIKACHU_THROW_F, 35 PIKACHU_THROW_B,
        36 YOSHI_CATCH, 37 YOSHI_THROW_F, 38 YOSHI_THROW_B, 39 YOSHI_EGG_LAY,
    );
}
use throw_descs::{
    CAPTAIN_THROW_B, CAPTAIN_THROW_F, DONKEY_THROW_B, FOX_THROW_B, FOX_THROW_F, KIRBY_THROW_B,
    LINK_THROW_B, LINK_THROW_F, LUIGI_THROW_B, LUIGI_THROW_F, MARIO_CATCH, MARIO_THROW_B,
    MARIO_THROW_F, NESS_THROW_B, NESS_THROW_F, PIKACHU_THROW_B, PIKACHU_THROW_F, PURIN_THROW_B,
    PURIN_THROW_F, SAMUS_THROW_B, SAMUS_THROW_F, YOSHI_THROW_B, YOSHI_THROW_F,
};
pub(crate) use throw_descs::{KIRBY_INHALE, KIRBY_THROW_F};

/// `FTThrowReleaseDesc dFTCommonCaptureKnockbackCatch`: what the catcher
/// suffers when the held fighter breaks free. `{ angle, kbs, kbw, kbb }`.
static CAPTURE_KNOCKBACK_CATCH: ssb_tables::Decoded<(i32, i32, i32, i32)> =
    ssb_tables::Decoded::new(|| release_desc(*crate::d_arrays::FT_COMMON_CAPTURE_KNOCKBACK_CATCH));
/// `dFTCommonCaptureKnockbackCapture`: what the escaping fighter suffers.
static CAPTURE_KNOCKBACK_CAPTURE: ssb_tables::Decoded<(i32, i32, i32, i32)> =
    ssb_tables::Decoded::new(|| {
        release_desc(*crate::d_arrays::FT_COMMON_CAPTURE_KNOCKBACK_CAPTURE)
    });

/// An `FTThrowReleaseDesc` as the `{ angle, kbs, kbw, kbb }` tuple.
pub(crate) const fn release_desc(d: [i32; 4]) -> (i32, i32, i32, i32) {
    (d[0], d[1], d[2], d[3])
}

/// The motion flag and frame at which a script's `SetFlag` fires, or `None`.
/// Frame numbers are the scripts' `Wait`/`WaitAsync` cursors.
#[derive(Debug, Clone, Copy, PartialEq)]
struct ThrowScript {
    /// `SetThrow` descriptor, if the script sets one.
    desc: Option<[ThrowHitDesc; 2]>,
    /// `SetFlag1(1)`: turn around (back throws).
    flag1: Option<f32>,
    /// `SetFlag2(n)`: release. `1` throws toward the new back, `2` forward.
    flag2: Option<(f32, u8)>,
    /// Figatree length (`ssb_rom::anim::EXPECTED_FRAMES`).
    length: f32,
}

fn throw_script(kind: FighterKind, back: bool) -> ThrowScript {
    match (base_kind(kind), back) {
        (FighterKind::Mario, false) => ThrowScript {
            desc: Some(*MARIO_THROW_F),
            flag1: None,
            flag2: Some((14.0, 1)),
            length: 28.0,
        },
        // Wait(4) WaitAsync(10) Wait(8), two Wait(14) loops, then SetFlag1 at
        // 46; the following WaitAsync(45) has already passed, so SetFlag2
        // fires on the same frame.
        (FighterKind::Mario, true) => ThrowScript {
            desc: Some(*MARIO_THROW_B),
            flag1: Some(46.0),
            flag2: Some((46.0, 1)),
            length: 67.0,
        },
        (FighterKind::Fox, false) => ThrowScript {
            desc: Some(*FOX_THROW_F),
            flag1: None,
            flag2: Some((10.0, 1)),
            length: 35.0,
        },
        (FighterKind::Fox, true) => ThrowScript {
            desc: Some(*FOX_THROW_B),
            flag1: None,
            flag2: Some((19.0, 2)),
            length: 40.0,
        },
        // Donkey Kong's forward throw only lifts; the cargo statuses throw.
        (FighterKind::Donkey, false) => ThrowScript {
            desc: None,
            flag1: None,
            flag2: None,
            length: 20.0,
        },
        (FighterKind::Donkey, true) => ThrowScript {
            desc: Some(*DONKEY_THROW_B),
            flag1: Some(4.0),
            flag2: Some((9.0, 1)),
            length: 22.0,
        },
        // Luigi's throws play Mario's figatrees and keep Mario's event frames.
        (FighterKind::Luigi, false) => ThrowScript {
            desc: Some(*LUIGI_THROW_F),
            flag1: None,
            flag2: Some((14.0, 1)),
            length: 28.0,
        },
        (FighterKind::Luigi, true) => ThrowScript {
            desc: Some(*LUIGI_THROW_B),
            flag1: Some(46.0),
            flag2: Some((46.0, 1)),
            length: 67.0,
        },
        // WaitAsync(12), Wait(8): both throws release at frame 20.
        (FighterKind::Link, false) => ThrowScript {
            desc: Some(*LINK_THROW_F),
            flag1: None,
            flag2: Some((20.0, 1)),
            length: 40.0,
        },
        (FighterKind::Link, true) => ThrowScript {
            desc: Some(*LINK_THROW_B),
            flag1: None,
            flag2: Some((20.0, 2)),
            length: 40.0,
        },
        // WaitAsync(4), WaitAsync(19): both throws release at frame 19.
        (FighterKind::Yoshi, false) => ThrowScript {
            desc: Some(*YOSHI_THROW_F),
            flag1: None,
            flag2: Some((19.0, 1)),
            length: 39.0,
        },
        (FighterKind::Yoshi, true) => ThrowScript {
            desc: Some(*YOSHI_THROW_B),
            flag1: None,
            flag2: Some((19.0, 2)),
            length: 49.0,
        },
        (FighterKind::Captain, false) => ThrowScript {
            desc: Some(*CAPTAIN_THROW_F),
            flag1: None,
            flag2: Some((20.0, 1)),
            length: 44.0,
        },
        (FighterKind::Captain, true) => ThrowScript {
            desc: Some(*CAPTAIN_THROW_B),
            flag1: None,
            flag2: Some((20.0, 2)),
            length: 44.0,
        },
        // The forward throw is Kirby's own `ThrowF` statuses; the release is
        // in `ThrowFLanding` (`crate::kirby`).
        (FighterKind::Pikachu, false) => ThrowScript {
            desc: Some(*PIKACHU_THROW_F),
            flag1: None,
            flag2: Some((20.0, 1)),
            length: 30.0,
        },
        (FighterKind::Pikachu, true) => ThrowScript {
            desc: Some(*PIKACHU_THROW_B),
            flag1: None,
            flag2: Some((34.0, 2)),
            length: 43.0,
        },
        (FighterKind::Ness, back) => ThrowScript {
            desc: Some(if back { *NESS_THROW_B } else { *NESS_THROW_F }),
            flag1: None,
            flag2: Some((27.0, if back { 2 } else { 1 })),
            length: 45.0,
        },
        // `dPurinMainMotion_ThrowF`: `Wait(4)`, `WaitAsync(8)`, then
        // `SetFlag2(1)`; the forward throw launches into `DamageFlyRoll`.
        (FighterKind::Purin, false) => ThrowScript {
            desc: Some(*PURIN_THROW_F),
            flag1: None,
            flag2: Some((8.0, 1)),
            length: 40.0,
        },
        // `dPurinMainMotion_ThrowB`: `SetFlag2(2)` at `WaitAsync(24)`.
        (FighterKind::Purin, true) => ThrowScript {
            desc: Some(*PURIN_THROW_B),
            flag1: None,
            flag2: Some((24.0, 2)),
            length: 50.0,
        },
        (FighterKind::Kirby, false) => ThrowScript {
            desc: Some(*KIRBY_THROW_F),
            flag1: None,
            flag2: None,
            length: 45.0,
        },
        (FighterKind::Kirby, true) => ThrowScript {
            desc: Some(*KIRBY_THROW_B),
            flag1: None,
            flag2: Some((24.0, 1)),
            length: 50.0,
        },
        // Wait(4) then WaitAsync(9): both throws release at frame 9.
        (FighterKind::Samus, false) => ThrowScript {
            desc: Some(*SAMUS_THROW_F),
            flag1: None,
            flag2: Some((9.0, 1)),
            length: 42.0,
        },
        (FighterKind::Samus, true) => ThrowScript {
            desc: Some(*SAMUS_THROW_B),
            flag1: None,
            flag2: Some((9.0, 2)),
            length: 42.0,
        },
        _ => ThrowScript {
            desc: None,
            flag1: None,
            flag2: None,
            length: 0.0,
        },
    }
}

/// Polygon, Metal and Giant fighters share their base fighter's motion data.
pub(crate) fn base_kind(kind: FighterKind) -> FighterKind {
    kind.character()
}

/// `FTAttributes::joint_itemheavy_id`: the joint a held fighter hangs from
/// (`203_MarioMain.c`, `209_FoxMain.c`, `213_DonkeyMain.c`,
/// `217_SamusMain.c`, `221_LuigiMain.c`, `225_LinkMain.c`, `247_YoshiMain.c`).
/// The runtime samples its world position into [`GrabState::anchor`].
pub fn itemheavy_joint(kind: FighterKind) -> Option<usize> {
    match base_kind(kind) {
        FighterKind::Mario | FighterKind::Luigi => Some(28),
        FighterKind::Fox => Some(30),
        FighterKind::Donkey => Some(29),
        FighterKind::Samus => Some(36),
        FighterKind::Link => Some(35),
        // The tongue, which also carries a swallowed fighter.
        FighterKind::Yoshi => Some(31),
        FighterKind::Captain => Some(29),
        FighterKind::Kirby | FighterKind::Pikachu | FighterKind::Ness => Some(30),
        FighterKind::Purin => Some(29),
        _ => None,
    }
}

/// `FTAttributes::is_have_catch`: every fighter except the Polygon team.
pub fn has_catch(kind: FighterKind) -> bool {
    !kind.is_polygon()
}

/// [`catch_colls`]' boxes: `(hitbox, joint, (is_hit_air, is_hit_ground))`.
type CatchColls = [(Hitbox, u8, (bool, bool)); crate::motion::SCRIPT_ATTACK_COLLS_MAX];

/// The catch boxes the status's motion script makes, `(hitbox, joint)`:
/// `Catch` (active over [`catch_coll_frames`]), Falcon Dive, Inhale and
/// Egg Lay. Only the offset, radius and joint are read.
fn catch_colls(kind: FighterKind, status: AnyStatus) -> (CatchColls, usize) {
    let (colls, n) = crate::motion::script_attack_colls(kind, status);
    let mut out = [(Hitbox::NONE, 0, (false, false)); crate::motion::SCRIPT_ATTACK_COLLS_MAX];
    for (o, &(_, joint, hitbox, reach)) in out.iter_mut().zip(&colls[..n]) {
        // `ftParamGetJointID`.
        *o = (
            hitbox,
            i32::from(crate::fteffect::joint_id(kind, joint)).max(0) as u8,
            reach,
        );
    }
    (out, n)
}

/// Frames the `Catch` script's collisions exist: `WaitAsync(6)` and a
/// one-frame clear, or Samus's five `Wait(4)` loops before the beam and its
/// 19-frame reach.
fn catch_coll_frames(kind: FighterKind) -> core::ops::Range<f32> {
    match base_kind(kind) {
        FighterKind::Samus => 20.0..39.0,
        // `WaitAsync(17)`, then four `Wait(3)` loops before the clear.
        FighterKind::Link => 17.0..29.0,
        // `WaitAsync(15)`, then `Wait(6)` before the clear.
        FighterKind::Yoshi => 15.0..21.0,
        _ => 6.0..7.0,
    }
}
/// Figatree lengths of `Catch` and `CatchPull`.
fn catch_length(kind: FighterKind) -> f32 {
    match base_kind(kind) {
        FighterKind::Samus => 100.0,
        FighterKind::Link => 85.0,
        FighterKind::Yoshi => 70.0,
        _ => 16.0,
    }
}
fn catch_pull_length(kind: FighterKind) -> f32 {
    match base_kind(kind) {
        FighterKind::Samus => 10.0,
        FighterKind::Link => 6.0,
        FighterKind::Yoshi => 3.0,
        _ => 2.0,
    }
}
/// `(frame, flag1, flag2)` of a `Catch` script that sets the `CatchPull`
/// start frame, which `ftCommonCatchProcUpdate` then winds down to zero over
/// `flag1` frames. Samus sets `SetFlag1(17)`/`SetFlag2(9)` at frame 20 and
/// Link `SetFlag1(12)`/`SetFlag2(5)` at frame 17, Yoshi `SetFlag1(6)`/
/// `SetFlag2(2)` at frame 15.
fn catch_pull_flags(kind: FighterKind) -> Option<(f32, f32, f32)> {
    match base_kind(kind) {
        FighterKind::Samus => Some((20.0, 17.0, 9.0)),
        FighterKind::Link => Some((17.0, 12.0, 5.0)),
        FighterKind::Yoshi => Some((15.0, 6.0, 2.0)),
        _ => None,
    }
}
/// `CapturePulled`'s figatree (3 frames) holds its last pose.
const CAPTURE_PULLED_LENGTH: f32 = 3.0;
/// `ThrowFTurn`'s figatree length.
const DONKEY_THROWF_TURN_LENGTH: f32 = 12.0;
/// Cargo throw figatree; `SetFlag2(1)` fires at `WaitAsync(18)`.
const DONKEY_THROWFF_LENGTH: f32 = 40.0;
const DONKEY_THROWFF_RELEASE_FRAME: f32 = 18.0;
/// `FTAttributes::throw_walk*_anim_length` (`dDonkeyMain_attr`'s for Donkey
/// Kong): slow, middle, fast.
fn throw_walk_lengths(kind: FighterKind) -> [f32; 3] {
    crate::motion::combat_attrs(kind).map_or([0.0; 3], |a| a.throw_walk_anim_lengths)
}

/// `thrown_status[catch_fp->fkind].ft_thrown[is_back]` from each thrower's
/// `FTAttributes`: the status to play first (if any) and the one to settle
/// into. Indexed by the held fighter's `FTKind`.
pub fn thrown_status(
    thrower: FighterKind,
    held: FighterKind,
    back: bool,
) -> (Option<Status>, Status) {
    use Status::{ThrownCommon as C, ThrownFoxB as FB, ThrownFoxF as FF};
    match base_kind(thrower) {
        // `dLuigiMain_thrown_status` equals `dMarioMain_thrown_status`.
        FighterKind::Mario | FighterKind::Luigi => {
            if back {
                (Some(Status::ThrownMarioBStart), Status::ThrownMarioB)
            } else {
                (None, C)
            }
        }
        FighterKind::Donkey => {
            if back {
                (None, C)
            } else {
                (Some(Status::ThrownDonkeyF), Status::Shouldered)
            }
        }
        // `dFoxMain_thrown_status`: the Arwing-sized fighters (Fox, Kirby,
        // Jigglypuff and Polygons of them) take Fox's own thrown motions;
        // Donkey Kong and Samus start in `ThrownFoxFStart`.
        FighterKind::Fox => {
            let index = held as u8;
            match (index, back) {
                (1 | 8 | 10 | 15 | 22 | 24, false) => (None, FF),
                (1 | 8 | 10 | 15 | 22 | 24, true) => (None, FB),
                (2 | 16 | 26, false) => (Some(Status::ThrownFoxFStart), C),
                (3 | 17, false) => (Some(Status::ThrownFoxFStart), FF),
                (3 | 17, true) => (None, FB),
                _ => (None, C),
            }
        }
        _ => (None, C),
    }
}

/// Figatree length of a thrown status for the fighter playing it, or `None`
/// when it loops or the fighter has no such motion.
pub fn thrown_length(held: FighterKind, status: Status) -> Option<f32> {
    let lengths: [u16; 8] = match base_kind(held) {
        // Luigi's thrown motions name Mario's figatrees.
        FighterKind::Mario | FighterKind::Luigi => [20, 10, 0, 0, 40, 0, 0, 0],
        FighterKind::Fox => [18, 10, 0, 0, 0, 10, 10, 18],
        FighterKind::Donkey => [20, 10, 5, 0, 0, 6, 0, 0],
        FighterKind::Samus => [20, 10, 5, 0, 0, 0, 5, 10],
        FighterKind::Link => [32, 10, 5, 0, 0, 0, 0, 0],
        FighterKind::Yoshi => [20, 10, 0, 0, 0, 0, 0, 0],
        FighterKind::Captain => [20, 10, 0, 0, 0, 0, 0, 0],
        FighterKind::Kirby => [18, 20, 0, 0, 0, 0, 10, 10],
        FighterKind::Pikachu => [20, 10, 0, 0, 0, 0, 0, 0],
        FighterKind::Purin => [18, 20, 0, 0, 0, 0, 10, 10],
        FighterKind::Ness => [20, 10, 0, 0, 0, 0, 0, 0],
        _ => [0; 8],
    };
    let index = (status as u16).checked_sub(Status::ThrownDonkeyF as u16)? as usize;
    lengths
        .get(index)
        .copied()
        .filter(|&n| n > 0)
        .map(f32::from)
}

/// What a held fighter reads from its catcher — the `capture_fp` fields the
/// original dereferences. Refreshed by [`exchange`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Holder {
    pub stat: crate::spgame::live::AttackStat,
    pub kind: FighterKind,
    pub pos: Vec3,
    pub facing: Facing,
    pub status: AnyStatus,
    /// World position of the catcher's `joint_itemheavy_id` joint.
    pub anchor: Vec3,
    /// Full current heavy-item joint transform, when a skeleton is present.
    pub anchor_transform: Option<JointTransform>,
    /// The catcher's floor line, or `None` while it is airborne.
    pub floor_line: Option<u16>,
    /// The catcher's map diamond (`coll_data.map_coll`), which
    /// `mpCommonRunFighterCollisionDefault` sweeps a released fighter from.
    pub coll: crate::ground::BodyColl,
    pub percent: u16,
    /// `capture_fp->handicap`.
    pub handicap: u8,
    /// Kirby's `status_vars.kirby.specialn.dist` during an Inhale.
    pub kirby_dist: ssb_engine::math::Vec2,
    /// `capture_fp->motion_attack_id`, `->motion_count` and the catcher's
    /// stale queue: what `ftParamGetStaledDamage(capture_fp->player, ...)`
    /// reads when the held side deals the catcher's damage (Yoshi's egg
    /// lay, `ftcommoncaptureyoshi.c:367`).
    pub attack_id: MotionAttackId,
    pub motion_count: u16,
    pub stale: crate::stale::StaleQueue,
}

/// A throw's damage staled by the catcher at the moment it queued the
/// release, and the motion to record in the catcher's queue if it lands.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StaledThrow {
    pub stat: crate::spgame::live::AttackStat,
    pub damage: i32,
    pub attack_id: MotionAttackId,
    pub motion_count: u16,
}

impl StaledThrow {
    pub(crate) fn of(f: &Fighter, damage: i32) -> Self {
        StaledThrow {
            stat: f.stats.attack,
            damage: crate::stale::staled_damage(f, damage),
            attack_id: f.motion.attack_id,
            motion_count: f.motion.count,
        }
    }
}

/// A write the original makes to the other fighter of a grab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GrabEvent {
    /// `proc_capture` → `ftCommonCapturePulledProcCapture`.
    Capture,
    /// `ftCommonCatchPullProcUpdate`: `is_goto_pulled_wait = TRUE`.
    GotoPulledWait,
    /// `ftCommonThrownSetStatusQueue` / `...Immediate`.
    Thrown { first: Option<Status>, then: Status },
    /// `ftCommonCaptureShoulderedSetStatus`: the lift's fixed 8 damage.
    Shouldered { staled: StaledThrow },
    /// `ftCommonThrownReleaseThrownUpdateStats`.
    Release {
        lr: f32,
        /// `is_proc_status`: Falcon Dive leaves no throw pointer.
        script_id: Option<u8>,
        desc: ThrowHitDesc,
        shield_catch: bool,
        staled: StaledThrow,
    },
    /// `ftCommonThrownSetStatusDamageRelease`: the catcher was hit.
    DamageRelease {
        desc: ThrowHitDesc,
        shield_catch: bool,
        staled: StaledThrow,
    },
    /// Sent by the held fighter: a third party's hit reached
    /// `FTCOMMON_DAMAGE_CATCH_RELEASE_THRESHOLD`, so the catcher loses its
    /// grip and takes `ftCommonThrownSetStatusNoDamageRelease`.
    CaptureHitRelease,
    /// `ftCommonCatchCaptureSetStatusRelease`: the catcher fell off its floor.
    LoseGrip,
    /// `ftCommonCaptureApplyCatchKnockback`: the held fighter broke free.
    BreakoutKnockback,
    /// `ftCommonThrownDecideDeadResult`: the partner was KO'd.
    Dead,
    /// `proc_capture` → `ftCommonCaptureYoshiProcCapture` (Egg Lay).
    CaptureYoshi,
    /// Falcon Dive's `ftCommonCaptureCaptainProcCapture`.
    CaptureCaptain,
    /// Yoshi's release script writes `status_vars.common.captureyoshi.stage`.
    YoshiEggStage(u8),
    /// Inhale's `ftCommonCaptureKirbyProcCapture`.
    CaptureKirby,
    /// `catch_fp->is_ignore_dead`: set by Kirby's forward throw
    /// (`ftCommonThrowSetStatus`), cleared at its fall
    /// (`ftKirbyThrowFFallSetStatus`).
    IgnoreDead(bool),
    /// `ftKirbySpecialNCatchProcUpdate`: `is_goto_capturewait` and `is_kirby`.
    KirbyEat { is_kirby: bool },
    /// `ftKirbySpecialNApplyCaptureDamage`: spit or copy damage, staled.
    KirbyDamage { staled: StaledThrow },
    /// `ftParamUpdateStaleQueue(capture_fp->player, this_fp->player, ...)`
    /// written by the held side: Yoshi's egg lay
    /// (`ftKirbySpecialNApplyCaptureDamage(capture_gobj, fighter_gobj, 5)`)
    /// records Yoshi's motion in Yoshi's queue.
    StaleQueue {
        attack_id: MotionAttackId,
        motion_count: u16,
    },
    /// `ftCommonThrownKirbyStarSetStatus` / `...CopyStarSetStatus`.
    KirbyStar { copy: bool, vel: Vec3 },
    /// Sent by the swallowed fighter: `ftCommonCaptureWaitKirbyUpdateBreakoutVars`
    /// moves Kirby. `up` jumps a grounded Kirby, `down` drops it through its
    /// floor, `push_x` pushes it; any of them restarts its figatree.
    KirbyWiggle {
        up: bool,
        down: bool,
        push_x: Option<f32>,
    },
    /// Sent by the swallowed fighter: it broke out, and Kirby takes
    /// `dFTCommonCaptureKirbyKnockbackCatch`.
    KirbyBreakout,
    /// `ftCommonDamageUpdateMain`: a held fighter hit without losing the
    /// hold freezes its catcher for the hit's hitlag.
    CatcherHitlag(i32),
}

const OUTBOX: usize = 4;

/// `FTCATCHKIND_MASK_*` (`ftdef.h:59-75`): a catch status's kind
/// (`catch_mask`) and the kinds a fighter's `capture_immune_mask` refuses.
pub mod catch_kind {
    /// Yoshi's Egg Lay, and Kirby's copy of it.
    pub const YOSHI_SPECIAL_N: u8 = 1 << 0;
    /// Kirby's Inhale.
    pub const KIRBY_SPECIAL_N: u8 = 1 << 1;
    /// Kongo Jungle's Barrel Cannon.
    pub const TARU_CANN: u8 = 1 << 2;
    /// Hyrule Castle's tornado.
    pub const TWISTER: u8 = 1 << 3;
    /// The common `Catch`.
    pub const COMMON: u8 = 1 << 4;
    /// Captain Falcon's Falcon Dive.
    pub const CAPTAIN_SPECIAL_HI: u8 = 1 << 5;
    pub const NONE: u8 = 0;
    pub const ALL: u8 =
        CAPTAIN_SPECIAL_HI | COMMON | TWISTER | TARU_CANN | KIRBY_SPECIAL_N | YOSHI_SPECIAL_N;
}

/// One fighter's side of a grab.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GrabState {
    /// Port of the fighter this one holds — `catch_gobj`.
    pub catch: Option<u8>,
    /// Port of the fighter holding this one — `capture_gobj`.
    pub capture: Option<u8>,
    /// Snapshot of the catcher, while [`GrabState::capture`] is set.
    pub holder: Option<Holder>,
    /// `is_catchstatus`: this status searches for a fighter to grab.
    pub is_catchstatus: bool,
    /// `capture_immune_mask`: the [`catch_kind`] grabs that miss this
    /// fighter. `ftMainSetStatus` clears it on every status change.
    pub capture_immune_mask: u8,
    pub is_shield_catch: bool,
    /// `efManagerSamusGrappleBeamGlowMakeEffect`'s glow: its played
    /// animation frames while it exists (`is_effect_attach`). Read it
    /// through [`grapple_glow_ticks`].
    pub grapple_glow: Option<u16>,
    /// `throw_desc`, set by the current motion script's `SetThrow`.
    pub throw_desc: Option<[ThrowHitDesc; 2]>,
    /// Kind of the held fighter, for the thrown-status table.
    pub catch_kind: Option<FighterKind>,
    /// `status_vars.common.catchwait.throw_wait`.
    pub throw_wait: i32,
    /// `status_vars.common.catchmain.catch_pull_frame_begin` and
    /// `catch_pull_anim_frames`.
    pub catch_pull_frame_begin: f32,
    pub catch_pull_anim_frames: f32,
    /// `status_vars.common.capture.is_goto_pulled_wait`.
    pub is_goto_pulled_wait: bool,
    /// `status_vars.common.thrown.status_id`: the queued thrown status.
    pub thrown_queue: Option<Status>,
    pub breakout_wait: i32,
    pub breakout_lr: i8,
    pub breakout_ud: i8,
    /// `throwff.is_turn` / `turn_tics`.
    pub throwff_turn_tics: i32,
    /// Runtime-sampled world position of `joint_itemheavy_id`.
    pub anchor: Option<Vec3>,
    pub anchor_transform: Option<JointTransform>,
    /// Translation of this fighter's first child of TopN, sampled from its
    /// current runtime joint pose for capture placement.
    pub held_child_offset: Option<Vec3>,
    /// While thrown: `joints[4]`'s origin carried through its collision
    /// locals up to TopN's space, as `gmCollisionGetFighterPartsWorldPosition`
    /// walks it for `ftCommonThrownReleaseFighterLoseGrip` (RE-511). The
    /// runtime samples it with the joints.
    pub thrown_part4: Option<Vec3>,
    /// `FTCOMMON_CAPTURECAPTAIN_MASK_NOUPDATE`: a grounded victim stays put.
    pub captain_no_update: bool,
    /// `fp->is_catch_or_capture`: with the link it picks the fighter's
    /// physics pass ([`runs_in_capture_pass`]). Only the Falcon Dive sets
    /// it; the catches and captures that clear it are the source's.
    pub is_catch_or_capture: bool,
    /// `ftCommonThrownReleaseFighterLoseGrip`'s map sweep, from the catcher's
    /// position with its diamond, run by the next physics step, which has
    /// the map (RE-472).
    pub release_sweep: Option<(Vec3, crate::ground::BodyColl)>,
    /// Catcher side: `ftDonkeyThrowFDamageSetStatus` ran with a fighter
    /// held, so the held fighter is placed at the new pose's hand
    /// (`ftCommonThrownProcPhysics(catch_gobj)`) in the settle pass
    /// ([`place_thrown`]; ftdonkeythrowfdamage.c:44-51).
    pub is_place_held: bool,
    /// Held side: [`place_thrown`] moved this fighter, so its parts are
    /// resampled (`ftParamsUpdateFighterPartsTransformAll` on its TopN,
    /// ftdonkeythrowfdamage.c:50).
    pub is_parts_pending: bool,
    /// Events for the partner, drained by [`exchange`].
    pub outbox: [Option<GrabEvent>; OUTBOX],
    /// Port of the fighter last linked by [`GrabState::catch`] or
    /// [`GrabState::capture`], kept by [`exchange`] after the link drops: a
    /// release is queued as the link is cleared, and [`partner`] still has
    /// to find the fighter it is for.
    pub partner: Option<u8>,
}

impl GrabState {
    pub(crate) fn send(&mut self, event: GrabEvent) {
        if let Some(slot) = self.outbox.iter_mut().find(|e| e.is_none()) {
            *slot = Some(event);
        }
    }
}

/// Whether `f` has queued a throw's release (`GrabEvent::Release`) for its
/// partner, which reads `f`'s hand as this frame's animation posed it.
pub fn release_pending(f: &Fighter) -> bool {
    f.grab
        .outbox
        .iter()
        .flatten()
        .any(|e| matches!(e, GrabEvent::Release { .. }))
}

pub(crate) fn is_donkey(kind: FighterKind) -> bool {
    base_kind(kind) == FighterKind::Donkey
}

/// Whether `f` is in one of Donkey Kong's cargo statuses
/// (`nFTDonkeyStatusThrowFStart..=ThrowFEnd`).
pub fn is_cargo(status: AnyStatus) -> bool {
    matches!(
        status,
        AnyStatus::Donkey(
            DonkeyStatus::ThrowFWait
                | DonkeyStatus::ThrowFWalkSlow
                | DonkeyStatus::ThrowFWalkMiddle
                | DonkeyStatus::ThrowFWalkFast
                | DonkeyStatus::ThrowFTurn
                | DonkeyStatus::ThrowFKneeBend
                | DonkeyStatus::ThrowFFall
                | DonkeyStatus::ThrowFLanding
                | DonkeyStatus::ThrowFDamage
        )
    )
}

/// Whether the status places this fighter at its catcher's hand.
pub fn is_held(status: AnyStatus) -> bool {
    matches!(
        status,
        AnyStatus::Common(
            Status::CapturePulled
                | Status::CaptureWait
                | Status::CaptureYoshi
                | Status::CaptureCaptain
                | Status::CaptureKirby
                | Status::CaptureWaitKirby
                | Status::ThrownDonkeyF
                | Status::ThrownMarioBStart
                | Status::ThrownFoxFStart
                | Status::Shouldered
                | Status::ThrownMarioB
                | Status::ThrownCommon
                | Status::ThrownFoxF
                | Status::ThrownFoxB
        )
    )
}

pub fn is_thrown(status: AnyStatus) -> bool {
    is_held(status)
        && !matches!(
            status,
            AnyStatus::Common(
                Status::CapturePulled
                    | Status::CaptureWait
                    | Status::CaptureYoshi
                    | Status::CaptureCaptain
                    | Status::CaptureKirby
                    | Status::CaptureWaitKirby
            )
        )
}

// ---------------------------------------------------------------------------
// Catch (`ftcommoncatch1.c`, `ftcommoncatch2.c`)
// ---------------------------------------------------------------------------

fn tapped(f: &Fighter) -> N64Buttons {
    f.button_tap()
}

/// The `Catch` script's `SetThrow` descriptor.
fn catch_desc(kind: FighterKind) -> [ThrowHitDesc; 2] {
    use throw_descs as t;
    match base_kind(kind) {
        FighterKind::Fox => *t::FOX_CATCH,
        FighterKind::Donkey => *t::DONKEY_CATCH,
        FighterKind::Samus => *t::SAMUS_CATCH,
        FighterKind::Luigi => *t::LUIGI_CATCH,
        FighterKind::Link => *t::LINK_CATCH,
        FighterKind::Yoshi => *t::YOSHI_CATCH,
        FighterKind::Captain => *t::CAPTAIN_CATCH,
        FighterKind::Kirby => *t::KIRBY_CATCH,
        FighterKind::Pikachu => *t::PIKACHU_CATCH,
        FighterKind::Purin => *t::PURIN_CATCH,
        FighterKind::Ness => *t::NESS_CATCH,
        _ => *t::MARIO_CATCH,
    }
}

/// `ftCommonCatchSetStatus` @ 0x80149BA8.
pub fn set_catch(f: &mut Fighter) {
    let length = catch_length(f.kind);
    status::set_status(f, Status::Catch, 0.0, StatusTiming::frames(length));
    status::play_anim_events(f);
    f.grab.throw_desc = Some(catch_desc(f.kind));
    f.grab.catch_pull_frame_begin = 0.0;
    f.grab.catch_pull_anim_frames = 0.0;
    // `ftParamSetCatchParams(fp, FTCATCHKIND_MASK_COMMON, ...)`.
    f.grab.is_catchstatus = true;
    f.grab.is_shield_catch = false;
    make_grapple_glow(f);
}

/// `efManagerSamusGrappleBeamGlowMakeEffect`, which `ftCommonCatchSetStatus`
/// and `ftCommonThrowSetStatus` make for Samus: the glow on `joints[23]`,
/// made with one `gcPlayAnimAll`. `ftMainSetStatus` stops it on any status
/// change that does not pass `FTSTATUS_PRESERVE_EFFECT`; only Catch to
/// CatchPull does.
fn make_grapple_glow(f: &mut Fighter) {
    f.grab.grapple_glow = (base_kind(f.kind) == FighterKind::Samus).then_some(1);
}

/// The Grapple Beam glow's played animation frames, while it exists: made
/// in Catch (kept into CatchPull) or in a throw.
pub fn grapple_glow_ticks(f: &Fighter) -> Option<u16> {
    f.grab.grapple_glow.filter(|_| {
        matches!(
            f.status.status,
            AnyStatus::Common(Status::Catch | Status::CatchPull | Status::ThrowF | Status::ThrowB)
        )
    })
}

/// The glow's `gcPlayAnimAll` process. Neither `ftCommonCatchSetStatus` nor
/// `ftCommonThrowSetStatus` sets `proc_lagstart = ftParamProcPauseEffect`,
/// so the glow plays through Samus's hitlag: [`Fighter`]'s update calls
/// this in hitlag too.
pub fn tick_grapple_glow(f: &mut Fighter) {
    if grapple_glow_ticks(f).is_some() {
        f.grab.grapple_glow = f.grab.grapple_glow.map(|t| t.saturating_add(1));
    }
}

/// `efManagerSamusGrappleBeamGlowMakeEffect`'s attach joint, `fp->joints[23]`.
pub const GRAPPLE_GLOW_JOINT: u8 = 23;

/// `ftCommonCatchCheckInterruptGuard` @ 0x80149C60: A while shielding.
pub fn check_catch_guard(f: &mut Fighter) -> bool {
    let is_shield_catch = f.guard.is_setoff;
    if tapped(f).contains(N64Buttons::A) && has_catch(f.kind) {
        set_catch(f);
        f.grab.is_shield_catch = is_shield_catch;
        return true;
    }
    false
}

/// `ftCommonCatchCheckInterruptCommon` @ 0x80149CE0: item throw before
/// Z held + A tapped for a catch.
pub fn check_catch_common(f: &mut Fighter) -> bool {
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::decide_set_status(f);
        return true;
    }
    if f.input.buttons.contains(N64Buttons::Z)
        && tapped(f).contains(N64Buttons::A)
        && has_catch(f.kind)
    {
        set_catch(f);
        return true;
    }
    false
}

/// `ftCommonCatchCheckInterruptDashRun` @ 0x80149D80: a held item uses
/// `LightThrowDash` before the catch check.
pub fn check_catch_dash_run(f: &mut Fighter) -> bool {
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowDash);
        return true;
    }
    check_catch_common(f)
}

/// `ftCommonCatchCheckInterruptAttack11` @ 0x80149E24 (ftcommoncatch1.c:
/// 165-183): a held item uses `LightThrowDash` first, as in
/// [`check_catch_dash_run`]; else Z tapped in a jab's first two frames.
pub fn check_catch_attack11(f: &mut Fighter) -> bool {
    if crate::item_throw::check_item_type_throw(f) {
        crate::item_throw::set_item_throw(f, Status::LightThrowDash);
        return true;
    }
    if tapped(f).contains(N64Buttons::Z) && has_catch(f.kind) {
        set_catch(f);
        return true;
    }
    false
}

/// `ftCommonCatchPullProcCatch` @ 0x80149F04: this fighter's `proc_catch`.
fn catch_pull(f: &mut Fighter, held: &Fighter) {
    let length = catch_pull_length(f.kind);
    let begin = f.grab.catch_pull_frame_begin;
    // `FTSTATUS_PRESERVE_SLOPECONTOUR`.
    status::set_any_status_preserve(
        f,
        Status::CatchPull.into(),
        begin,
        StatusTiming::frames(length),
        status::Preserve::SLOPE_CONTOUR,
    );
    f.grab.catch = Some(held.port);
    f.grab.catch_kind = Some(held.kind);
    f.grab.is_catchstatus = false;
    f.grab.is_catch_or_capture = false;
    f.grab.capture_immune_mask = catch_kind::ALL;
    // `fp->proc_slope`, run once the match loop has the map; then the swirl
    // effect and the victim's `ftCommonCapturePulledProcCapture` query the
    // hand.
    f.slope_pending = true;
    mark_held_queries(f);
    // `efManagerCatchSwirlMakeEffect`'s position:
    // `gmCollisionGetFighterPartsWorldPosition` on the hand itself (RE-511).
    if let Some(joint) = itemheavy_joint(f.kind) {
        f.mark_joint_query(joint as u8);
    }
    crate::rumble::make(f, 9, 0);
}

/// The catcher's parts the held fighter's processes query each frame:
/// `ftCommonCapturePulledRotateScale`'s `func_ovl0_800C9A38` on
/// `joint_itemheavy_id` (CapturePulled, CaptureWait, CaptureYoshi and
/// `ftCommonThrownProcPhysics` until the release), or
/// `ftCommonCaptureCaptainUpdatePositions`' query of joint 29 while the
/// Captain's dive holds (RE-509).
pub fn mark_held_queries(f: &Fighter) {
    if f.grab.catch.is_none() {
        return;
    }
    let Some(joint) = itemheavy_joint(f.kind) else {
        return;
    };
    let joint = joint as u8;
    if f.status.status == AnyStatus::Captain(crate::status::CaptainStatus::SpecialHiCatch) {
        f.mark_joint_query(joint);
    } else {
        f.mark_joint_query_parent(joint);
    }
}

/// `ftCommonCatchWaitProcInterrupt` @ 0x80149FCC.
fn catch_wait_interrupt(f: &mut Fighter) {
    if f.grab.throw_wait != 0 {
        f.grab.throw_wait -= 1;
    }
    check_throw(f);
}

/// `ftCommonCatchWaitSetStatus` @ 0x8014A000.
fn set_catch_wait(f: &mut Fighter) {
    status::set_any_status_preserve(
        f,
        Status::CatchWait.into(),
        0.0,
        StatusTiming::unknown(),
        status::Preserve::SLOPE_CONTOUR,
    );
    f.grab.throw_wait = CATCH_THROW_WAIT;
    f.grab.capture_immune_mask = catch_kind::ALL;
    // Link takes his shield in hand; Yoshi's jaw closes (RE-425).
    match f.kind {
        crate::fighter::FighterKind::Link | crate::fighter::FighterKind::PolyLink => {
            f.model_parts.set(21, 0);
            f.model_parts.set(19, crate::modelpart::HIDDEN);
        }
        crate::fighter::FighterKind::Yoshi | crate::fighter::FighterKind::PolyYoshi => {
            f.model_parts.set(7, 1);
        }
        _ => {}
    }
}

/// `ftCommonThrowCheckInterruptCatchWait` @ 0x8014A394.
fn check_throw(f: &mut Fighter) -> bool {
    let taps = tapped(f);
    let x = f.stick.x as i32;
    let prev = f.stick.prev_x as i32;
    let is_throwf =
        f.grab.throw_wait == 0 || taps.contains(N64Buttons::A) || taps.contains(N64Buttons::B);
    if !is_throwf {
        let right = prev < CATCH_THROW_STICK_RANGE_MIN && x >= CATCH_THROW_STICK_RANGE_MIN;
        let left = prev > -CATCH_THROW_STICK_RANGE_MIN && x <= -CATCH_THROW_STICK_RANGE_MIN;
        if !right && !left {
            return false;
        }
    }
    set_throw(f, is_throwf);
    true
}

/// `ftCommonThrowSetStatus` @ 0x8014A1E8. Samus's
/// branch only attaches the Grapple Beam glow effect.
fn set_throw(f: &mut Fighter, is_throwf: bool) {
    let back = !(is_throwf || f.stick.forward(f.facing) >= 0);
    let script = throw_script(f.kind, back);
    if !back && crate::kirby::is_kirby(f.kind) {
        crate::kirby::set_throw_f(f, script.length);
    } else {
        let status = if back { Status::ThrowB } else { Status::ThrowF };
        status::set_status(f, status, 0.0, StatusTiming::frames(script.length));
        // `ftCommonThrowSetStatus` plays the first frame (RE-468).
        status::play_anim_events(f);
    }
    if let Some(desc) = script.desc {
        f.grab.throw_desc = Some(desc);
    }
    f.grab.capture_immune_mask = catch_kind::ALL;
    // `ftCommonThrowSetStatus`: Samus's branch makes a new glow.
    make_grapple_glow(f);
    let held = f.grab.catch_kind.unwrap_or(FighterKind::Mario);
    let (first, then) = thrown_status(f.kind, held, back);
    f.grab.send(GrabEvent::Thrown { first, then });
    // After the thrown status, whose own set clears the flag: the climb
    // cannot top out either fighter (`ftcommonthrow.c:99-106`).
    if !back && crate::kirby::is_kirby(f.kind) {
        f.dead.is_ignore_dead = true;
        f.grab.send(GrabEvent::IgnoreDead(true));
    }
}

/// `ftCommonThrowProcUpdate` @ 0x8014A0C0.
fn update_throw(f: &mut Fighter) {
    let back = f.status.status == Status::ThrowB;
    let script = throw_script(f.kind, back);
    let frame = f.status.anim_frame;
    let crossed = |at: f32| frame >= at && frame - f.status.timing.anim_speed < at;
    if script.flag1.is_some_and(crossed) {
        // `lr` and the facing-relative `vel_ground` negate together
        // (`ftcommonthrow.c:20-22`): the port's world velocity stays.
        f.facing = f.facing.flipped();
    }
    if let Some((at, which)) = script.flag2 {
        if crossed(at) && f.grab.catch.is_some() {
            let lr = if which == 1 {
                -f.facing.sign()
            } else {
                f.facing.sign()
            };
            release_thrown(f, lr);
        }
    }
    if f.status.animation_ended() {
        if is_donkey(f.kind) && !back && f.grab.catch.is_some() {
            f.grab.send(GrabEvent::Shouldered {
                staled: StaledThrow::of(f, SHOULDERED_DAMAGE),
            });
            set_donkey_throwf_wait(f);
            return;
        }
        status::anim_end_set_wait_or_fall(f);
    }
}

/// The release half of a throw's `SetFlag2`: the held fighter takes the
/// throw's knockback and the link is dropped.
pub(crate) fn release_thrown(f: &mut Fighter, lr: f32) {
    // `ftCommonThrowProcUpdate`'s `ftCommonThrownProcPhysics` reads the hand
    // once more before the release (RE-509).
    mark_held_queries(f);
    let desc = f.grab.throw_desc.map(|d| d[0]).unwrap_or(MARIO_CATCH[0]);
    f.grab.send(GrabEvent::Release {
        lr,
        script_id: Some(u8::from(f.status.status == Status::ThrowB)),
        desc,
        shield_catch: f.grab.is_shield_catch,
        staled: StaledThrow::of(f, desc.damage),
    });
    f.grab.catch = None;
    f.grab.catch_kind = None;
    f.grab.capture_immune_mask = catch_kind::NONE;
}

/// `ftCommonCatchCaptureSetStatusRelease` @ 0x80149AC8: the catcher left its
/// floor, so it falls and the held fighter drops.
pub fn release_on_edge(f: &mut Fighter) {
    status::set_fall(f);
    if f.grab.catch.take().is_some() {
        f.grab.catch_kind = None;
        f.grab.send(GrabEvent::LoseGrip);
    }
}

// ---------------------------------------------------------------------------
// Capture (`ftcommoncapturepulled.c`, `ftcommoncapturewait.c`,
// `ftcommoncapture.c`) and thrown (`ftcommonthrown1.c`, `ftcommonthrown2.c`)
// ---------------------------------------------------------------------------

/// Grabbed while grabbing: the fighter this one held is released with
/// `ftCommonThrownSetStatusDamageRelease`.
pub(crate) fn drop_own_catch(f: &mut Fighter) {
    if f.grab.catch.take().is_some() {
        f.grab.catch_kind = None;
        let desc = f.grab.throw_desc.map(|d| d[1]).unwrap_or(MARIO_CATCH[1]);
        f.grab.send(GrabEvent::DamageRelease {
            desc,
            shield_catch: f.grab.is_shield_catch,
            staled: StaledThrow::of(f, desc.damage),
        });
    }
}

/// Whether the fighter's `ftMainProcPhysicsMap` runs in the priority-3
/// `ftMainProcPhysicsMapCapture` pass instead of the priority-4 default:
/// a held fighter after every catcher, or a Falcon Dive catcher whose victim
/// was grounded after its victim (`ftmain.c:1918-1937`, RE-511).
pub fn runs_in_capture_pass(f: &Fighter) -> bool {
    (f.grab.capture.is_some() && !f.grab.is_catch_or_capture)
        || (f.grab.catch.is_some() && f.grab.is_catch_or_capture)
}

/// `ftCommonCapturePulledProcCapture` @ 0x8014A860, run on the grabbed
/// fighter once its catcher's snapshot has been delivered.
fn capture_pulled(f: &mut Fighter, catcher_port: u8, holder: Holder) {
    // `ftParamStopVoiceRunProcDamage`.
    crate::fighter_sound::stop_voice(f);
    crate::item_throw::drop_heavy_item(f);
    drop_own_catch(f);
    f.grab.capture = Some(catcher_port);
    f.grab.holder = Some(holder);
    f.grab.is_catchstatus = false;
    f.grab.is_catch_or_capture = false;
    f.facing = holder.facing.flipped();
    status::set_status(
        f,
        Status::CapturePulled,
        0.0,
        StatusTiming::frames(CAPTURE_PULLED_LENGTH),
    );
    // The capture plays its first frame (RE-468).
    status::play_anim_events(f);
    f.grab.is_goto_pulled_wait = false;
    f.grab.capture_immune_mask = catch_kind::ALL;
    crate::rumble::make(f, 9, 0);
    f.physics.vel_air = Vec3::ZERO;
    f.physics.vel_ground = Vec3::ZERO;
    f.physics.vel_knockback = Vec3::ZERO;
    f.hitstun = 0;
}

/// `dCaptainMainMotion_0x0000` (`llCaptainMainMotionSpecialHiVec2h`):
/// offset from the victim's TopN to Falcon's heavy-item joint, per victim
/// `FTKind`, `(x, y)`; from file 235 of the user's ROM
/// (`TableId::CaptureCaptain`).
pub(crate) static CAPTURE_OFFSETS: ssb_tables::Table<[[i16; 2]; 27]> =
    ssb_tables::Table::new(ssb_tables::TableId::CaptureCaptain);

/// [`CAPTURE_OFFSETS`]' `(x, y)` for `kind`.
fn captain_offset_xy(kind: FighterKind) -> (f32, f32) {
    let [x, y] = CAPTURE_OFFSETS[kind as usize];
    (f32::from(x), f32::from(y))
}

pub(crate) fn captain_offset(kind: FighterKind) -> Vec3 {
    let (x, y) = captain_offset_xy(kind);
    Vec3::new(x, y, 0.0)
}

fn capture_captain(f: &mut Fighter, catcher_port: u8, holder: Holder) {
    // `ftParamStopVoiceRunProcDamage`.
    crate::fighter_sound::stop_voice(f);
    crate::item_throw::drop_heavy_item(f);
    drop_own_catch(f);
    f.grab.capture = Some(catcher_port);
    f.grab.holder = Some(holder);
    f.grab.captain_no_update = f.is_grounded();
    f.grab.is_catch_or_capture = f.is_grounded();
    f.facing = holder.facing.flipped();
    // `mpCommonSetFighterAir`, unconditional (`ftcommoncapturecaptain.c:85`).
    f.set_fighter_air();
    // `ftCommonCaptureCaptainProcCapture`: `FTCOMMON_CAPTURECAPTAIN_FRAME_BEGIN`
    // (4) at `..._ANIM_SPEED` (0), then a play; the N64 holds `anim_frame`
    // 4 through the catch (RE-474).
    status::set_status(
        f,
        Status::CaptureCaptain,
        CAPTURECAPTAIN_FRAME_BEGIN,
        StatusTiming {
            anim_length: None,
            anim_speed: 0.0,
            looping: false,
        },
    );
    status::play_anim_events(f);
    f.grab.capture_immune_mask = catch_kind::ALL;
    physics::stop_all(&mut f.physics);
}

/// `FTCOMMON_CAPTURECAPTAIN_FRAME_BEGIN`.
const CAPTURECAPTAIN_FRAME_BEGIN: f32 = 4.0;

fn update_capture_captain(f: &mut Fighter, holder: Holder) {
    if f.grab.captain_no_update {
        return;
    }
    // `ftCommonCaptureCaptainUpdatePositions` reads the victim's TopN
    // through `gmCollisionGetFighterPartsWorldPosition` before moving it:
    // the query marks TopN, whose display then shows this pre-move matrix
    // (RE-511). The Captain's joint 29 is marked by `mark_held_queries`.
    f.mark_joint_query(0);
    let (x, y) = captain_offset_xy(f.kind);
    let want = holder.anchor - Vec3::new(x * holder.facing.sign(), y, 0.0);
    let delta = want - f.pos;
    let d2 = delta.length_squared();
    if d2 > 180.0 * 180.0 {
        let scale = 180.0 / ssb_engine::math::sqrt(d2);
        f.pos += delta * scale;
    } else {
        f.pos = want;
    }
}

/// `ftCommonCaptureWaitSetStatus` @ 0x8014AA58.
fn set_capture_wait(f: &mut Fighter) {
    status::set_status(f, Status::CaptureWait, 0.0, StatusTiming::unknown());
    hide_in_yoshi(f);
    f.grab.capture_immune_mask = catch_kind::ALL;
}

/// The Yoshi branch of `ftCommonCaptureWaitSetStatus` and
/// `ftCommonThrownSetStatusQueue` / `...Immediate`: Yoshi's victim is in
/// his mouth, unseen and `ftParamSetHitStatusAll(Intangible)`.
fn hide_in_yoshi(f: &mut Fighter) {
    if f.grab
        .holder
        .is_some_and(|h| crate::yoshi::is_yoshi(h.kind))
    {
        f.is_invisible = true;
        crate::hurtbox::set_hit_status_all(f, crate::combat::HitStatus::Intangible);
    }
}

/// `ftCommonThrownSetStatusQueue` / `ftCommonThrownSetStatusImmediate`.
fn set_thrown(f: &mut Fighter, status: Status, queue: Option<Status>) {
    f.situation = Situation::Air;
    f.floor = None;
    f.physics.jumps_used = 1;
    let timing = match thrown_length(f.kind, status) {
        Some(len) => StatusTiming::frames(len),
        None => StatusTiming::unknown(),
    };
    status::set_status(f, status, 0.0, timing);
    // Both setters play the first frame (RE-468).
    status::play_anim_events(f);
    hide_in_yoshi(f);
    f.grab.capture_immune_mask = catch_kind::ALL;
    f.grab.thrown_queue = queue;
}

/// The end of `ftCommonThrownSetStatusImmediate` (ftcommonthrown1.c:101-116):
/// rumble 7 when a Mario or Luigi (any variant) catcher is in `ThrowB`.
/// Donkey Kong's `Shouldered` never meets it.
fn thrown_immediate_rumble(f: &mut Fighter, catcher: FighterKind, status: AnyStatus) {
    if matches!(catcher.character(), FighterKind::Mario | FighterKind::Luigi)
        && status == AnyStatus::Common(Status::ThrowB)
    {
        crate::rumble::make(f, 7, 0);
    }
}

/// `ftCommonThrownProcUpdate` @ 0x8014AAF0: the start statuses advance to the
/// queued one, except while Donkey Kong is still lifting.
fn update_thrown(f: &mut Fighter) {
    if !matches!(
        f.status.status,
        AnyStatus::Common(
            Status::ThrownDonkeyF | Status::ThrownMarioBStart | Status::ThrownFoxFStart
        )
    ) || !f.status.animation_ended()
    {
        return;
    }
    let lifting = f
        .grab
        .holder
        .is_some_and(|h| is_donkey(h.kind) && h.status == Status::ThrowF);
    if !lifting {
        if let Some(next) = f.grab.thrown_queue {
            set_thrown(f, next, None);
            if let Some(h) = f.grab.holder {
                thrown_immediate_rumble(f, h.kind, h.status);
            }
        }
    }
}

/// `ftCommonCaptureTrappedInitBreakoutVars` @ 0x8014E3EC.
pub(crate) fn init_breakout(f: &mut Fighter, wait: i32) {
    f.grab.breakout_wait = wait;
    f.grab.breakout_lr = 0;
    f.grab.breakout_ud = 0;
}

/// `ftCommonCaptureTrappedUpdateBreakoutVars` @ 0x8014E400.
pub(crate) fn update_breakout(f: &mut Fighter) -> bool {
    let taps = tapped(f);
    let mut is_mash = false;
    if taps.contains(N64Buttons::A) || taps.contains(N64Buttons::B) || taps.contains(N64Buttons::Z)
    {
        is_mash = true;
        f.grab.breakout_wait -= 1;
    }
    let (lr, ud) = (f.grab.breakout_lr, f.grab.breakout_ud);
    let (x, y) = (f.stick.x as i32, f.stick.y as i32);
    if x < -CAPTURE_MASH_STICK_RANGE_MIN {
        f.grab.breakout_lr = -1;
    }
    if x > CAPTURE_MASH_STICK_RANGE_MIN {
        f.grab.breakout_lr = 1;
    }
    if y < -CAPTURE_MASH_STICK_RANGE_MIN {
        f.grab.breakout_ud = -1;
    }
    if y > CAPTURE_MASH_STICK_RANGE_MIN {
        f.grab.breakout_ud = 1;
    }
    if f.grab.breakout_lr != lr || f.grab.breakout_ud != ud {
        is_mash = true;
        f.grab.breakout_wait -= 1;
    }
    is_mash
}

/// The literal damage `ftCommonCaptureShoulderedSetStatus` stales.
const SHOULDERED_DAMAGE: i32 = 8;

/// `ftCommonCaptureShoulderedSetStatus` @ 0x8014E558 (US breakout base 14).
/// Donkey Kong's forward throw deals 8, staled, on the lift. Returns the
/// damage dealt.
fn set_shouldered(f: &mut Fighter, staled: StaledThrow) -> i32 {
    set_thrown(f, Status::Shouldered, None);
    init_breakout(f, (f32::from(f.damage) * 0.08 + 14.0) as i32);
    // `ftParamGetBestHitStatusAll(fighter_gobj) != nGMHitStatusNormal`,
    // read after the thrown status reset the body's hit status.
    let damage = if crate::hazard::best_hit_status_all(f) == crate::combat::HitStatus::Normal {
        staled.damage
    } else {
        0
    };
    if damage != 0 {
        // `ftCommonDamageUpdateDamageColAnim(.., ftParamGetCommonKnockback(..), 0)`:
        // a normal-element hit is `DamageCommon` at any knockback, so only
        // the tampered-save random draw (RE-460) is kept.
        let kb = crate::attack::random_knockback(0.0);
        crate::colanim::update_damage_colanim(f, kb, crate::combat::Element::Normal);
        crate::combat::update_damage(f, damage);
    }
    crate::rumble::make(f, 7, 0);
    damage
}

/// `ftCommonCaptureShoulderedProcInterrupt` @ 0x8014E4D4.
fn update_shouldered(f: &mut Fighter) {
    update_breakout(f);
    if f.grab.breakout_wait <= 0 {
        f.grab.send(GrabEvent::BreakoutKnockback);
        apply_capture_knockback(f);
    }
}

/// `ftCommonCaptureApplyCaptureKnockback` @ 0x8014E2A8: the escaping
/// fighter's own knockback, pushed away from its catcher.
fn apply_capture_knockback(f: &mut Fighter) {
    let Some(holder) = f.grab.holder else {
        return;
    };
    apply_capture_knockback_with(f, holder, *CAPTURE_KNOCKBACK_CAPTURE);
}

/// [`apply_capture_knockback`] with the capture's own descriptor.
pub(crate) fn apply_capture_knockback_with(
    f: &mut Fighter,
    holder: Holder,
    desc: (i32, i32, i32, i32),
) {
    lose_grip(f);
    if !f.is_grounded() {
        f.physics.jumps_used = 1;
        f.pos.z = 0.0;
        f.physics.vel_air.z = 0.0;
    }
    let (angle, kbs, kbw, kbb) = desc;
    let knockback = attack::knockback(
        f.damage,
        0,
        0,
        kbw,
        kbs,
        kbb,
        f.attributes.weight,
        holder.handicap,
        f.handicap,
    );
    let lr = if f.pos.x < holder.pos.x { 1.0 } else { -1.0 };
    // `damage_player_num` 0 (ftcommoncapture.c:30, :61).
    f.damage_player_num = None;
    attack::init_damage_vars(f, None, 0, knockback, angle, lr, false);
    clear_damage_stats(f);
}

/// `ftCommonCaptureApplyCatchKnockback` @ 0x8014E1D0: the catcher's recoil
/// when the held fighter escapes.
fn apply_catch_knockback(f: &mut Fighter, capture_handicap: u8) {
    apply_catch_knockback_with(f, capture_handicap, *CAPTURE_KNOCKBACK_CATCH);
}

fn apply_catch_knockback_with(f: &mut Fighter, capture_handicap: u8, desc: (i32, i32, i32, i32)) {
    let (angle, kbs, kbw, kbb) = desc;
    let knockback = attack::knockback(
        f.damage,
        0,
        0,
        kbw,
        kbs,
        kbb,
        f.attributes.weight,
        capture_handicap,
        f.handicap,
    );
    let lr = f.facing.sign();
    // `damage_player_num` 0 (ftcommoncapture.c:30, :61).
    f.damage_player_num = None;
    attack::init_damage_vars(f, None, 0, knockback, angle, lr, false);
    clear_damage_stats(f);
}

/// Drops the link on the held side (`ftCommonThrownReleaseFighterLoseGrip`
/// plus `capture_gobj = NULL`), leaving the fighter airborne where it is.
///
/// The source writes no hit status here: every caller sets a status next,
/// whose `ftMainSetStatus` restores `Normal` and clears `is_invisible`
/// (`ftmain.c:4428`, `:4462`); the throw releases set `Normal` first
/// ([`release_with`]).
pub(crate) fn lose_grip(f: &mut Fighter) {
    f.grab.capture = None;
    f.grab.holder = None;
    f.grab.thrown_queue = None;
    f.grab.capture_immune_mask = catch_kind::NONE;
    f.grab.captain_no_update = false;
    f.is_invisible = false;
    if f.is_grounded() && f.floor.is_none() {
        f.become_airborne();
    }
}

/// `ftCommonThrownReleaseThrownUpdateStats` @ 0x8014AFD0 and
/// `ftCommonThrownSetStatusDamageRelease` @ 0x8014B330. Returns the damage
/// dealt, for the catcher's stale queue.
fn release_with(
    f: &mut Fighter,
    desc: ThrowHitDesc,
    lr: Option<f32>,
    shield_catch: bool,
    staled: StaledThrow,
    thrown: Option<(crate::thrown::ThrowOwner, u8)>,
) -> i32 {
    let Some(holder) = f.grab.holder else {
        return 0;
    };
    let catcher = f.grab.capture;
    // `knockback_resist`, read first (`ftcommonthrown2.c:127`, `:212`).
    let resist = knockback_resist(f);
    // `if (this_fp->hitstatus != nGMHitStatusNormal)`: a Yoshi's victim
    // (`ftcommonthrown2.c:133`, `:216`).
    if f.hitstatus != crate::combat::HitStatus::Normal {
        crate::hurtbox::set_hit_status_all(f, crate::combat::HitStatus::Normal);
    }
    // The TopN `joint 4` hangs from, before `ftCommonThrownProcPhysics`.
    let sampled = f.joint_transforms[0].zip(f.joint_transforms[4]);
    let mut topn = sampled.map(|(top, _)| top);
    if lr.is_some() {
        // `ftCommonThrownProcPhysics(catch_gobj)` runs just before release.
        if f.status.status != Status::CaptureCaptain {
            f.pos = held_attachment(f, holder);
            if let Some(hand) = holder.anchor_transform {
                topn = Some(JointTransform {
                    axes: held_collision_axes(hand).map(|a| a * f.attributes.size),
                    origin: f.pos,
                });
            }
        }
    }
    // `ftCommonThrownReleaseFighterLoseGrip`: a thrown fighter drops to its
    // `joints[4]` less 300, the joint posed as it last was under the TopN
    // just placed, and sweeps the map from its catcher (RE-472).
    if is_thrown(f.status.status) {
        // `gmCollisionGetFighterPartsWorldPosition(joints[4])` (RE-511):
        // the part's locals point by point, then TopN's, cached if a query
        // already built it this frame.
        f.mark_joint_query(4);
        if let Some(local) = f.grab.thrown_part4 {
            let top = f
                .topn_query_local
                .get()
                .unwrap_or_else(|| crate::slope_contour::topn_local(f));
            f.pos = crate::slope_contour::world_position(&top, local);
            f.pos.y -= 300.0;
        } else if let (Some((old_top, joint)), Some(top)) = (sampled, topn) {
            f.pos = reposed_joint(old_top, joint.origin, top);
            f.pos.y -= 300.0;
        }
        f.grab.release_sweep = Some((holder.pos, holder.coll));
    }
    lose_grip(f);
    if lr.is_some() || !f.is_grounded() {
        // `mpCommonSetFighterAir`, unconditional after a throw
        // (`ftCommonThrownReleaseThrownUpdateStats`), in the air otherwise
        // (`ftCommonThrownSetStatusDamageRelease`): it also zeroes TopN's
        // depth, which the hand's placement above may have left non-zero
        // (RE-511), and spends the first jump.
        f.set_fighter_air();
    }
    let knockback = attack::knockback(
        f.damage,
        desc.damage,
        desc.damage,
        desc.kb_weight,
        desc.kb_scale,
        desc.kb_base,
        f.attributes.weight,
        holder.handicap,
        f.handicap,
    );
    let knockback = resisted(knockback, resist);
    let is_throw = lr.is_some();
    let lr = lr.unwrap_or(if f.pos.x < holder.pos.x { 1.0 } else { -1.0 });
    let mut damage = staled.damage;
    if shield_catch {
        damage = (damage as f32 * 0.5 + 0.999) as i32;
    }
    // `ftParamGetBestHitStatusAll(fighter_gobj) != nGMHitStatusNormal`
    // (`ftcommonthrown2.c:158`, `:240`), read after the reset above.
    if crate::hazard::best_hit_status_all(f) != crate::combat::HitStatus::Normal {
        damage = 0;
    }
    f.thrown.pending = thrown;
    // `damage_player_num`: `capture_fp->player_num` (ftcommonthrown2.c:165,
    // :248).
    f.damage_player_num = catcher;
    // `is_force_damage_sfx`: TRUE for `ftCommonThrownReleaseThrownUpdateStats`,
    // FALSE for `ftCommonThrownSetStatusDamageRelease`.
    attack::init_damage_vars_sfx(
        f,
        desc.status.map(AnyStatus::Common),
        damage,
        knockback,
        desc.angle,
        lr,
        attack::DAMAGE_INDEX_N,
        if is_throw {
            desc.element
        } else {
            crate::combat::Element::Normal
        },
        true,
        is_throw,
    );
    // The source updates percent after the damage status and its events,
    // only for a non-zero damage (ftcommonthrown2.c:168, :251).
    if damage != 0 {
        crate::combat::update_damage(f, damage);
    }
    damage
}

// ---------------------------------------------------------------------------
// Donkey Kong's cargo (`ftdonkeythrowf*.c`)
// ---------------------------------------------------------------------------

fn set_donkey(f: &mut Fighter, status: DonkeyStatus, frame: f32, timing: StatusTiming) {
    status::set_any_status(f, AnyStatus::Donkey(status), frame, timing);
}

/// [`set_donkey`] with `FTSTATUS_PRESERVE_FASTFALL`.
fn set_donkey_keep_fastfall(f: &mut Fighter, status: DonkeyStatus, timing: StatusTiming) {
    status::set_any_status_preserve(
        f,
        AnyStatus::Donkey(status),
        0.0,
        timing,
        status::Preserve::FASTFALL,
    );
}

/// `ftDonkeyThrowFWaitSetStatus` @ 0x8014D49C.
pub fn set_donkey_throwf_wait(f: &mut Fighter) {
    set_donkey(f, DonkeyStatus::ThrowFWait, 0.0, StatusTiming::unknown());
}

fn walk_status(stick_x: i8) -> DonkeyStatus {
    match status::walk_status_for(stick_x) {
        Status::WalkSlow => DonkeyStatus::ThrowFWalkSlow,
        Status::WalkMiddle => DonkeyStatus::ThrowFWalkMiddle,
        _ => DonkeyStatus::ThrowFWalkFast,
    }
}

fn walk_length(kind: FighterKind, status: AnyStatus) -> f32 {
    let lengths = throw_walk_lengths(kind);
    match status {
        AnyStatus::Donkey(DonkeyStatus::ThrowFWalkSlow) => lengths[0],
        AnyStatus::Donkey(DonkeyStatus::ThrowFWalkMiddle) => lengths[1],
        _ => lengths[2],
    }
}

/// `ftDonkeyThrowFWalkSetStatusParam` @ 0x8014D68C, which plays the
/// first frame (RE-474).
fn set_donkey_throwf_walk(f: &mut Fighter, frame: f32) {
    set_donkey(f, walk_status(f.stick.x), frame, StatusTiming::unknown());
    status::play_anim_events(f);
}

/// `ftDonkeyThrowFFSetStatus` @ 0x8014DF14.
fn set_donkey_throwff(f: &mut Fighter, is_turn: bool) {
    // The aerial throw keeps `is_fastfall` (`FTSTATUS_PRESERVE_FASTFALL`);
    // the grounded one passes `FTSTATUS_PRESERVE_NONE`.
    let timing = StatusTiming::frames(DONKEY_THROWFF_LENGTH);
    if f.is_grounded() {
        set_donkey(f, DonkeyStatus::ThrowFF, 0.0, timing);
    } else {
        set_donkey_keep_fastfall(f, DonkeyStatus::ThrowAirFF, timing);
    }
    // The setter plays the first frame before the turn (RE-474).
    status::play_anim_events(f);
    f.grab.throw_desc = Some(*throw_descs::DONKEY_THROW_FF);
    f.grab.capture_immune_mask = catch_kind::ALL;
    f.grab.throwff_turn_tics = 0;
    if is_turn {
        f.facing = f.facing.flipped();
        f.grab.throwff_turn_tics = THROWFF_TURN_FRAMES;
    }
}

/// `ftDonkeyThrowFFCheckInterruptThrowFCommon` @ 0x8014DFA8.
fn check_donkey_throwff(f: &mut Fighter) -> bool {
    let taps = tapped(f);
    if !(taps.contains(N64Buttons::A) || taps.contains(N64Buttons::B)) {
        return false;
    }
    let x = f.stick.x as i32;
    let is_turn = x.abs() >= THROWFF_TURN_STICK_RANGE_MIN
        && f.stick.forward(f.facing) < 0
        && !f.is_grounded();
    set_donkey_throwff(f, is_turn);
    true
}

/// `ftDonkeyThrowFKneeBendCheckInterruptThrowFCommon` @ 0x8014D9B8.
fn check_donkey_kneebend(f: &mut Fighter) -> bool {
    let input = status::jump_input_type(f, status::KNEEBEND_STICK_MIN);
    if input == JumpInput::None {
        return false;
    }
    // Speed 0: the N64 holds `anim_frame` 0 through the jumpsquat (RE-474).
    set_donkey(f, DonkeyStatus::ThrowFKneeBend, 0.0, StatusTiming::held());
    f.status.throwf_anim_frame = 0.0;
    f.status.jump_force = f.stick.y;
    f.status.jump_input = input;
    f.status.is_shorthop = false;
    true
}

/// `ftDonkeyThrowFFallCheckInterruptPass` @ 0x8014DC08.
fn check_donkey_pass(f: &mut Fighter) -> bool {
    let passable = f.floor.is_some_and(|s| s.passable());
    if f.stick.y as i32 <= status::PASS_STICK_MIN
        && f.stick.tap_y < status::PASS_BUFFER_TICS_MAX
        && passable
    {
        // `ftDonkeyThrowFFallSetStatusPass`: `ftCommonPassSetStatusParam`
        // starts the clip at frame 1.
        let line = f.floor.map(|s| s.line);
        f.set_fighter_air();
        set_donkey(f, DonkeyStatus::ThrowFFall, 1.0, StatusTiming::unknown());
        f.ignore_line = line;
        physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
        f.physics.vel_air.y = 0.0;
        f.stick.tap_y = status::STICKBUFFER_MAX;
        return true;
    }
    false
}

/// `ftDonkeyThrowFTurnCheckInterruptThrowFCommon` @ 0x8014D810.
fn check_donkey_turn(f: &mut Fighter) -> bool {
    if f.stick.forward(f.facing) <= status::TURN_STICK_MIN {
        f.motion_script.flags[1] = 0;
        set_donkey(
            f,
            DonkeyStatus::ThrowFTurn,
            0.0,
            StatusTiming::frames(DONKEY_THROWF_TURN_LENGTH),
        );
        // `ftDonkeyThrowFTurnSetStatus` plays the first frame (RE-474).
        status::play_anim_events(f);
        return true;
    }
    false
}

/// `ftDonkeyThrowFFallSetStatus` @ 0x8014DA98.
fn set_donkey_throwf_fall(f: &mut Fighter) {
    f.become_airborne();
    // Speed 0: `anim_frame` holds at 0 (RE-474).
    set_donkey_keep_fastfall(f, DonkeyStatus::ThrowFFall, StatusTiming::held());
    physics::clamp_air_vel_x(&mut f.physics, f.attributes.air_speed_max_x);
}

/// `ftDonkeyThrowFJumpSetStatus` @ 0x8014DAF8.
fn set_donkey_throwf_jump(f: &mut Fighter) {
    f.become_airborne();
    // Speed 0, no play: the N64 holds `anim_frame` 0 through the rise
    // (RE-474).
    set_donkey(f, DonkeyStatus::ThrowFFall, 0.0, StatusTiming::held());
    let (vel_x, vel_y) = match f.status.jump_input {
        JumpInput::Button => status::jump_force_button(f.input.stick_x, f.status.is_shorthop),
        _ => (f.input.stick_x as f32, f.status.jump_force as f32),
    };
    // `jump_force` is read after `ftMainSetStatus`, which does not clear it.
    let attr = f.attributes;
    f.physics.vel_air.y = vel_y * attr.jump_height_mul + attr.jump_height_base;
    f.physics.vel_air.x = vel_x * attr.jump_vel_x;
    f.stick.tap_y = status::STICKBUFFER_MAX;
}

/// `ftDonkeyThrowFLandingSetStatus` @ 0x8014DCA4.
fn set_donkey_throwf_landing(f: &mut Fighter) {
    set_donkey(f, DonkeyStatus::ThrowFLanding, 0.0, StatusTiming::held());
    // `landing_anim_frame = 0.0F`, which shares its word with `jump_force`.
    f.status.throwf_anim_frame = 0.0;
    f.status.jump_force = 0;
}

/// The cargo Wait/Walk interrupt head: heavy-item throw (no items), cargo
/// throw, jump, platform drop.
fn cargo_common_interrupt(f: &mut Fighter) -> bool {
    crate::item_throw::check_heavy_throw(f)
        || check_donkey_throwff(f)
        || check_donkey_kneebend(f)
        || check_donkey_pass(f)
}

/// `ftDonkeyThrowFDamageSetStatus` @ 0x8014E0E0: hit while carrying but
/// resisted, so Donkey Kong staggers and keeps his hold. The forced status
/// makes `ftCommonDamageInitDamageVars` treat it as a tumble-level hit, so he
/// is always launched airborne.
///
/// The hit's knockback, already resisted once by `ftMainProcUpdateInteract`,
/// loses `knockback_resist` again (floored at 0); the hit's damage, element,
/// direction and `damage_player_num` pass through, so an element hit plays
/// its colour (`ftdonkeythrowfdamage.c:32-42`). The percent was already
/// added (`ftmain.c:3878`). With a fighter still held, the held fighter is
/// then placed at the hand of the new pose and its parts updated
/// (`ftdonkeythrowfdamage.c:44-51`): the settle pass does that once this
/// status stands at its first frame ([`place_thrown`]).
pub fn set_donkey_throwf_damage(f: &mut Fighter) {
    let resist = knockback_resist(f);
    f.hits.damage_knockback -= resist;
    if f.hits.damage_knockback <= 0.0 {
        f.hits.damage_knockback = 0.0;
    }
    attack::init_damage_vars_full(
        f,
        Some(AnyStatus::Donkey(DonkeyStatus::ThrowFDamage)),
        f.hits.damage_queue,
        f.hits.damage_knockback,
        f.hits.damage_angle,
        f.hits.damage_lr,
        f.hits.damage_index,
        f.hits.damage_element,
        true,
    );
    // `if (this_fp->catch_gobj != NULL)` (ftdonkeythrowfdamage.c:44).
    if f.grab.catch.is_some() {
        f.grab.is_place_held = true;
    }
}

/// The tail of `ftDonkeyThrowFDamageSetStatus` (`ftdonkeythrowfdamage.c:44-51`)
/// for a catcher whose [`GrabState::is_place_held`] is set: the held fighter
/// takes the catcher's snapshot (its hand sampled from the `ThrowFDamage`
/// pose `ftMainSetStatus` parsed), then `ftCommonThrownProcPhysics` places
/// it there; its parts are resampled next ([`GrabState::is_parts_pending`]).
/// Returns whether `held` was moved.
pub fn place_thrown(catcher: &mut Fighter, held: &mut Fighter) -> bool {
    if !core::mem::take(&mut catcher.grab.is_place_held)
        || catcher.grab.catch != Some(held.port)
        || held.grab.capture != Some(catcher.port)
    {
        return false;
    }
    held.grab.holder = Some(holder_of(catcher));
    thrown_proc_physics(held);
    held.grab.is_parts_pending = true;
    true
}

/// `ftCommonThrownProcPhysics` @ 0x8014AB64: TopN at the catcher's hand
/// (`ftCommonCapturePulledRotateScale`, all three coordinates); the rotation
/// is taken from the hand when the joints are sampled ([`rotates_topn`]).
pub fn thrown_proc_physics(f: &mut Fighter) {
    if !is_thrown(f.status.status) {
        return;
    }
    let Some(holder) = f.grab.holder else { return };
    f.pos = held_attachment(f, holder);
}

/// Whether a hit on a fighter holding someone is absorbed by Donkey Kong's
/// cargo stance (`ftCommonDamageCheckCatchResist`'s cargo branch): only
/// hits below tumble strength.
pub fn cargo_resists(f: &Fighter, knockback: f32) -> bool {
    is_donkey(f.kind)
        && is_cargo(f.status.status)
        && attack::damage_level(attack::hitstun_frames(knockback)) < 3
}

/// A catcher hit hard enough to drop its hold: the held fighter takes the
/// descriptor's `[1]` knockback (`ftCommonDamageSetDamageStatus`'s last
/// branch).
pub fn release_on_hit(f: &mut Fighter) {
    if f.grab.catch.take().is_some() {
        f.grab.catch_kind = None;
        f.grab.capture_immune_mask = catch_kind::NONE;
        let desc = f.grab.throw_desc.map(|d| d[1]).unwrap_or(MARIO_CATCH[1]);
        f.grab.send(GrabEvent::DamageRelease {
            desc,
            shield_catch: f.grab.is_shield_catch,
            staled: StaledThrow::of(f, desc.damage),
        });
    }
}

/// `ftCommonThrownUpdateDamageStats` (ftcommonthrown2.c:187-197): the held
/// fighter takes its catcher's staled `throw_desc[1]` damage, which stales
/// the catcher's move. No `ftParamUpdate1PGameDamageStats`: unlike the two
/// release paths (:166, :249) it leaves the held fighter's 1P hit owner,
/// object, count and defend bonus alone.
pub fn thrown_update_damage_stats(held: &mut Fighter, catcher: &mut Fighter) {
    let desc = catcher
        .grab
        .throw_desc
        .map(|d| d[1])
        .unwrap_or(MARIO_CATCH[1]);
    let staled = StaledThrow::of(catcher, desc.damage);
    crate::combat::update_damage(held, staled.damage);
    held.record_combo_damage(Some(catcher.port), staled.damage);
    if catcher.port != held.port {
        catcher.stale.push(staled.attack_id, staled.motion_count);
    }
}

/// `ftCommonThrownDecideFighterLoseGrip(catcher, held)`: both links drop at
/// once. Each fighter then takes its own damage status.
pub fn lose_grip_pair(catcher: &mut Fighter, held: &mut Fighter) {
    catcher.grab.catch = None;
    catcher.grab.catch_kind = None;
    catcher.grab.capture_immune_mask = catch_kind::NONE;
    lose_grip(held);
}

/// The held side of `ftCommonDamageUpdateMain`'s capture branch when the hit
/// breaks the hold: `ftCommonThrownDecideFighterLoseGrip(catcher, held)`
/// drops both links, and the catcher is told to take
/// `ftCommonThrownSetStatusNoDamageRelease`.
pub fn release_on_capture_hit(f: &mut Fighter) {
    if f.grab.capture.is_some() {
        f.grab.send(GrabEvent::CaptureHitRelease);
        lose_grip(f);
    }
}

/// The held side of `ftCommonDamageUpdateMain`'s capture branch when the hold
/// survives: the catcher takes the hit's hitlag.
pub fn send_catcher_hitlag(f: &mut Fighter, damage_lag: i32) {
    if f.grab.capture.is_some() {
        f.grab.send(GrabEvent::CatcherHitlag(damage_lag));
    }
}

/// The larger of `knockback_resist_status` and `knockback_resist_passive`,
/// as every throw release reads it (`ftcommonthrown2.c:127`, `:212`, `:269`).
fn knockback_resist(f: &Fighter) -> f32 {
    f.knockback_resist.max(f.knockback_resist_passive)
}

/// `knockback_final = knockback_calc - knockback_resist`, `0` when
/// `knockback_calc <= knockback_resist`.
fn resisted(knockback: f32, resist: f32) -> f32 {
    if knockback <= resist {
        0.0
    } else {
        knockback - resist
    }
}

/// `dFTCommonThrownNoDamageKnockback`, an `FTThrowHitDesc`: `{ status_id,
/// damage, angle, kbs, kbw, kbb, element }` with `-1` for no forced status.
static NO_DAMAGE_KNOCKBACK: ssb_tables::Decoded<ThrowHitDesc> = ssb_tables::Decoded::new(|| {
    let d = *crate::d_arrays::FT_COMMON_THROWN_NO_DAMAGE_KNOCKBACK;
    desc(None, d[1], d[2], d[3], d[4], d[5])
});

/// `ftCommonThrownSetStatusNoDamageRelease` @ 0x8014B5B4, on the catcher.
/// The attack handicap is the source's literal `9`, and the fighter keeps
/// its facing (`lr = fp->lr`).
fn set_no_damage_release(f: &mut Fighter) {
    let resist = knockback_resist(f);
    f.pos.z = 0.0;
    let d = *NO_DAMAGE_KNOCKBACK;
    let knockback = attack::knockback(
        f.damage,
        d.damage,
        d.damage,
        d.kb_weight,
        d.kb_scale,
        d.kb_base,
        f.attributes.weight,
        crate::stale::HANDICAP_DEFAULT,
        f.handicap,
    );
    let knockback = resisted(knockback, resist);
    let lr = f.facing.sign();
    // `is_force_damage_sfx = TRUE`; `damage_player_num` 0
    // (ftcommonthrown2.c:285).
    f.add_damage(0);
    f.damage_player_num = None;
    attack::init_damage_vars_sfx(
        f,
        None,
        0,
        knockback,
        d.angle,
        lr,
        attack::DAMAGE_INDEX_N,
        crate::combat::Element::Normal,
        false,
        true,
    );
    clear_damage_stats(f);
}

/// `ftCommonThrownDecideDeadResult` @ 0x8014AF2C, the KO'd side.
pub fn release_on_dead(f: &mut Fighter) {
    if f.grab.catch.take().is_some() || f.grab.capture.take().is_some() {
        f.grab.send(GrabEvent::Dead);
    }
    f.grab.catch_kind = None;
    f.grab.holder = None;
    f.grab.thrown_queue = None;
    f.grab.capture_immune_mask = catch_kind::NONE;
    f.grab.is_catchstatus = false;
}

// ---------------------------------------------------------------------------
// Status machine hooks
// ---------------------------------------------------------------------------

/// Runs `proc_update`/`proc_interrupt` for the grab statuses. Returns `false`
/// when the current status is not one of them.
pub fn update(f: &mut Fighter) -> bool {
    tick_grapple_glow(f);
    match f.status.status {
        // `ftCommonCatchProcUpdate`. Only Samus's and Link's scripts set
        // flag2.
        AnyStatus::Common(Status::Catch) => {
            if f.grab.catch_pull_frame_begin > 0.0 {
                f.grab.catch_pull_frame_begin -= f.grab.catch_pull_anim_frames;
                if f.grab.catch_pull_frame_begin <= 0.0 {
                    f.grab.catch_pull_frame_begin = 0.0;
                }
            }
            let frame = f.status.anim_frame;
            if let Some((at, flag1, flag2)) = catch_pull_flags(f.kind) {
                if frame >= at && frame - f.status.timing.anim_speed < at {
                    f.grab.catch_pull_frame_begin = flag2;
                    f.grab.catch_pull_anim_frames = flag2 / flag1;
                }
            }
            if f.status.animation_ended() {
                f.grab.is_catchstatus = false;
                status::anim_end_set_wait(f);
            }
        }
        // `ftCommonCatchPullProcUpdate` @ 0x80149EC0.
        AnyStatus::Common(Status::CatchPull) => {
            if f.status.animation_ended() {
                set_catch_wait(f);
                f.grab.send(GrabEvent::GotoPulledWait);
                // `proc_interrupt` is read after `proc_update`: CatchWait's
                // runs on the frame it starts (RE-468: How to Play's throw
                // came a frame late).
                catch_wait_interrupt(f);
            }
        }
        AnyStatus::Common(Status::CatchWait) => catch_wait_interrupt(f),
        AnyStatus::Common(Status::ThrowF | Status::ThrowB) => update_throw(f),
        // `ftCommonCapturePulledProcPhysics` switches to `CaptureWait`
        // ([`tick_held`]).
        AnyStatus::Common(
            Status::CapturePulled
            | Status::CaptureWait
            | Status::CaptureYoshi
            | Status::CaptureCaptain,
        ) => {}
        AnyStatus::Common(Status::CaptureKirby | Status::CaptureWaitKirby) => {
            crate::capture_kirby::update_captured(f)
        }
        AnyStatus::Common(Status::Shouldered) => update_shouldered(f),
        s if is_thrown(s) => update_thrown(f),
        AnyStatus::Donkey(DonkeyStatus::ThrowFWait) => {
            if !(cargo_common_interrupt(f) || check_donkey_turn(f))
                && f.stick.forward(f.facing) >= 8
            {
                set_donkey_throwf_walk(f, 0.0);
            }
        }
        // `ftDonkeyThrowFWalkProcInterrupt` @ 0x8014D590.
        AnyStatus::Donkey(
            DonkeyStatus::ThrowFWalkSlow
            | DonkeyStatus::ThrowFWalkMiddle
            | DonkeyStatus::ThrowFWalkFast,
        ) => {
            if cargo_common_interrupt(f) {
                return true;
            }
            if f.stick.forward(f.facing) < 0 || (f.stick.x as i32).abs() < 8 {
                set_donkey_throwf_wait(f);
                return true;
            }
            let next = AnyStatus::Donkey(walk_status(f.stick.x.saturating_abs()));
            if next != f.status.status {
                let frame = (walk_length(f.kind, next)
                    * (f.status.anim_frame / walk_length(f.kind, f.status.status)))
                    as i32;
                set_donkey_throwf_walk(f, frame as f32);
            }
        }
        // `ftDonkeyThrowFTurnProcUpdate` / `...ProcInterrupt`.
        AnyStatus::Donkey(DonkeyStatus::ThrowFTurn) => {
            // The script sets flag 1 on the setter's own play, so the turn
            // lands on the next `proc_update`. `lr` and the facing-relative
            // `vel_ground` negate together (`ftdonkeythrowfturn.c:24-31`):
            // the world velocity stays.
            if f.motion_script.flags[1] != 0 {
                f.motion_script.flags[1] = 0;
                f.facing = f.facing.flipped();
            }
            if f.status.animation_ended() {
                set_donkey_throwf_wait(f);
            } else if !(crate::item_throw::check_heavy_throw(f) || check_donkey_throwff(f)) {
                check_donkey_kneebend(f);
            }
        }
        // `ftDonkeyThrowFKneeBendProcUpdate` / `...ProcInterrupt`. The
        // status plays at speed 0; `kneebend_anim_frame` counts instead.
        AnyStatus::Donkey(DonkeyStatus::ThrowFKneeBend) => {
            f.status.throwf_anim_frame += 1.0;
            let frame = f.status.throwf_anim_frame;
            if f.status.jump_input == JumpInput::Button
                && frame <= status::KNEEBEND_SHORTHOP_FRAMES
                && f.stick.jump_released
            {
                f.status.is_shorthop = true;
            }
            if f.attributes.kneebend_anim_length <= frame {
                set_donkey_throwf_jump(f);
            } else if !(crate::item_throw::check_heavy_throw(f) || check_donkey_throwff(f))
                && f.status.jump_force < f.stick.y
            {
                f.status.jump_force = f.stick.y;
            }
        }
        AnyStatus::Donkey(DonkeyStatus::ThrowFFall) => {
            if !crate::item_throw::check_heavy_throw(f) {
                check_donkey_throwff(f);
            }
        }
        // `ftDonkeyThrowFLandingProcUpdate` @ 0x8014DC50 tests
        // `landing_anim_frame <= 4.0F` after incrementing it, which is true on
        // the first update: the cargo landing lasts one frame.
        AnyStatus::Donkey(DonkeyStatus::ThrowFLanding) => {
            f.status.throwf_anim_frame += 1.0;
            if f.status.throwf_anim_frame <= 4.0 {
                set_donkey_throwf_wait(f);
            }
        }
        // `ftDonkeyThrowFDamageProcUpdate` @ 0x8014E050.
        AnyStatus::Donkey(DonkeyStatus::ThrowFDamage) => {
            if f.hitstun == 0 {
                if f.is_grounded() {
                    set_donkey_throwf_wait(f);
                } else {
                    f.public_knockback = f.reaction.public_knockback;
                    set_donkey_throwf_fall(f);
                }
            }
        }
        // `ftDonkeyThrowFFProcUpdate` @ 0x8014DD00.
        AnyStatus::Donkey(DonkeyStatus::ThrowFF | DonkeyStatus::ThrowAirFF) => {
            if f.grab.throwff_turn_tics > 0 {
                f.grab.throwff_turn_tics -= 1;
            }
            let frame = f.status.anim_frame;
            if frame >= DONKEY_THROWFF_RELEASE_FRAME
                && frame - f.status.timing.anim_speed < DONKEY_THROWFF_RELEASE_FRAME
                && f.grab.catch.is_some()
            {
                release_thrown(f, -f.facing.sign());
            }
            if f.status.animation_ended() {
                status::anim_end_set_wait_or_fall(f);
            }
        }
        _ => return false,
    }
    true
}

/// `ftCommonCapturePulledRotateScale`: place the held fighter's TopN so its
/// first child lands exactly on the catcher's heavy-item joint. The source
/// scales the negative child translation by the held fighter's own TopN
/// scale (`attr->size`) and transforms it through that joint's matrix as
/// `func_ovl0_800C9A38` builds it: the joint's world origin with its scale
/// removed from the axes, so the catcher's own `attr->size` does not scale
/// the offset again (RE-472: Luigi caught at x 374.95, not 381.15).
///
/// `holder.anchor_transform` is that matrix (the runtime builds it with
/// [`crate::slope_contour::unscaled_world`]); `gmCollisionGetWorldPosition`
/// applies it in the original's statement order (RE-511).
fn held_attachment(f: &Fighter, holder: Holder) -> Vec3 {
    match (holder.anchor_transform, f.grab.held_child_offset) {
        (Some(joint), Some(child)) => {
            let p = held_child_point(child, f.attributes.size);
            crate::slope_contour::world_position(&joint_mtx(joint), p)
        }
        _ => holder.anchor,
    }
}

/// A joint transform as the collision `Mtx44f` rows it was built from.
fn joint_mtx(joint: JointTransform) -> crate::slope_contour::PartMtx {
    let row = |v: Vec3| [v.x, v.y, v.z];
    [
        row(joint.axes[0]),
        row(joint.axes[1]),
        row(joint.axes[2]),
        row(joint.origin),
    ]
}

/// `func_ovl2_800EDA0C`, as `ftCommonCapturePulledProcPhysics` applies it:
/// the held fighter's root rotation is the catcher's heavy-item joint with
/// its scale removed. That root DObj is also `joints[TopN]`, so this rotation
/// replaces the `lr * 90°` yaw `ftMainSetStatus` wrote; the held fighter's
/// own facing adds nothing to its drawn orientation (RE-371). Each row is
/// multiplied by `1.0F / sqrtf(...)` of its own length.
pub fn held_root_axes(joint: JointTransform) -> [Vec3; 3] {
    joint.axes.map(|axis| {
        let s = crate::slope_contour::inverse_row_scale([axis.x, axis.y, axis.z]);
        Vec3::new(axis.x * s, axis.y * s, axis.z * s)
    })
}

/// The TopN rotation `ftCommonCapturePulledRotateScale` writes for a held
/// fighter, as the collision matrices rebuild it: `func_ovl2_800EDA0C`'s
/// Euler angles from the catcher's unscaled heavy-item joint (the
/// `syUtilsArcTan2`/`syUtilsArcSin` approximations), then
/// `gmCollisionTransformMatrixAll`'s `lbCommonSin` rotation. Unit axes.
pub fn held_collision_axes(joint: JointTransform) -> [Vec3; 3] {
    let [rx, ry, rz] = held_root_rotate(joint);
    let (sx, cx) = ssb_engine::math::lb_sin_cos(rx);
    let (sy, cy) = ssb_engine::math::lb_sin_cos(ry);
    let (sz, cz) = ssb_engine::math::lb_sin_cos(rz);
    [
        Vec3::new(cz * cy, sz * cy, -sy),
        Vec3::new(cz * sy * sx - sz * cx, sz * sy * sx + cz * cx, cy * sx),
        Vec3::new(cz * sy * cx + sz * sx, sz * sy * cx - cz * sx, cy * cx),
    ]
}

/// `func_ovl2_800EDA0C`'s Euler angles of the catcher's unscaled
/// heavy-item joint: the `rotate` `ftCommonCapturePulledRotateScale` writes
/// to a held fighter's TopN, which its display (kind `0x4B`) and collision
/// matrices are built from.
pub fn held_root_rotate(joint: JointTransform) -> [f32; 3] {
    use ssb_engine::math::{sy_arc_sin, sy_arc_tan2};
    let d = held_root_axes(joint);
    let (rx, ry, rz) = if d[0].z == -1.0 || d[0].z == 1.0 {
        if d[0].z == -1.0 {
            (
                sy_arc_tan2(d[1].x, d[1].y),
                core::f32::consts::FRAC_PI_2,
                0.0,
            )
        } else {
            (
                sy_arc_tan2(-d[1].x, d[1].y),
                -core::f32::consts::FRAC_PI_2,
                0.0,
            )
        }
    } else {
        (
            sy_arc_tan2(d[1].z, d[2].z),
            sy_arc_sin(-d[0].z),
            sy_arc_tan2(d[0].y, d[0].x),
        )
    };
    [rx, ry, rz]
}

/// Whether the status's `proc_physics` writes TopN's rotation from the
/// catcher's hand (`ftCommonCapturePulledRotateScale`): the pulled and
/// waiting captures, Yoshi's and the thrown statuses.
pub fn rotates_topn(status: AnyStatus) -> bool {
    matches!(
        status,
        AnyStatus::Common(Status::CapturePulled | Status::CaptureWait | Status::CaptureYoshi)
    ) || is_thrown(status)
}

/// `world` (a joint posed under `old`) carried to the TopN `new`: the same
/// TopN-space point through the new transform. The axes are orthogonal.
fn reposed_joint(old: JointTransform, world: Vec3, new: JointTransform) -> Vec3 {
    let d = world - old.origin;
    let local = old.axes.map(|a| {
        let n = a.dot(a);
        if n == 0.0 {
            0.0
        } else {
            d.dot(a) / n
        }
    });
    new.origin + new.axes[0] * local[0] + new.axes[1] * local[1] + new.axes[2] * local[2]
}

/// `this_pos = -child->translate * TopN->scale`, component by component.
/// TopN's scale is uniform (`ftManagerMakeFighter` writes `attr->size` to
/// all three axes).
fn held_child_point(child: Vec3, size: f32) -> Vec3 {
    Vec3::new(-child.x * size, -child.y * size, -child.z * size)
}

/// Refreshes the held X/Z location after the animation runtime advances its
/// child pose. `CapturePulled` and `CaptureWait` keep Y under floor collision;
/// thrown and shouldered statuses take all three attachment coordinates.
pub fn refresh_held_attachment(f: &mut Fighter) {
    if !is_held(f.status.status) {
        return;
    }
    let Some(holder) = f.grab.holder else { return };
    if f.status.status == Status::CaptureCaptain {
        update_capture_captain(f, holder);
        return;
    }
    if crate::capture_kirby::is_captured(f.status.status) {
        return;
    }
    let point = held_attachment(f, holder);
    f.pos.x = point.x;
    f.pos.z = point.z;
    if !matches!(
        f.status.status,
        AnyStatus::Common(Status::CapturePulled | Status::CaptureWait | Status::CaptureYoshi)
    ) {
        f.pos.y = point.y;
    }
}

/// Physics for a held fighter: `ftCommonCapturePulledProcPhysics` or
/// `ftCommonThrownProcPhysics`, then the matching map callback against the
/// catcher's floor line. Returns `false` when the fighter is not held.
pub fn tick_held<I, F>(f: &mut Fighter, floors: F) -> bool
where
    F: Fn() -> I,
    I: IntoIterator<Item = (u16, Segment)>,
{
    let Some(map) = held_physics(f) else {
        return false;
    };
    held_map(f, map, floors);
    true
}

/// The `proc_map` a held fighter's [`held_physics`] leaves for
/// `ftMainProcPhysicsMap` to run after the dead check.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HeldMap {
    /// No map step (`CaptureYoshi`, `CaptureCaptain`, a lost link).
    None,
    /// `CaptureKirby`'s `mpCommonUpdateFighterProjectFloor`.
    KirbyProjectFloor,
    /// `ftCommonCapturePulledProcMap` / `ftCommonCaptureWaitProcMap` on the
    /// catcher's floor line.
    Pulled(Holder),
    /// `ftCommonCaptureWaitKirbyProcMap`: at Kirby's side.
    KirbyWait(Holder),
    /// `ftCommonThrownProcMap`.
    Thrown,
}

/// The `proc_physics` half of [`tick_held`]: the placement at the catcher's
/// hand and the status switch. `None` when the fighter is not held.
pub fn held_physics(f: &mut Fighter) -> Option<HeldMap> {
    if !is_held(f.status.status) {
        return None;
    }
    let Some(holder) = f.grab.holder else {
        // The link is gone without a release event; do not leave the
        // fighter pinned.
        lose_grip(f);
        status::set_fall(f);
        return Some(HeldMap::None);
    };
    f.physics.vel_air = Vec3::ZERO;
    f.physics.vel_ground = Vec3::ZERO;
    if f.status.status == Status::CaptureYoshi {
        let attachment = held_attachment(f, holder);
        crate::capture_yoshi::update_held(f, attachment);
        return Some(HeldMap::None);
    }
    if f.status.status == Status::CaptureCaptain {
        update_capture_captain(f, holder);
        return Some(HeldMap::None);
    }
    if crate::capture_kirby::is_captured(f.status.status) {
        crate::capture_kirby::update_held(f, holder);
        return Some(held_map_of(f.status.status, holder));
    }
    let pulled = matches!(
        f.status.status,
        AnyStatus::Common(Status::CapturePulled | Status::CaptureWait)
    );
    let attachment = held_attachment(f, holder);
    f.pos.x = attachment.x;
    f.pos.z = attachment.z;
    if !pulled {
        f.pos.y = attachment.y;
    }
    // `ftCommonCapturePulledProcPhysics`'s status switch, after the
    // placement: the catcher's `ftCommonCatchPullProcUpdate` raised the flag
    // in this frame's update pass, so a catcher later in the link switches
    // its victim the same frame (RE-511). The map pass then runs
    // `CaptureWait`'s `proc_map`.
    if f.status.status == Status::CapturePulled && f.grab.is_goto_pulled_wait {
        set_capture_wait(f);
    }
    Some(held_map_of(f.status.status, holder))
}

/// The `proc_map` of the held status `status`, which `ftMainProcPhysicsMap`
/// runs after the dead check, in hitlag too.
fn held_map_of(status: AnyStatus, holder: Holder) -> HeldMap {
    match status {
        AnyStatus::Common(Status::CapturePulled | Status::CaptureWait) => HeldMap::Pulled(holder),
        AnyStatus::Common(Status::CaptureKirby) => HeldMap::KirbyProjectFloor,
        AnyStatus::Common(Status::CaptureWaitKirby) => HeldMap::KirbyWait(holder),
        // `mpCommonUpdateFighterProjectFloor` only finds the shadow's floor.
        AnyStatus::Common(Status::CaptureYoshi | Status::CaptureCaptain) => HeldMap::None,
        _ => HeldMap::Thrown,
    }
}

/// `ftMainProcPhysicsMap` in hitlag (`ftmain.c:1829`) for a held fighter:
/// no `proc_physics`, so no placement at the catcher's hand, but the
/// status's own `proc_map`. `None` when the fighter is not held.
pub fn held_lag_map(f: &Fighter) -> Option<HeldMap> {
    if !is_held(f.status.status) {
        return None;
    }
    // A lost link is let go by the next [`held_physics`].
    Some(
        f.grab
            .holder
            .map_or(HeldMap::None, |h| held_map_of(f.status.status, h)),
    )
}

/// The `proc_map` half of [`tick_held`].
pub fn held_map<I, F>(f: &mut Fighter, map: HeldMap, floors: F)
where
    F: Fn() -> I,
    I: IntoIterator<Item = (u16, Segment)>,
{
    let holder = match map {
        HeldMap::None => return,
        // `CaptureKirby`'s `proc_map`, `mpCommonUpdateFighterProjectFloor`.
        HeldMap::KirbyProjectFloor => {
            crate::capture_kirby::project_floor(f, floors());
            return;
        }
        HeldMap::KirbyWait(holder) => {
            crate::capture_kirby::place_wait(f, holder);
            return;
        }
        HeldMap::Thrown => {
            // `ftCommonThrownProcMap`: the fighter stays airborne; the floor
            // lookup only feeds the shadow.
            f.situation = Situation::Air;
            f.floor = None;
            return;
        }
        HeldMap::Pulled(holder) => holder,
    };
    // `ftCommonCapturePulledProcMap` / `ftCommonCaptureWaitProcMap`.
    // A holder with no floor (`floor_line_id == -1`): the common-floor probe
    // fails, so the edge branch's `ga = Air`, `jumps_used = 1`.
    let Some(line) = holder.floor_line else {
        f.situation = Situation::Air;
        f.floor = None;
        f.physics.jumps_used = 1;
        return;
    };
    let on_line = || floors().into_iter().filter(move |(l, _)| *l == line);
    match collision::floor_height(on_line(), f.pos.x) {
        Some(below) => {
            let dist = below.y - f.pos.y;
            if f.status.status == Status::CaptureWait || dist >= 0.0 {
                f.pos.y += dist;
                f.situation = Situation::Ground;
                f.floor = Some(crate::ground::Standing {
                    line: below.line,
                    flags: below.flags,
                    normal: below.normal,
                });
                f.physics.jumps_used = 0;
            } else {
                f.pos.y += dist * 0.5;
                f.situation = Situation::Air;
                f.floor = None;
                f.physics.jumps_used = 1;
            }
        }
        None => {
            let edge_x = if holder.facing == Facing::Right {
                f32::MAX
            } else {
                f32::MIN
            };
            if let Some(edge) = collision::line_edge(on_line(), edge_x) {
                f.pos.y = if f.status.status == Status::CaptureWait {
                    edge.y
                } else {
                    f.pos.y + (edge.y - f.pos.y) * 0.5
                };
            }
            f.situation = Situation::Air;
            f.floor = None;
            f.physics.jumps_used = 1;
        }
    }
}

/// Whether a catcher in a holding status just lost its floor. Called from the
/// grounded tick when the walk off an edge left no floor.
pub fn on_ground_lost(f: &mut Fighter) -> bool {
    if crate::item_throw::is_donkey_throw(f.status.status) {
        f.become_airborne();
        return true;
    }
    match f.status.status {
        // `ftCommonCatchProcMap`: `mpCommonCheckFighterOnEdge == FALSE`.
        AnyStatus::Common(
            Status::Catch | Status::CatchPull | Status::CatchWait | Status::ThrowF | Status::ThrowB,
        ) => {
            f.become_airborne();
            release_on_edge(f);
            true
        }
        // `mpCommonUpdateFighterKinetics` (`ftdonkeystatus.h` status 243):
        // only `ga` turns to air; the stagger keeps its status.
        AnyStatus::Donkey(DonkeyStatus::ThrowFDamage) => {
            f.become_airborne();
            true
        }
        // `ftDonkeyThrowFCommonProcMap` → `ftDonkeyThrowFFallSetStatus`.
        s if is_cargo(s) => {
            set_donkey_throwf_fall(f);
            true
        }
        // `ftDonkeyThrowFFProcMap` → `ftDonkeyThrowFFSwitchStatusAir`.
        AnyStatus::Donkey(DonkeyStatus::ThrowFF) => {
            f.become_airborne();
            let (frame, timing) = (f.status.anim_frame, f.status.timing);
            set_donkey(f, DonkeyStatus::ThrowAirFF, frame, timing);
            f.grab.capture_immune_mask = catch_kind::ALL;
            true
        }
        _ => false,
    }
}

/// Landing for the cargo air statuses. Returns whether it handled it.
pub fn on_landing(f: &mut Fighter, floor_y: f32) -> bool {
    if crate::item_throw::is_donkey_throw(f.status.status) {
        f.land(floor_y);
        return true;
    }
    match f.status.status {
        // `ftDonkeyThrowFFallProcMap` @ 0x8014DA30.
        AnyStatus::Donkey(DonkeyStatus::ThrowFFall) => {
            let skip = f.physics.vel_air.y > THROWFFALL_SKIPLANDING_VEL_Y_MAX;
            f.land(floor_y);
            if skip {
                set_donkey_throwf_wait(f);
            } else {
                set_donkey_throwf_landing(f);
            }
            true
        }
        // `ftDonkeyThrowAirFFProcMap` → `ftDonkeyThrowAirFFSwitchStatusGround`.
        AnyStatus::Donkey(DonkeyStatus::ThrowAirFF) => {
            f.land(floor_y);
            let (frame, timing) = (f.status.anim_frame, f.status.timing);
            set_donkey(f, DonkeyStatus::ThrowFF, frame, timing);
            f.grab.throwff_turn_tics = 0;
            f.grab.capture_immune_mask = catch_kind::ALL;
            true
        }
        AnyStatus::Donkey(DonkeyStatus::ThrowFDamage) => {
            f.land(floor_y);
            true
        }
        _ => false,
    }
}

/// The grounded physics status a cargo status borrows: the walks use the
/// common walk physics, everything else plain friction.
pub fn ground_physics_status(status: AnyStatus) -> Option<Status> {
    match status {
        AnyStatus::Donkey(DonkeyStatus::ThrowFWalkSlow) => Some(Status::WalkSlow),
        AnyStatus::Donkey(DonkeyStatus::ThrowFWalkMiddle) => Some(Status::WalkMiddle),
        AnyStatus::Donkey(DonkeyStatus::ThrowFWalkFast) => Some(Status::WalkFast),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Two-fighter phases
// ---------------------------------------------------------------------------

pub(crate) fn holder_of(f: &Fighter) -> Holder {
    Holder {
        stat: f.stats.attack,
        kind: f.kind,
        pos: f.pos,
        facing: f.facing,
        status: f.status.status,
        anchor: f.grab.anchor.unwrap_or(f.pos),
        anchor_transform: f.grab.anchor_transform,
        floor_line: f.floor.map(|s| s.line),
        coll: f.coll,
        percent: f.damage,
        handicap: f.handicap,
        kirby_dist: f.kirby.inhale_dist,
        attack_id: f.motion.attack_id,
        motion_count: f.motion.count,
        stale: f.stale,
    }
}

/// Delivers `from`'s queued events to `to` and refreshes the held side's
/// snapshot of its catcher. Call after each fighter's tick and after the
/// hit phase.
pub fn exchange(from: &mut Fighter, to: &mut Fighter) {
    if to.grab.capture == Some(from.port) {
        to.grab.holder = Some(holder_of(from));
    }
    // Mostly empty: taking it copied the whole outbox per pair and pass
    // (RE-580).
    if from.grab.outbox.iter().any(Option::is_some) {
        let events = core::mem::take(&mut from.grab.outbox);
        for event in events.into_iter().flatten() {
            deliver(event, from, to);
        }
    }
    if to.grab.capture == Some(from.port) {
        to.grab.holder = Some(holder_of(from));
    }
    for f in [from, to] {
        if let Some(port) = f.grab.catch.or(f.grab.capture) {
            f.grab.partner = Some(port);
        }
    }
}

/// The port `f`'s queued events are for: the fighter it holds, the one
/// holding it, or the one it was last linked to (`catch_gobj` and
/// `capture_gobj`, which the original writes through directly). `None`
/// when `f` has never been linked.
pub fn partner(f: &Fighter) -> Option<u8> {
    f.grab.catch.or(f.grab.capture).or(f.grab.partner)
}

/// `ftParamUpdateStaleQueue(capture_fp->player, this_fp->player, ...)`,
/// which the throw paths call only when damage was dealt.
fn record_throw(catcher: &mut Fighter, held: &mut Fighter, staled: StaledThrow, damage: i32) {
    if damage != 0 && catcher.port != held.port {
        held.record_combo_damage(Some(catcher.port), damage);
        catcher.stale.push(staled.attack_id, staled.motion_count);
    }
}

/// `ftKirbySpecialNApplyCaptureDamage`'s writes to the victim, in order:
/// `ftCommonDamageUpdateDamageColAnim(victim, knockback, 0)`, then
/// `ftParamUpdateDamage(victim, damage)` with the already staled damage. A
/// normal-element hit is `DamageCommon` at any knockback, so of
/// `ftParamGetCommonKnockback` only the tampered-save random draw (RE-460)
/// is kept.
pub(crate) fn apply_capture_damage(to: &mut Fighter, damage: i32) {
    let kb = crate::attack::random_knockback(0.0);
    crate::colanim::update_damage_colanim(to, kb, crate::combat::Element::Normal);
    crate::combat::update_damage(to, damage);
}

fn clear_damage_stats(f: &mut Fighter) {
    crate::spgame::live::hit(
        f,
        crate::combat::DamageBy::World,
        crate::spgame::live::AttackStat::default(),
        crate::spgame::bonus::DamageObject::Other,
    );
}

fn record_release(catcher: &Fighter, held: &mut Fighter, stat: crate::spgame::live::AttackStat) {
    crate::spgame::live::hit(
        held,
        crate::combat::DamageBy::Player(catcher.port),
        stat,
        crate::spgame::bonus::DamageObject::Other,
    );
}

fn deliver(event: GrabEvent, from: &mut Fighter, to: &mut Fighter) {
    match event {
        GrabEvent::Capture => capture_pulled(to, from.port, holder_of(from)),
        GrabEvent::GotoPulledWait => to.grab.is_goto_pulled_wait = true,
        GrabEvent::Thrown { first, then } => match first {
            Some(first) => set_thrown(to, first, Some(then)),
            None => {
                set_thrown(to, then, None);
                thrown_immediate_rumble(to, from.kind, from.status.status);
            }
        },
        GrabEvent::Shouldered { staled } => {
            let damage = set_shouldered(to, staled);
            record_throw(from, to, staled, damage);
        }
        GrabEvent::Release {
            lr,
            script_id,
            desc,
            shield_catch,
            staled,
        } => {
            to.grab.holder = Some(holder_of(from));
            to.damage_player = Some(from.port);
            let thrown = script_id.map(|id| (crate::thrown::ThrowOwner::of(from), id));
            let damage = release_with(to, desc, Some(lr), shield_catch, staled, thrown);
            record_release(from, to, staled.stat);
            record_throw(from, to, staled, damage);
            // ftcommonthrown2.c:174-181 (the damage release has none).
            if damage != 0 {
                crate::rumble::on_damage(to, damage);
                crate::rumble::on_attack(from, damage);
            }
        }
        GrabEvent::DamageRelease {
            desc,
            shield_catch,
            staled,
        } => {
            to.damage_player = Some(from.port);
            let damage = release_with(to, desc, None, shield_catch, staled, None);
            record_release(from, to, staled.stat);
            record_throw(from, to, staled, damage);
        }
        GrabEvent::CaptureHitRelease => {
            if to.grab.catch.take().is_some() {
                to.grab.catch_kind = None;
                to.grab.capture_immune_mask = catch_kind::NONE;
                set_no_damage_release(to);
            }
        }
        GrabEvent::LoseGrip => {
            lose_grip(to);
            if to.is_grounded() {
                status::set_wait(to);
            } else {
                status::set_fall(to);
            }
        }
        GrabEvent::BreakoutKnockback => {
            if to.grab.catch.take().is_some() {
                to.grab.catch_kind = None;
                to.grab.capture_immune_mask = catch_kind::NONE;
                apply_catch_knockback(to, from.handicap);
            }
        }
        GrabEvent::Dead => {
            to.grab.catch = None;
            to.grab.catch_kind = None;
            lose_grip(to);
            status::set_wait_or_fall(to);
        }
        GrabEvent::CaptureYoshi => crate::capture_yoshi::capture(to, from.port, holder_of(from)),
        GrabEvent::IgnoreDead(on) => to.dead.is_ignore_dead = on,
        GrabEvent::CaptureCaptain => capture_captain(to, from.port, holder_of(from)),
        GrabEvent::YoshiEggStage(stage) => to.egg.stage = stage,
        GrabEvent::CaptureKirby => crate::capture_kirby::capture(to, from.port, holder_of(from)),
        GrabEvent::KirbyEat { is_kirby } => crate::capture_kirby::on_eaten(to, is_kirby),
        GrabEvent::KirbyDamage { staled } => {
            apply_capture_damage(to, staled.damage);
            record_throw(from, to, staled, staled.damage);
        }
        GrabEvent::StaleQueue {
            attack_id,
            motion_count,
        } => {
            if to.port != from.port {
                to.stale.push(attack_id, motion_count);
            }
        }
        GrabEvent::KirbyStar { copy, vel } => {
            crate::capture_kirby::set_star(to, copy, vel, crate::thrown::ThrowOwner::of(from));
            record_release(from, to, from.stats.attack);
        }
        GrabEvent::KirbyWiggle { up, down, push_x } => {
            crate::kirby::on_wiggle(to, up, down, push_x)
        }
        GrabEvent::KirbyBreakout => {
            if to.grab.catch.take().is_some() {
                to.grab.catch_kind = None;
                to.grab.capture_immune_mask = catch_kind::NONE;
                apply_catch_knockback_with(
                    to,
                    from.handicap,
                    *crate::capture_kirby::KNOCKBACK_CATCH,
                );
            }
        }
        GrabEvent::CatcherHitlag(damage_lag) => {
            to.hitlag = crate::combat::hitlag_frames(damage_lag, to.status.status, 1.0);
            to.clear_taps();
        }
    }
}

/// `ftMainSearchFighterCatch` + `ftMainProcSearchCatch` for one catcher
/// against one other fighter. On a catch, the catcher enters `CatchPull`
/// here and the grabbed fighter's `CapturePulled` is queued for
/// [`exchange`]. Yoshi's Egg Lay searches with its own box and
/// `proc_catch`/`proc_capture` pair.
///
/// The original runs the victim's `proc_capture` here too, so the fighters
/// searching after this one in the frame find it captured. The capture
/// itself waits for [`exchange`], which hands over the hand `proc_catch`
/// posed (RE-511); what those later searches read of it is set now: its
/// `ftMainSetStatus` cleared `is_catchstatus`, and every capture status
/// sets `capture_immune_mask` to `ALL`. So a victim does not grab on the
/// frame it is grabbed, and two catchers never share one.
pub fn search_catch(
    catcher: &mut Fighter,
    other: &mut Fighter,
    rules: crate::team::TeamRules,
) -> bool {
    if !catch_touches(catcher, other, rules) {
        return false;
    }
    other.grab.is_catchstatus = false;
    other.grab.capture_immune_mask = catch_kind::ALL;
    let other = &*other;
    let inhale = crate::kirby::inhale_searching(catcher);
    let egg_lay = crate::yoshi::egg_lay_searching(catcher);
    let copy_egg_lay = crate::kirby_copy::egg_lay_searching(catcher);
    let dive = crate::captain::dive_searching(catcher);
    if inhale {
        crate::kirby::inhale_catch(catcher, other);
        catcher.grab.send(GrabEvent::CaptureKirby);
    } else if dive {
        crate::captain::dive_catch(catcher, other);
    } else if egg_lay {
        crate::yoshi::catch(catcher, other);
        catcher.grab.send(GrabEvent::CaptureYoshi);
    } else if copy_egg_lay {
        crate::kirby_copy::egg_lay_catch(catcher, other);
        catcher.grab.send(GrabEvent::CaptureYoshi);
    } else {
        catch_pull(catcher, other);
        catcher.grab.send(GrabEvent::Capture);
    }
    true
}

/// `ftMainSearchFighterCatch` over every other fighter, in link order: the
/// port of the one whose catchable hurtboxes the catch box touches nearest
/// in x (`ftMainUpdateCatchStatFighter`'s `search_gobj_dist`; the first
/// one wins a tie). [`search_catch`] then catches it, as
/// `ftMainProcSearchCatch` calls `proc_catch` for `search_gobj` alone.
pub fn nearest_catch<'a>(
    catcher: &Fighter,
    others: impl IntoIterator<Item = &'a Fighter>,
    rules: crate::team::TeamRules,
) -> Option<u8> {
    // The nearest distance starts at infinity rather than in an `Option`:
    // LLVM compared an empty `Option`'s uninitialised distance ahead of
    // its `None` test, and a NaN there traps on the PSP (RE-475, as RE-469's
    // speculated divisions did).
    let mut near = (f32::INFINITY, None);
    for other in others {
        if other.port == catcher.port || !catch_touches(catcher, other, rules) {
            continue;
        }
        let dist = (other.pos.x - catcher.pos.x).abs();
        if near.1.is_none() || dist < near.0 {
            near = (dist, Some(other.port));
        }
    }
    near.1
}

/// Whether `catcher`'s catch box finds `other` this frame
/// (`ftMainSearchFighterCatch`'s tests for one fighter).
fn catch_touches(catcher: &Fighter, other: &Fighter, rules: crate::team::TeamRules) -> bool {
    // `ftMainSearchFighterCatch` skips a ghost and Master Hand.
    if !catcher.grab.is_catchstatus
        || other.dead.is_ghost
        || other.kind == crate::fighter::FighterKind::Boss
    {
        return false;
    }
    // Team attack off: nobody grabs a teammate.
    if rules.spares(catcher.team, other.team) {
        return false;
    }
    let egg_lay = crate::yoshi::egg_lay_searching(catcher);
    let copy_egg_lay = crate::kirby_copy::egg_lay_searching(catcher);
    let dive = crate::captain::dive_searching(catcher);
    let inhale = crate::kirby::inhale_searching(catcher);
    if !egg_lay
        && !copy_egg_lay
        && !dive
        && !inhale
        && (catcher.status.status != Status::Catch
            || !catch_coll_frames(catcher.kind).contains(&catcher.status.clock))
    {
        return false;
    }
    // Any non-normal body-wide hit status (special, star, status) blocks it.
    // `other_fp->capture_immune_mask & this_fp->catch_mask`, the mask
    // `ftParamSetCatchParams` gave the catch status.
    let catch_mask = if inhale {
        catch_kind::KIRBY_SPECIAL_N
    } else if egg_lay || copy_egg_lay {
        catch_kind::YOSHI_SPECIAL_N
    } else if dive {
        catch_kind::CAPTAIN_SPECIAL_HI
    } else {
        catch_kind::COMMON
    };
    // No stock test: a fighter on its last life (stocks 0, every 1P enemy)
    // is catchable; one out of stocks is a ghost (`ftCommonSleepSetStatus`).
    if other.grab.capture_immune_mask & catch_mask != 0 || !crate::combat::is_body_normal(other) {
        return false;
    }
    let (colls, mut n) = catch_colls(catcher.kind, catcher.status.status);
    // Falcon Dive clears its second box one frame after making both.
    if dive && catcher.status.clock >= 14.0 {
        n = n.min(1);
    }
    // `(other_fp->ga == nMPKineticsAir) && !is_hit_air ||
    // (other_fp->ga == nMPKineticsGround) && !is_hit_ground` skips the box
    // (ftmain.c:3732): Falcon Dive's second box is ground-only.
    let airborne = !other.is_grounded();
    // Catch boxes only find the target's grabbable hurtboxes.
    let hit = colls[..n].iter().any(|&(hitbox, joint, (air, ground))| {
        (if airborne { air } else { ground })
            && crate::hurtbox::catch_touches(
                other,
                catcher.joint_query(joint, hitbox.offset),
                hitbox.radius,
            )
    });
    hit
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fighter::FighterKind;
    use crate::team::TeamRules;

    /// `ftCommonCapture{Pulled,Kirby,Yoshi,Captain}ProcCapture` call
    /// `ftSetupDropItem` for a heavy held item only (`ftcommoncapturepulled.c:114`,
    /// `...kirby.c:91`, `...yoshi.c:90`, `...captain.c:60`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn every_capture_drops_a_heavy_item_and_keeps_a_light_one() {
        type Setter = fn(&mut Fighter, u8, Holder);
        let setters: [(Setter, FighterKind, &str); 4] = [
            (capture_pulled, FighterKind::Mario, "pulled"),
            (crate::capture_kirby::capture, FighterKind::Kirby, "kirby"),
            (crate::capture_yoshi::capture, FighterKind::Yoshi, "yoshi"),
            (capture_captain, FighterKind::Captain, "captain"),
        ];
        for (set, catcher_kind, name) in setters {
            for weight in [
                crate::item::ItemWeight::Heavy,
                crate::item::ItemWeight::Light,
            ] {
                let catcher = Fighter::new(catcher_kind, 0, 4);
                let mut victim = Fighter::new(FighterKind::Mario, 1, 4);
                victim.items.held = Some(crate::item::HeldItem {
                    slot: 0,
                    kind: crate::item::ItemKind::Target,
                    ty: crate::item::ItemType::Throw,
                    weight,
                });
                set(&mut victim, catcher.port, holder_of(&catcher));
                let heavy = weight == crate::item::ItemWeight::Heavy;
                assert_eq!(victim.items.held.is_none(), heavy, "{name} {weight:?}");
            }
        }
    }

    fn holding_light(port: u8) -> Fighter {
        let mut f = Fighter::new(FighterKind::Mario, port, 4);
        f.items.held = Some(crate::item::HeldItem {
            slot: 0,
            kind: crate::item::ItemKind::Target,
            ty: crate::item::ItemType::Throw,
            weight: crate::item::ItemWeight::Light,
        });
        f
    }

    /// A seed whose first `rand(60)` lies in `lo..hi`, and that draw.
    fn seed_with_first_draw(lo: i32, hi: i32) -> (i32, i32) {
        (1..)
            .map(|s| {
                crate::rng::set_seed(s);
                (s, crate::rng::rand_int_range(60))
            })
            .find(|&(_, r)| (lo..hi).contains(&r))
            .unwrap()
    }

    /// `ftCommonThrownUpdateDamageStats` adds the throw damage through
    /// `ftParamUpdateDamage`, whose light-item drop roll (ftparam.c:1539-1553)
    /// runs only while the held fighter's own hit is unprocessed
    /// (`damage_knockback != 0`) and not hitlag-paused. It draws `rand(60)`
    /// only then.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn thrown_damage_rolls_the_light_item_of_a_same_frame_hit_fighter() {
        let mut catcher = Fighter::new(FighterKind::Mario, 0, 4);
        let desc = catcher
            .grab
            .throw_desc
            .map(|d| d[1])
            .unwrap_or(MARIO_CATCH[1]);
        let damage = StaledThrow::of(&catcher, desc.damage).damage;
        assert!(damage > 1, "{damage}");
        let (seed, first) = seed_with_first_draw(0, damage);

        let mut hit = holding_light(1);
        hit.hits.damage_knockback = 40.0;
        crate::rng::set_seed(seed);
        thrown_update_damage_stats(&mut hit, &mut catcher);
        assert!(hit.items.held.is_none(), "kept through a {damage} roll");

        // Rolled, not dropped: a draw at or above the damage.
        let (seed_hi, _) = seed_with_first_draw(damage, 60);
        let mut spared = holding_light(1);
        spared.hits.damage_knockback = 40.0;
        crate::rng::set_seed(seed_hi);
        thrown_update_damage_stats(&mut spared, &mut catcher);
        assert!(spared.items.held.is_some());

        // No unprocessed hit, or a hitlag-paused one under the stack + 30:
        // no roll, no draw.
        let mut unhit = holding_light(1);
        let mut paused = holding_light(1);
        paused.hits.damage_knockback = 40.0;
        paused.hitlag = 3;
        paused.is_knockback_paused = true;
        paused.damage_knockback_stack = 20.0;
        for f in [&mut unhit, &mut paused] {
            crate::rng::set_seed(seed);
            thrown_update_damage_stats(f, &mut catcher);
            assert!(f.items.held.is_some());
            assert_eq!(crate::rng::rand_int_range(60), first, "drew");
        }
    }

    /// Both sides of a hold hit in one frame, the catcher launched
    /// (`ftCommonDamageUpdateMain`, ftcommondamage.c:729-733): the held
    /// fighter takes the throw damage while its own hit is unprocessed, so
    /// its light item gets the throw-damage roll before its own.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_hold_hit_on_both_sides_rolls_the_held_item_on_the_throw_damage() {
        let mut catcher = grounded(FighterKind::Mario, 0, 0.0);
        let mut held = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut catcher, &mut held);
        to_catch_wait(&mut catcher, &mut held);
        held.items.held = holding_light(1).items.held;
        let desc = catcher
            .grab
            .throw_desc
            .map(|d| d[1])
            .unwrap_or(MARIO_CATCH[1]);
        let damage = StaledThrow::of(&catcher, desc.damage).damage;
        let at = held.pos;
        assert!(crate::combat::direct_hit(
            &mut catcher,
            light_hit(),
            at,
            1.0,
            9,
            crate::combat::DamageBy::World,
        ));
        let small = attack::Hitbox {
            damage: 2,
            ..light_hit()
        };
        assert!(crate::combat::direct_hit(
            &mut held,
            small,
            catcher.pos,
            -1.0,
            9,
            crate::combat::DamageBy::World,
        ));
        let queue = held.hits.damage_queue;
        assert!(attack::capture_keep_hold(queue), "{queue}");
        // A first draw the held fighter's own roll (`queue > rand`) spares
        // and the throw damage's does not.
        let (seed, _) = seed_with_first_draw(queue, damage);
        crate::rng::set_seed(seed);
        crate::combat::finish_frame(&mut [&mut catcher, &mut held]);
        assert!(held.grab.capture.is_none());
        assert!(
            held.items.held.is_none(),
            "kept: queue {queue}, throw {damage}"
        );
    }

    /// A seed whose first two `rand(60)` draws fall in `first` and `second`.
    fn seed_with_draws(first: core::ops::Range<i32>, second: core::ops::Range<i32>) -> i32 {
        (1..)
            .find(|&s| {
                crate::rng::set_seed(s);
                let a = crate::rng::rand_int_range(60);
                let b = crate::rng::rand_int_range(60);
                first.contains(&a) && second.contains(&b)
            })
            .unwrap()
    }

    /// Held fighter in the earlier slot (port 0), so its `ftMainProcParams`
    /// runs before its catcher's (slot order; a catcher in an earlier slot
    /// reaches ftcommondamage.c:732 first instead): its
    /// own `ftParamUpdateDamage(fp, damage_queue)` (ftmain.c:3878) rolls
    /// first, then `ftCommonDamageUpdateMain` reaches
    /// `ftCommonThrownUpdateDamageStats(this_fp)` (ftcommondamage.c:777),
    /// whose `ftParamUpdateDamage` rolls the throw damage on the next draw.
    /// The catcher's later `ProcParams` finds the held side's
    /// `damage_knockback` cleared (ftmain.c:4017) and rolls nothing.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_hold_hit_on_both_sides_rolls_the_held_fighters_own_damage_first() {
        // Where a draw falls: `Mid` spares the queue's roll but not the
        // throw damage's, `High` spares both.
        #[derive(Clone, Copy)]
        enum Draw {
            Mid,
            High,
        }
        // Whether the item drops, with the held fighter first in
        // `ftMainProcParams` order. Reversed rolls would flip each outcome.
        let run = |first: Draw, second: Draw| {
            let mut held = grounded(FighterKind::Mario, 0, 150.0);
            let mut catcher = grounded(FighterKind::Mario, 1, 0.0);
            grab(&mut catcher, &mut held);
            to_catch_wait(&mut catcher, &mut held);
            held.items.held = holding_light(0).items.held;
            let desc = catcher
                .grab
                .throw_desc
                .map(|d| d[1])
                .unwrap_or(MARIO_CATCH[1]);
            let damage = StaledThrow::of(&catcher, desc.damage).damage;
            let at = held.pos;
            assert!(crate::combat::direct_hit(
                &mut catcher,
                light_hit(),
                at,
                1.0,
                9,
                crate::combat::DamageBy::World,
            ));
            let small = attack::Hitbox {
                damage: 2,
                ..light_hit()
            };
            assert!(crate::combat::direct_hit(
                &mut held,
                small,
                catcher.pos,
                -1.0,
                9,
                crate::combat::DamageBy::World,
            ));
            let queue = held.hits.damage_queue;
            assert!(attack::capture_keep_hold(queue), "{queue}");
            assert!(queue < damage, "queue {queue}, throw {damage}");
            let range = |d: Draw| match d {
                Draw::Mid => queue..damage,
                Draw::High => damage..60,
            };
            crate::rng::set_seed(seed_with_draws(range(first), range(second)));
            crate::combat::finish_frame(&mut [&mut held, &mut catcher]);
            assert!(held.grab.capture.is_none());
            held.items.held.is_none()
        };
        // Own roll spared by a draw the throw damage would beat; the
        // throw's roll spared too.
        assert!(!run(Draw::Mid, Draw::High), "the throw damage rolled first");
        // Own roll spared by a draw that also spares the throw damage; the
        // throw's roll then drops.
        assert!(
            run(Draw::High, Draw::Mid),
            "no second roll on the throw damage"
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn captain_capture_freezes_grounded_victim_and_pulls_airborne_victim() {
        let catcher = Fighter::new(FighterKind::Captain, 0, 4);
        let holder = holder_of(&catcher);
        let mut victim = Fighter::new(FighterKind::Mario, 1, 4);
        victim.pos = Vec3::new(500.0, 0.0, 0.0);
        victim.situation = Situation::Ground;
        capture_captain(&mut victim, catcher.port, holder);
        assert_eq!(victim.status.status, Status::CaptureCaptain);
        // The N64 holds `anim_frame` 4 through the catch (RE-474).
        assert_eq!(victim.status.anim_frame, 4.0);
        for _ in 0..10 {
            status::play_anim(&mut victim);
        }
        assert_eq!(victim.status.anim_frame, 4.0);
        assert!(!victim.is_grounded());
        update_capture_captain(&mut victim, holder);
        assert_eq!(victim.pos.x, 500.0);

        let mut airborne = Fighter::new(FighterKind::Mario, 2, 4);
        airborne.pos = Vec3::new(500.0, 0.0, 0.0);
        capture_captain(&mut airborne, catcher.port, holder);
        update_capture_captain(&mut airborne, holder);
        assert!(airborne.pos.x < 500.0 && airborne.pos.x >= 320.0);
    }

    /// `ftCommonCapture{Kirby,Captain,Yoshi}ProcCapture` call
    /// `mpCommonSetFighterAir` unconditionally: an airborne victim that spent
    /// its aerial jump is caught with `jumps_used` 1 and TopN's depth 0.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_capture_gives_an_airborne_victim_its_aerial_jump_back() {
        type Capture = fn(&mut Fighter, u8, Holder);
        let cases: [(FighterKind, Capture); 3] = [
            (FighterKind::Kirby, crate::capture_kirby::capture),
            (FighterKind::Captain, capture_captain),
            (FighterKind::Yoshi, crate::capture_yoshi::capture),
        ];
        for (kind, capture) in cases {
            let catcher = Fighter::new(kind, 0, 4);
            let mut victim = Fighter::new(FighterKind::Mario, 1, 4);
            victim.situation = Situation::Air;
            victim.physics.jumps_used = 2;
            victim.pos = Vec3::new(200.0, 300.0, 9.0);
            capture(&mut victim, catcher.port, holder_of(&catcher));
            assert_eq!(victim.physics.jumps_used, 1, "{kind:?}");
            assert_eq!(victim.pos.z, 0.0, "{kind:?}");
        }
    }

    /// `ftCommonCapturePulledProcMap` with an airborne catcher
    /// (`floor_line_id` -1): the common-floor probe fails, so the edge
    /// branch sets `ga` air and `jumps_used` 1.
    #[test]
    fn a_pulled_victim_of_an_airborne_catcher_has_one_jump_spent() {
        let catcher = Fighter::new(FighterKind::Mario, 0, 4);
        let mut holder = holder_of(&catcher);
        holder.floor_line = None;
        let mut victim = Fighter::new(FighterKind::Mario, 1, 4);
        victim.situation = Situation::Ground;
        victim.physics.jumps_used = 0;
        held_map(&mut victim, HeldMap::Pulled(holder), std::iter::empty);
        assert_eq!(victim.situation, Situation::Air);
        assert_eq!(victim.physics.jumps_used, 1);
    }

    /// `ftCommonCaptureShoulderedSetStatus`: the lift's damage flashes
    /// `DamageCommon` (ftcommoncapture.c:153); an intangible victim takes
    /// neither.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_shoulder_lift_damage_flashes_the_victim() {
        let dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut victim = grounded(FighterKind::Mario, 1, 100.0);
        let dealt = set_shouldered(&mut victim, StaledThrow::of(&dk, SHOULDERED_DAMAGE));
        assert!(dealt > 0);
        assert_eq!(
            victim.colanim.id,
            crate::colanim::ColAnimId::FIGHTER_DAMAGE_COMMON
        );

        let mut intangible = grounded(FighterKind::Mario, 2, 100.0);
        intangible.invincible_frames = 10;
        let before = intangible.colanim.id;
        assert_eq!(
            set_shouldered(&mut intangible, StaledThrow::of(&dk, SHOULDERED_DAMAGE)),
            0
        );
        assert_eq!(intangible.colanim.id, before);
    }

    /// `ftParamGetBestHitStatusAll(victim) != nGMHitStatusNormal` zeroes the
    /// lift's damage (ftcommoncapture.c:147): a Starman's
    /// `star_hitstatus` counts, as do the hurtboxes' own statuses.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_shoulder_lift_skips_any_non_normal_hit_status() {
        let dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut starred = grounded(FighterKind::Mario, 1, 100.0);
        starred.star_invincible_frames = 100;
        let before = starred.colanim.id;
        assert_eq!(
            set_shouldered(&mut starred, StaledThrow::of(&dk, SHOULDERED_DAMAGE)),
            0
        );
        assert_eq!((starred.damage, starred.colanim.id), (0, before));
    }

    fn grounded(kind: FighterKind, port: u8, x: f32) -> Fighter {
        let mut f = Fighter::new(kind, port, 4);
        f.pos = Vec3::new(x, 0.0, 0.0);
        f.situation = Situation::Ground;
        f.floor = Some(crate::ground::Standing {
            line: 0,
            flags: 0,
            normal: ssb_engine::math::Vec2::new(0.0, 1.0),
        });
        f
    }

    fn floor() -> impl Fn() -> core::iter::Once<(u16, Segment)> {
        || {
            core::iter::once((
                0,
                Segment {
                    x1: -3000,
                    y1: 0,
                    x2: 3000,
                    y2: 0,
                    flags: 0,
                },
            ))
        }
    }

    fn tick(f: &mut Fighter) {
        f.tick(floor());
    }

    fn press(f: &mut Fighter, buttons: u16, stick_x: i8) {
        let input = ssb_engine::input::ControllerState {
            buttons: N64Buttons(buttons),
            stick_x,
            ..Default::default()
        };
        f.set_input(input, false, false);
    }

    /// Ticks `a` then `b`, exchanging after each, then runs the catch search.
    fn frame(a: &mut Fighter, b: &mut Fighter) {
        tick(a);
        exchange(a, b);
        tick(b);
        exchange(b, a);
        search_catch(a, b, TeamRules::FREE_FOR_ALL);
        exchange(a, b);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kirby_inhales_swallows_and_spits_a_star() {
        use crate::status::KirbyStatus as K;
        let mut kirby = grounded(FighterKind::Kirby, 0, 0.0);
        let mut fox = grounded(FighterKind::Fox, 1, 450.0);
        press(&mut kirby, 0, 0);
        tick(&mut kirby);
        press(&mut kirby, N64Buttons::B, 0);
        press(&mut fox, 0, 0);
        frame(&mut kirby, &mut fox);
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::SpecialNStart));
        for _ in 0..40 {
            if kirby.status.status == AnyStatus::Kirby(K::SpecialNCatch) {
                break;
            }
            press(&mut kirby, N64Buttons::B, 0);
            press(&mut fox, 0, 0);
            frame(&mut kirby, &mut fox);
        }
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::SpecialNCatch));
        assert_eq!(fox.status.status, Status::CaptureKirby);
        for _ in 0..60 {
            if kirby.status.status == AnyStatus::Kirby(K::SpecialNWait) {
                break;
            }
            press(&mut kirby, N64Buttons::B, 0);
            press(&mut fox, 0, 0);
            frame(&mut kirby, &mut fox);
        }
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::SpecialNWait));
        assert_eq!(fox.status.status, Status::CaptureWaitKirby);
        assert!(fox.is_invisible);
        assert_eq!(fox.hitstatus, crate::combat::HitStatus::Intangible);
        assert!(crate::combat::is_body_intangible(&fox));
        press(&mut kirby, N64Buttons::A, 0);
        press(&mut fox, 0, 0);
        frame(&mut kirby, &mut fox);
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::SpecialNThrow));
        assert_eq!(fox.damage, 10);
        for _ in 0..10 {
            if fox.status.status == Status::ThrownKirbyStar {
                break;
            }
            press(&mut kirby, 0, 0);
            press(&mut fox, 0, 0);
            frame(&mut kirby, &mut fox);
        }
        assert_eq!(fox.status.status, Status::ThrownKirbyStar);
        assert!(fox.physics.vel_air.x > 0.0);
        assert!(kirby.grab.catch.is_none() && fox.grab.capture.is_none());
        // The star never hits the Kirby that spat it.
        fox.pos = kirby.pos;
        assert!(!attack::apply_hit_from(&mut fox, &mut kirby));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kirby_with_yoshis_copy_lays_the_caught_fighter_in_an_egg() {
        use crate::status::KirbyStatus as K;
        let mut kirby = grounded(FighterKind::Kirby, 0, 0.0);
        kirby.kirby.copy_id = FighterKind::Yoshi;
        let mut mario = grounded(FighterKind::Mario, 1, 150.0);
        press(&mut kirby, 0, 0);
        tick(&mut kirby);
        press(&mut kirby, N64Buttons::B, 0);
        press(&mut mario, 0, 0);
        frame(&mut kirby, &mut mario);
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::CopyYoshiSpecialN));
        for _ in 0..30 {
            if mario.status.status == Status::CaptureYoshi {
                break;
            }
            press(&mut kirby, 0, 0);
            press(&mut mario, 0, 0);
            frame(&mut kirby, &mut mario);
        }
        assert_eq!(mario.status.status, Status::CaptureYoshi);
        assert_eq!(
            kirby.status.status,
            AnyStatus::Kirby(K::CopyYoshiSpecialNCatch)
        );
        for _ in 0..60 {
            if mario.status.status == Status::YoshiEgg {
                break;
            }
            press(&mut kirby, 0, 0);
            press(&mut mario, 0, 0);
            frame(&mut kirby, &mut mario);
        }
        assert_eq!(mario.status.status, Status::YoshiEgg);
        assert!(kirby.grab.catch.is_none() && mario.grab.capture.is_none());
    }

    /// Runs the two-frame `CatchPull` out.
    fn to_catch_wait(a: &mut Fighter, b: &mut Fighter) {
        while a.status.status != Status::CatchWait {
            press(a, 0, 0);
            press(b, 0, 0);
            frame(a, b);
        }
        assert_eq!(b.status.status, Status::CaptureWait);
    }

    fn grab(a: &mut Fighter, b: &mut Fighter) {
        press(a, N64Buttons::Z, 0);
        tick(a);
        press(a, N64Buttons::Z | N64Buttons::A, 0);
        press(b, 0, 0);
        frame(a, b);
        assert_eq!(a.status.status, Status::Catch);
        for _ in 0..8 {
            press(a, 0, 0);
            press(b, 0, 0);
            frame(a, b);
            if a.grab.catch.is_some() {
                break;
            }
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn thrown_release_installs_owner_before_damage_events_for_every_thrower() {
        for &kind in FighterKind::PLAYABLE {
            for back in [false, true] {
                let mut catcher = grounded(kind, 0, 0.0);
                catcher.team = 2;
                let mut held = grounded(FighterKind::Mario, 1, 150.0);
                catcher.grab.catch = Some(held.port);
                catcher.grab.catch_kind = Some(held.kind);
                capture_pulled(&mut held, catcher.port, holder_of(&catcher));
                catcher.stick.x = if back { -80 } else { 80 };
                set_throw(&mut catcher, !back);
                exchange(&mut catcher, &mut held);
                if kind == FighterKind::Donkey && !back {
                    set_donkey_throwff(&mut catcher, false);
                }
                let damage = catcher.grab.throw_desc.unwrap()[0].damage;
                release_thrown(&mut catcher, -1.0);
                exchange(&mut catcher, &mut held);
                assert_eq!(held.damage, damage as u16, "{kind:?}, back {back}");
                assert_eq!(held.damage_player, Some(0));
                assert_eq!(held.grab.capture, None);
                assert_eq!(
                    held.thrown.owner,
                    Some(crate::thrown::ThrowOwner::of(&catcher))
                );
                assert_eq!(held.thrown.script_id, u8::from(back));
                assert!(held.thrown.pending.is_none());
                // Electric release initially uses DamageE2; its passive
                // status transition clears the pointer, as in the source.
                if kind == FighterKind::Samus || kind == FighterKind::Pikachu && back {
                    assert_eq!(held.status.status, Status::DamageE2);
                    crate::attack::update_damage_e(&mut held);
                    assert_eq!(held.thrown.owner, None);
                } else {
                    assert_ne!(held.attack_colls[0].state, crate::combat::AttackState::Off);
                    assert_eq!(
                        held.attack_colls[0].damage,
                        if kind == FighterKind::Mario && back {
                            8
                        } else {
                            6
                        }
                    );
                }
            }
        }
    }

    /// `ftCommonCaptureWaitSetStatus` and `ftCommonThrownSetStatusQueue` /
    /// `...Immediate`: held by Yoshi, the victim is invisible and
    /// `ftParamSetHitStatusAll(Intangible)`; any other catcher leaves both.
    /// `ftCommonThrownSetStatusDamageRelease` restores `Normal`
    /// (`ftcommonthrown2.c:216`).
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn a_yoshi_hold_hides_the_victim_and_makes_it_intangible() {
        use crate::combat::HitStatus;
        for (kind, by_yoshi) in [(FighterKind::Yoshi, true), (FighterKind::Mario, false)] {
            let mut catcher = grounded(kind, 0, 0.0);
            let mut held = grounded(FighterKind::Fox, 1, 150.0);
            catcher.grab.catch = Some(1);
            capture_pulled(&mut held, 0, holder_of(&catcher));
            set_capture_wait(&mut held);
            let want = if by_yoshi {
                HitStatus::Intangible
            } else {
                HitStatus::Normal
            };
            assert_eq!(held.hitstatus, want, "{kind:?} CaptureWait");
            assert_eq!(held.is_invisible, by_yoshi, "{kind:?} CaptureWait");
            assert_eq!(crate::combat::is_body_intangible(&held), by_yoshi);
            set_thrown(&mut held, Status::ThrownCommon, None);
            assert_eq!(held.hitstatus, want, "{kind:?} Thrown");
            assert_eq!(held.is_invisible, by_yoshi, "{kind:?} Thrown");
            let desc = *NO_DAMAGE_KNOCKBACK;
            let staled = StaledThrow::of(&catcher, desc.damage);
            deliver(
                GrabEvent::DamageRelease {
                    desc,
                    shield_catch: false,
                    staled,
                },
                &mut catcher,
                &mut held,
            );
            assert_eq!(held.hitstatus, HitStatus::Normal, "{kind:?} released");
            assert!(!held.is_invisible, "{kind:?} released");
            assert!(!crate::combat::is_body_intangible(&held));
        }
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn damage_release_and_falcon_dive_do_not_install_throw_pointer() {
        for dive in [false, true] {
            let mut catcher = grounded(FighterKind::Captain, 0, 0.0);
            let mut held = grounded(FighterKind::Mario, 1, 150.0);
            catcher.grab.catch = Some(1);
            capture_pulled(&mut held, 0, holder_of(&catcher));
            let desc = crate::captain::DIVE_THROW[usize::from(!dive)];
            let staled = StaledThrow::of(&catcher, desc.damage);
            let event = if dive {
                GrabEvent::Release {
                    lr: 1.0,
                    desc,
                    shield_catch: false,
                    staled,
                    script_id: None,
                }
            } else {
                GrabEvent::DamageRelease {
                    desc,
                    shield_catch: false,
                    staled,
                }
            };
            deliver(event, &mut catcher, &mut held);
            assert_eq!(held.thrown.owner, None);
            assert!(held
                .attack_colls
                .iter()
                .all(|c| c.state == crate::combat::AttackState::Off));
            assert_eq!(held.damage, desc.damage as u16);
            assert_eq!(held.damage_player, Some(0));
            if dive {
                let start = crate::colanim::ColAnimId::DAMAGE_FIRE_START;
                assert!((start..=start + 3).contains(&held.colanim.id.0));
            }
        }
    }

    /// A released fighter in `CapturePulled` by a Captain, for the release
    /// tests below.
    fn pulled_by_captain() -> (Fighter, Fighter) {
        let mut catcher = grounded(FighterKind::Captain, 0, 0.0);
        let mut held = grounded(FighterKind::Mario, 1, 150.0);
        held.damage = 120;
        catcher.grab.catch = Some(1);
        capture_pulled(&mut held, 0, holder_of(&catcher));
        (catcher, held)
    }

    fn release_event(catcher: &Fighter, throw: bool) -> GrabEvent {
        let desc = crate::captain::DIVE_THROW[usize::from(!throw)];
        let staled = StaledThrow::of(catcher, desc.damage);
        if throw {
            GrabEvent::Release {
                lr: 1.0,
                desc,
                shield_catch: false,
                staled,
                script_id: None,
            }
        } else {
            GrabEvent::DamageRelease {
                desc,
                shield_catch: false,
                staled,
            }
        }
    }

    /// `ftCommonThrownReleaseThrownUpdateStats`,
    /// `ftCommonThrownSetStatusDamageRelease` and
    /// `...NoDamageRelease` subtract `max(knockback_resist_status,
    /// knockback_resist_passive)` from the throw's knockback, floored at 0
    /// (`ftcommonthrown2.c:142-147`, `:227-232`, `:276-281`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn throw_releases_subtract_the_knockback_resist() {
        for throw in [false, true] {
            let speed = |resist: f32| {
                let (mut catcher, mut held) = pulled_by_captain();
                held.knockback_resist_passive = resist;
                let event = release_event(&catcher, throw);
                deliver(event, &mut catcher, &mut held);
                held.physics.vel_knockback.length()
            };
            let free = speed(0.0);
            assert!(free > 20.0, "throw {throw}: {free}");
            let resisted = speed(20.0);
            assert!(
                (free - resisted - 20.0).abs() < 0.01,
                "throw {throw}: {free} {resisted}"
            );
            assert_eq!(speed(10_000.0), 0.0, "throw {throw}");
        }
        // The catcher's no-damage release, hit out of its own grab.
        let speed = |resist: f32| {
            let (mut catcher, mut held) = pulled_by_captain();
            catcher.knockback_resist_passive = resist;
            deliver(GrabEvent::CaptureHitRelease, &mut held, &mut catcher);
            catcher.physics.vel_knockback.length()
        };
        assert!(speed(0.0) > 0.0);
        assert_eq!(speed(10_000.0), 0.0);
    }

    /// Both releases zero the damage when `ftParamGetBestHitStatusAll` is
    /// not `Normal` (`ftcommonthrown2.c:158`, `:240`): star, intangible and
    /// invincible timers all count.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn throw_releases_deal_no_damage_to_an_untouchable_fighter() {
        for throw in [false, true] {
            for set in [
                (|f: &mut Fighter| f.star_invincible_frames = 60) as fn(&mut Fighter),
                |f: &mut Fighter| f.intangible_frames = 60,
                |f: &mut Fighter| f.invincible_frames = 60,
                |_: &mut Fighter| {},
            ] {
                let (mut catcher, mut held) = pulled_by_captain();
                set(&mut held);
                let untouchable =
                    crate::hazard::best_hit_status_all(&held) != crate::combat::HitStatus::Normal;
                let event = release_event(&catcher, throw);
                deliver(event, &mut catcher, &mut held);
                assert_eq!(held.damage == 120, untouchable, "throw {throw}");
            }
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn z_and_a_grab_on_the_sixth_frame_and_pull() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        assert_eq!(mario.grab.catch, Some(1));
        assert_eq!(mario.status.status, Status::CatchPull);
        assert_eq!(dummy.grab.capture, Some(0));
        assert_eq!(dummy.status.status, Status::CapturePulled);
        assert_eq!(dummy.facing, Facing::Left);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn catch_uses_animated_hand_position() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 400.0);
        set_catch(&mut mario);
        mario.status.set_time(6.0);
        assert!(!search_catch(
            &mut mario,
            &mut dummy,
            TeamRules::FREE_FOR_ALL
        ));
        mario.joint_transforms[28] = Some(JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -1.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
            ],
            origin: Vec3::new(400.0, 0.0, 0.0),
        });
        assert!(search_catch(
            &mut mario,
            &mut dummy,
            TeamRules::FREE_FOR_ALL
        ));
    }

    /// Falcon Dive's second catch box is ground-only (`MakeAttackColl`
    /// `ga = 2`, `235_CaptainMainMotion.c:1635`): `ftMainSearchFighterCatch`
    /// skips it for an airborne target (ftmain.c:244-245, 3732).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn falcon_dive_s_far_box_catches_only_a_grounded_fighter() {
        let mut captain = grounded(FighterKind::Captain, 0, 0.0);
        crate::status::set_any_status(
            &mut captain,
            AnyStatus::Captain(crate::status::CaptainStatus::SpecialHi),
            0.0,
            StatusTiming::unknown(),
        );
        captain.status.set_time(13.0);
        captain.grab.is_catchstatus = true;
        assert!(crate::captain::dive_searching(&captain));
        // TopN facing right: its z is the world x.
        captain.joint_transforms[0] = Some(JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -1.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
            ],
            origin: Vec3::ZERO,
        });
        // Inside the far box (z 400, radius 150) only; the near box is at
        // z 180, radius 100.
        let mut target = grounded(FighterKind::Mario, 1, 400.0);
        target.pos.y = 260.0;
        assert_eq!(
            nearest_catch(&captain, [&target], TeamRules::FREE_FOR_ALL),
            Some(1)
        );
        target.become_airborne();
        assert_eq!(
            nearest_catch(&captain, [&target], TeamRules::FREE_FOR_ALL),
            None
        );
        // The near box reaches the air.
        target.pos.x = 180.0;
        assert_eq!(
            nearest_catch(&captain, [&target], TeamRules::FREE_FOR_ALL),
            Some(1)
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_catch_takes_the_nearest_fighter_it_touches() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let far = grounded(FighterKind::Mario, 1, 160.0);
        let near = grounded(FighterKind::Mario, 2, 140.0);
        set_catch(&mut mario);
        mario.status.set_time(6.0);
        assert!(can_reach(&mario, &far) && can_reach(&mario, &near));
        assert_eq!(
            nearest_catch(&mario, [&far, &near], TeamRules::FREE_FOR_ALL),
            Some(2)
        );
        assert_eq!(
            nearest_catch(&mario, [&far], TeamRules::FREE_FOR_ALL),
            Some(1)
        );
        assert_eq!(
            nearest_catch(&mario, [&mario.clone()], TeamRules::FREE_FOR_ALL),
            None
        );
    }

    /// `ftMainSearchFighterCatch` has no stock test: a target on its last
    /// life (`stocks` 0, every 1P enemy) is caught; only a ghost (a fighter
    /// out of stocks sleeps as one) is skipped.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_catch_takes_a_fighter_on_its_last_stock() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut near = grounded(FighterKind::Mario, 2, 140.0);
        near.stocks = 0;
        set_catch(&mut mario);
        mario.status.set_time(6.0);
        let rules_1p = TeamRules {
            is_team_battle: true,
            is_team_attack: false,
        };
        near.team = 3;
        assert_eq!(nearest_catch(&mario, [&near], rules_1p), Some(2));
        assert!(search_catch(
            &mut mario.clone(),
            &mut near.clone(),
            rules_1p
        ));
        near.dead.is_ghost = true;
        assert_eq!(nearest_catch(&mario, [&near], rules_1p), None);
    }

    /// Falcon Dive goes through the same search: it catches a target on its
    /// last stock (the 1P report).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn falcon_dive_catches_a_fighter_on_its_last_stock() {
        let mut found = None;
        'search: for x in (-40..=400).step_by(10) {
            for y in (-100..=300).step_by(10) {
                let mut captain = grounded(FighterKind::Captain, 0, 0.0);
                crate::captain::set_special_hi(&mut captain);
                captain.status.set_time(13.0);
                assert!(crate::captain::dive_searching(&captain));
                let mut victim = grounded(FighterKind::Mario, 1, x as f32);
                victim.pos.y = y as f32;
                if can_reach(&captain, &victim) {
                    found = Some((captain, victim));
                    break 'search;
                }
            }
        }
        let (captain, mut victim) = found.expect("the dive box reaches somewhere");
        victim.stocks = 0;
        assert!(can_reach(&captain, &victim));
        let mut catcher = captain.clone();
        assert!(search_catch(
            &mut catcher,
            &mut victim.clone(),
            TeamRules::FREE_FOR_ALL
        ));
        assert!(matches!(
            catcher.status.status,
            AnyStatus::Captain(crate::status::CaptainStatus::SpecialHiCatch)
        ));
    }

    /// `ftMainSearchFighterCatch`: with team attack off the catch skips a
    /// teammate for the next fighter it touches.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn the_catch_skips_a_teammate_with_team_attack_off() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut near = grounded(FighterKind::Mario, 1, 140.0);
        let mut far = grounded(FighterKind::Mario, 2, 160.0);
        mario.team = 0;
        near.team = 0;
        far.team = 1;
        set_catch(&mut mario);
        mario.status.set_time(6.0);
        assert_eq!(
            nearest_catch(&mario, [&near, &far], TeamRules::TEAMS),
            Some(2)
        );
        assert!(!search_catch(
            &mut mario.clone(),
            &mut near.clone(),
            TeamRules::TEAMS
        ));
        let team_attack = TeamRules {
            is_team_attack: true,
            ..TeamRules::TEAMS
        };
        assert_eq!(nearest_catch(&mario, [&near, &far], team_attack), Some(1));
        assert_eq!(
            nearest_catch(&mario, [&near, &far], TeamRules::FREE_FOR_ALL),
            Some(1)
        );
    }

    fn can_reach(catcher: &Fighter, other: &Fighter) -> bool {
        catch_touches(catcher, other, TeamRules::FREE_FOR_ALL)
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_release_still_finds_the_partner_after_the_link_drops() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 2, 150.0);
        grab(&mut mario, &mut dummy);
        assert_eq!(partner(&mario), Some(2));
        assert_eq!(partner(&dummy), Some(0));
        release_on_edge(&mut mario);
        assert_eq!(mario.grab.catch, None);
        assert_eq!(partner(&mario), Some(2));
        exchange(&mut mario, &mut dummy);
        assert_eq!(dummy.grab.capture, None);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn samus_grapple_beam_reaches_late_and_starts_the_pull_part_way() {
        let mut samus = grounded(FighterKind::Samus, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 0.0);
        set_catch(&mut samus);
        assert_eq!(samus.status.timing.anim_length, Some(100.0));
        // `ftCommonCatchSetStatus` plays frame 1 at once.
        assert_eq!(samus.status.anim_frame, 1.0);
        for _ in 0..18 {
            press(&mut samus, 0, 0);
            tick(&mut samus);
            assert!(
                !search_catch(&mut samus, &mut dummy, TeamRules::FREE_FOR_ALL),
                "no beam before frame 20"
            );
        }
        press(&mut samus, 0, 0);
        tick(&mut samus);
        tick(&mut samus);
        assert_eq!(samus.status.anim_frame, 21.0);
        // Flag2 = 9 over flag1 = 17 frames, one step already taken.
        assert_eq!(samus.grab.catch_pull_frame_begin, 9.0 - 9.0 / 17.0);
        assert!(search_catch(
            &mut samus,
            &mut dummy,
            TeamRules::FREE_FOR_ALL
        ));
        assert_eq!(samus.status.status, Status::CatchPull);
        assert_eq!(samus.status.anim_frame, 9.0 - 9.0 / 17.0);
        assert_eq!(samus.status.timing.anim_length, Some(10.0));
        assert_eq!(itemheavy_joint(FighterKind::Samus), Some(36));
        assert_eq!(
            thrown_status(FighterKind::Samus, FighterKind::Fox, true),
            (None, Status::ThrownCommon)
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn samus_grapple_glow_keeps_playing_through_hitlag() {
        // Neither `ftCommonCatchSetStatus` nor `ftCommonThrowSetStatus` sets
        // `proc_lagstart`: the glow's `gcPlayAnimAll` never pauses.
        let mut samus = grounded(FighterKind::Samus, 0, 0.0);
        set_catch(&mut samus);
        assert_eq!(grapple_glow_ticks(&samus), Some(1));
        tick(&mut samus);
        assert_eq!(grapple_glow_ticks(&samus), Some(2));
        let frame = samus.status.anim_frame;
        samus.hitlag = 4;
        for t in 1..=3 {
            tick(&mut samus);
            assert!(samus.is_in_hitlag());
            assert_eq!(grapple_glow_ticks(&samus), Some(2 + t), "hitlag tick {t}");
        }
        assert_eq!(samus.status.anim_frame, frame, "the fighter is held");
        // The last hitlag tick runs the full update: one tick, not two.
        tick(&mut samus);
        assert!(!samus.is_in_hitlag());
        assert_eq!(grapple_glow_ticks(&samus), Some(6));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn samus_throws_release_on_frame_nine() {
        assert_eq!(
            throw_script(FighterKind::Samus, false).flag2,
            Some((9.0, 1))
        );
        assert_eq!(throw_script(FighterKind::Samus, true).flag2, Some((9.0, 2)));
        assert_eq!(SAMUS_THROW_F[0].damage, 16);
        assert_eq!(SAMUS_THROW_B[0].damage, 18);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn link_hookshot_reaches_late_and_starts_the_pull_part_way() {
        let mut link = grounded(FighterKind::Link, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 0.0);
        set_catch(&mut link);
        assert_eq!(link.status.timing.anim_length, Some(85.0));
        assert_eq!(link.status.anim_frame, 1.0);
        for _ in 0..15 {
            press(&mut link, 0, 0);
            tick(&mut link);
            assert!(
                !search_catch(&mut link, &mut dummy, TeamRules::FREE_FOR_ALL),
                "no hook before frame 17"
            );
        }
        press(&mut link, 0, 0);
        tick(&mut link);
        tick(&mut link);
        assert_eq!(link.status.anim_frame, 18.0);
        // Flag2 = 5 over flag1 = 12 frames, one step already taken.
        assert_eq!(link.grab.catch_pull_frame_begin, 5.0 - 5.0 / 12.0);
        assert!(search_catch(&mut link, &mut dummy, TeamRules::FREE_FOR_ALL));
        assert_eq!(link.status.status, Status::CatchPull);
        assert_eq!(link.status.timing.anim_length, Some(6.0));
        assert_eq!(catch_coll_frames(FighterKind::Link), 17.0..29.0);
        assert_eq!(itemheavy_joint(FighterKind::Link), Some(35));
        assert_eq!(
            thrown_status(FighterKind::Link, FighterKind::Fox, false),
            (None, Status::ThrownCommon)
        );
        let forward = throw_script(FighterKind::Link, false);
        assert_eq!(forward.flag2, Some((20.0, 1)));
        assert_eq!(forward.desc.unwrap()[0].damage, 14);
        let back = throw_script(FighterKind::Link, true);
        assert_eq!(back.flag2, Some((20.0, 2)));
        assert_eq!(back.desc.unwrap()[0].damage, 16);
        assert_eq!(
            thrown_length(FighterKind::Link, Status::ThrownDonkeyF),
            Some(32.0)
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn yoshi_tongue_and_throws_use_their_motion_frames() {
        assert_eq!(itemheavy_joint(FighterKind::Yoshi), Some(31));
        assert_eq!(
            catch_colls(FighterKind::Yoshi, AnyStatus::Common(Status::Catch)).0[0].1,
            31
        );
        assert_eq!(catch_coll_frames(FighterKind::Yoshi), 15.0..21.0);
        assert_eq!(catch_pull_flags(FighterKind::Yoshi), Some((15.0, 6.0, 2.0)));
        let forward = throw_script(FighterKind::Yoshi, false);
        assert_eq!(forward.flag2, Some((19.0, 1)));
        assert_eq!(forward.desc.unwrap()[0].damage, 12);
        let back = throw_script(FighterKind::Yoshi, true);
        assert_eq!(back.flag2, Some((19.0, 2)));
        assert_eq!(back.desc.unwrap()[0].damage, 16);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn luigi_throws_swap_marios_roll_and_keep_his_frames() {
        let forward = throw_script(FighterKind::Luigi, false);
        assert_eq!(forward.flag2, Some((14.0, 1)));
        assert_eq!(forward.desc.unwrap()[0].status, Some(Status::DamageFlyRoll));
        let back = throw_script(FighterKind::Luigi, true);
        assert_eq!(back.flag1, Some(46.0));
        assert_eq!(back.desc.unwrap()[0].status, Some(Status::DamageFlyN));
        assert_eq!(back.desc.unwrap()[0].damage, 12);
        assert_eq!(itemheavy_joint(FighterKind::Luigi), Some(28));
        assert_eq!(
            catch_colls(FighterKind::Luigi, AnyStatus::Common(Status::Catch)).1,
            1
        );
        assert_eq!(
            thrown_status(FighterKind::Luigi, FighterKind::Fox, true),
            (Some(Status::ThrownMarioBStart), Status::ThrownMarioB)
        );
        assert_eq!(
            thrown_length(FighterKind::Luigi, Status::ThrownMarioB),
            Some(40.0)
        );
    }

    #[test]
    fn held_topn_cancels_child_translation_through_holder_rotation() {
        let mut catcher = grounded(FighterKind::Mario, 0, 0.0);
        let joint = JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -1.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
            ],
            origin: Vec3::new(100.0, 200.0, 0.0),
        };
        catcher.grab.anchor = Some(joint.origin);
        catcher.grab.anchor_transform = Some(joint);
        let mut held = grounded(FighterKind::Mario, 1, 0.0);
        // Expectations below are in unit size.
        held.attributes.size = 1.0;
        held.grab.capture = Some(0);
        held.grab.holder = Some(holder_of(&catcher));
        held.grab.held_child_offset = Some(Vec3::new(0.0, 50.0, 60.0));
        held.status.status = Status::CapturePulled.into();
        refresh_held_attachment(&mut held);
        assert_eq!(held.pos, Vec3::new(40.0, 0.0, 0.0));
        held.status.status = Status::ThrownCommon.into();
        refresh_held_attachment(&mut held);
        assert_eq!(held.pos, Vec3::new(40.0, 150.0, 0.0));
    }

    /// `ftDonkeyThrowFDamageSetStatus` with a fighter held places it at the
    /// hand at once and asks for its parts (ftdonkeythrowfdamage.c:44-51).
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn donkey_s_throwf_damage_places_the_held_fighter_at_the_hand() {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        dk.grab.catch = Some(1);
        dk.hits.damage_knockback = 50.0;
        dk.hits.damage_angle = 45;
        dk.hits.damage_lr = 1.0;
        let mut held = grounded(FighterKind::Mario, 1, 0.0);
        held.grab.capture = Some(0);
        held.status.status = Status::ThrownDonkeyF.into();
        held.grab.holder = Some(holder_of(&dk));
        set_donkey_throwf_damage(&mut dk);
        assert!(dk.grab.is_place_held);
        // The hand of the `ThrowFDamage` pose, sampled in the settle pass.
        dk.grab.anchor = Some(Vec3::new(30.0, 400.0, 0.0));
        dk.grab.anchor_transform = None;
        assert!(place_thrown(&mut dk, &mut held));
        assert!(!dk.grab.is_place_held);
        assert!(held.grab.is_parts_pending);
        assert_eq!(held.pos, Vec3::new(30.0, 400.0, 0.0));
        // Once only.
        assert!(!place_thrown(&mut dk, &mut held));
    }

    /// RE-371: the captured fighter faces away from its catcher in gameplay,
    /// but its drawn root takes only the catcher joint's normalized rotation.
    /// Composing the held fighter's `±90°` facing yaw onto that joint (the
    /// wrong RE-371 reading) would move its X and Z axes.
    #[test]
    fn held_root_uses_only_the_catcher_joint_rotation() {
        let joint = JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -2.0),
                Vec3::new(0.0, 2.0, 0.0),
                Vec3::new(2.0, 0.0, 0.0),
            ],
            origin: Vec3::new(100.0, 200.0, 0.0),
        };
        let unit = [
            Vec3::new(0.0, 0.0, -1.0),
            Vec3::new(0.0, 1.0, 0.0),
            Vec3::new(1.0, 0.0, 0.0),
        ];
        for catcher_facing in [Facing::Left, Facing::Right] {
            let mut catcher = grounded(FighterKind::Mario, 0, 0.0);
            catcher.facing = catcher_facing;
            catcher.grab.anchor = Some(joint.origin);
            catcher.grab.anchor_transform = Some(joint);
            let mut held = grounded(FighterKind::Mario, 1, 0.0);
            capture_pulled(&mut held, catcher.port, holder_of(&catcher));
            assert_eq!(held.facing, catcher_facing.flipped());

            let axes = held_root_axes(held.grab.holder.unwrap().anchor_transform.unwrap());
            assert_eq!(axes, unit);
            let yaw = match held.facing {
                Facing::Right => 1.0,
                Facing::Left => -1.0,
            };
            let with_facing = [unit[2] * -yaw, unit[1], unit[0] * yaw];
            assert_ne!(axes, with_facing);
        }
    }

    /// `ftCommonCapturePulledRotateScale` multiplies the child translation
    /// by the held fighter's TopN scale: Donkey Kong's `size` is 1.25.
    #[test]
    fn held_child_offset_is_scaled_by_the_held_fighters_size() {
        let mut catcher = grounded(FighterKind::Mario, 0, 0.0);
        let joint = JointTransform {
            axes: [
                Vec3::new(0.0, 0.0, -1.0),
                Vec3::new(0.0, 1.0, 0.0),
                Vec3::new(1.0, 0.0, 0.0),
            ],
            origin: Vec3::new(100.0, 200.0, 0.0),
        };
        catcher.grab.anchor = Some(joint.origin);
        catcher.grab.anchor_transform = Some(joint);
        let mut held = grounded(FighterKind::Donkey, 1, 0.0);
        held.attributes.size = 1.25;
        held.grab.capture = Some(0);
        held.grab.holder = Some(holder_of(&catcher));
        held.grab.held_child_offset = Some(Vec3::new(0.0, 50.0, 60.0));
        held.status.status = Status::ThrownCommon.into();
        refresh_held_attachment(&mut held);
        // -(0, 50, 60) * 1.25 = (0, -62.5, -75) through the joint's axes.
        assert_eq!(held.pos, Vec3::new(25.0, 137.5, 0.0));
    }

    #[test]
    fn a_fighter_out_of_reach_is_not_grabbed() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 400.0);
        grab(&mut mario, &mut dummy);
        assert_eq!(mario.grab.catch, None);
        assert_eq!(dummy.status.status, Status::Wait);
    }

    /// `ftCommonCatchCheckInterruptAttack11` checks the item throw before
    /// the Z catch (ftcommoncatch1.c:170-175): a jab holding a throwable
    /// item with Z+A tapped throws it as `LightThrowDash`; empty-handed, the
    /// same input catches.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_jab_holding_an_item_throws_it_before_the_z_catch() {
        for holding in [true, false] {
            let mut mario = grounded(FighterKind::Mario, 0, 0.0);
            if holding {
                mario.items.held = Some(crate::item::HeldItem {
                    slot: 0,
                    kind: crate::item::ItemKind::Target,
                    ty: crate::item::ItemType::Throw,
                    weight: crate::item::ItemWeight::Light,
                });
            }
            status::set_status(
                &mut mario,
                Status::Attack11,
                0.0,
                status::StatusTiming::unknown(),
            );
            press(&mut mario, N64Buttons::A | N64Buttons::Z, 0);
            assert!(check_catch_attack11(&mut mario));
            let want = if holding {
                Status::LightThrowDash
            } else {
                Status::Catch
            };
            assert_eq!(
                mario.status.status,
                AnyStatus::from(want),
                "holding {holding}"
            );
        }
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn grab_after_shield_hit_keeps_shield_catch_damage_reduction() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        status::set_guard_on(&mut mario, 0);
        status::set_guard_set_off(&mut mario, 1.0, 1.0);
        status::set_guard(&mut mario);
        press(&mut mario, N64Buttons::A | N64Buttons::Z, 0);
        assert!(check_catch_guard(&mut mario));
        assert!(mario.grab.is_shield_catch);
        for _ in 0..8 {
            press(&mut mario, 0, 0);
            frame(&mut mario, &mut dummy);
            if mario.grab.catch.is_some() {
                break;
            }
        }
        to_catch_wait(&mut mario, &mut dummy);
        press(&mut mario, N64Buttons::A, 0);
        frame(&mut mario, &mut dummy);
        for _ in 0..20 {
            press(&mut mario, 0, 0);
            frame(&mut mario, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
        }
        assert_eq!(dummy.damage, 6);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn catch_wait_throws_forward_after_sixty_frames() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        let mut waited = 0;
        while mario.status.status != Status::ThrowF {
            press(&mut mario, 0, 0);
            frame(&mut mario, &mut dummy);
            if mario.status.status == Status::CatchWait {
                waited += 1;
            }
            assert!(waited <= CATCH_THROW_WAIT);
        }
        assert_eq!(dummy.status.status, Status::ThrownCommon);
        // Entered with `throw_wait = 60`, the first decrement on the frame
        // it starts (RE-468); the 60th throws, so 59 frames end waiting.
        assert_eq!(waited, CATCH_THROW_WAIT - 1);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn mario_forward_throw_releases_on_frame_fourteen() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        press(&mut mario, N64Buttons::A, 0);
        frame(&mut mario, &mut dummy);
        assert_eq!(mario.status.status, Status::ThrowF);
        for _ in 0..40 {
            press(&mut mario, 0, 0);
            frame(&mut mario, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
        }
        assert_eq!(mario.status.anim_frame, 14.0);
        assert_eq!(dummy.status.status, Status::DamageFlyN);
        assert_eq!(dummy.damage, 12);
        assert!(
            dummy.physics.vel_knockback.x > 0.0,
            "thrown forward, away from Mario"
        );
        assert!(dummy.physics.vel_knockback.y > 0.0);
        assert_eq!(mario.grab.catch, None);
    }

    /// `ftcommonthrow.c:99-106`, `ftkirbythrowf.c:35`: the forward throw's
    /// climb (~7390 above the floor) passes the top blast zone unharmed;
    /// the fall clears the flag on both.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn kirby_forward_throw_climbs_past_the_top_blast_zone() {
        use crate::status::KirbyStatus as K;
        let bounds = crate::dead::StageBounds {
            map: crate::status::BlastZone {
                top: 3000.0,
                bottom: -2000.0,
                left: -6000.0,
                right: 6000.0,
            },
            camera: crate::status::BlastZone {
                top: 2000.0,
                bottom: -1000.0,
                left: -5000.0,
                right: 5000.0,
            },
            rebirth: ssb_engine::math::Vec2::new(0.0, 1200.0),
            fog_color: [0; 3],
        };
        let mut kirby = grounded(FighterKind::Kirby, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        kirby.dead.bounds = Some(bounds);
        dummy.dead.bounds = Some(bounds);
        grab(&mut kirby, &mut dummy);
        to_catch_wait(&mut kirby, &mut dummy);
        press(&mut kirby, N64Buttons::A, 0);
        frame(&mut kirby, &mut dummy);
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::ThrowF));
        assert!(kirby.dead.is_ignore_dead && dummy.dead.is_ignore_dead);
        // The unit harness has no TransN, so the climb is placed by hand:
        // above the zone until two frames before the fall.
        let len = kirby.status.timing.anim_length.unwrap();
        let mut high = 0;
        while kirby.status.status == AnyStatus::Kirby(K::ThrowF) {
            let y = if kirby.status.clock + 2.0 < len {
                high += 1;
                bounds.map.top + 1000.0
            } else {
                1000.0
            };
            kirby.pos.y = y;
            dummy.pos.y = y;
            press(&mut kirby, 0, 0);
            frame(&mut kirby, &mut dummy);
            for f in [&kirby, &dummy] {
                let dead = matches!(
                    f.status.status,
                    AnyStatus::Common(
                        Status::DeadDown
                            | Status::DeadLeftRight
                            | Status::DeadUpStar
                            | Status::DeadUpFall
                    )
                );
                assert!(!dead, "{:?} at y {}", f.status.status, f.pos.y);
            }
        }
        assert!(high > 10, "{high} frames above the zone");
        assert_eq!(kirby.status.status, AnyStatus::Kirby(K::ThrowFFall));
        assert!(!kirby.dead.is_ignore_dead && !dummy.dead.is_ignore_dead);
        // Without the flag the same height is a top-out.
        dummy.pos.y = bounds.map.top + 1.0;
        assert!(crate::dead::check(&mut dummy));
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn pikachu_throws_release_on_source_frames_without_turning() {
        for (back, release, damage) in [(false, 20.0, 12), (true, 34.0, 18)] {
            let mut pika = grounded(FighterKind::Pikachu, 0, 0.0);
            let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
            grab(&mut pika, &mut dummy);
            assert_eq!(dummy.grab.capture, Some(pika.port));
            to_catch_wait(&mut pika, &mut dummy);
            let facing = pika.facing;
            press(
                &mut pika,
                if back { 0 } else { N64Buttons::A },
                if back { -60 } else { 0 },
            );
            frame(&mut pika, &mut dummy);
            for _ in 0..45 {
                press(&mut pika, 0, 0);
                frame(&mut pika, &mut dummy);
                if dummy.grab.capture.is_none() {
                    break;
                }
            }
            assert_eq!(pika.status.anim_frame, release);
            assert_eq!(pika.facing, facing);
            assert_eq!(dummy.damage, damage);
            assert_eq!(dummy.status.status, Status::DamageFlyN);
            assert_eq!(dummy.physics.vel_knockback.x < 0.0, back);
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn purin_throws_release_on_source_frames() {
        for (back, release, damage, status) in [
            (false, 8.0, 14, Status::DamageFlyRoll),
            (true, 24.0, 16, Status::DamageFlyN),
        ] {
            let mut purin = grounded(FighterKind::Purin, 0, 0.0);
            let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
            grab(&mut purin, &mut dummy);
            assert_eq!(dummy.grab.capture, Some(purin.port));
            to_catch_wait(&mut purin, &mut dummy);
            press(
                &mut purin,
                if back { 0 } else { N64Buttons::A },
                if back { -60 } else { 0 },
            );
            frame(&mut purin, &mut dummy);
            for _ in 0..45 {
                press(&mut purin, 0, 0);
                frame(&mut purin, &mut dummy);
                if dummy.grab.capture.is_none() {
                    break;
                }
            }
            assert_eq!(purin.status.anim_frame, release);
            assert_eq!(dummy.damage, damage);
            assert_eq!(dummy.status.status, status);
            if back {
                assert!(dummy.physics.vel_knockback.x < 0.0);
            } else {
                // Angle 90: straight up.
                assert!(dummy.physics.vel_knockback.x.abs() < 1e-3);
                assert!(dummy.physics.vel_knockback.y > 0.0);
            }
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn ness_throws_exclude_held_target_from_boxes_and_release_at27() {
        for back in [false, true] {
            let mut ness = grounded(FighterKind::Ness, 0, 0.0);
            let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
            grab(&mut ness, &mut dummy);
            assert_eq!(dummy.grab.capture, Some(ness.port));
            to_catch_wait(&mut ness, &mut dummy);
            press(
                &mut ness,
                if back { 0 } else { N64Buttons::A },
                if back { -60 } else { 0 },
            );
            frame(&mut ness, &mut dummy);
            let mut bystander = grounded(FighterKind::Fox, 2, 0.0);
            let mut frozen_ticks = 0;
            // The bystander hit pauses the throw; release is animation frame
            // 27, not simulation tick 27 (`ftMainProcParams` hitlag).
            for _ in 0..40 {
                if ness.is_in_hitlag() {
                    frozen_ticks += 1;
                }
                press(&mut ness, 0, 0);
                frame(&mut ness, &mut dummy);
                bystander.pos = ness.joint_world(30, Vec3::ZERO);
                attack::apply_hit_from(&mut ness, &mut bystander);
                if dummy.grab.capture.is_none() {
                    break;
                }
            }
            assert_eq!(ness.status.anim_frame, 27.0);
            assert!(frozen_ticks > 0);
            assert_eq!(dummy.status.status, Status::DamageFlyN);
            // ftMainSearchFighterAttack skips the victim's capture_gobj.
            // The joint-30 box reaches bystanders; the victim takes the
            // descriptor's 16 on release.
            assert_eq!(dummy.damage, 16);
            assert_eq!(bystander.damage, 10);
            assert_eq!(dummy.physics.vel_knockback.x < 0.0, back);
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn back_throw_turns_mario_and_launches_behind_him() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        press(&mut mario, 0, -60);
        frame(&mut mario, &mut dummy);
        assert_eq!(mario.status.status, Status::ThrowB);
        assert_eq!(dummy.status.status, Status::ThrownMarioBStart);
        for _ in 0..60 {
            press(&mut mario, 0, 0);
            frame(&mut mario, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
        }
        assert_eq!(dummy.status.status, Status::DamageFlyRoll);
        assert_eq!(dummy.damage, 16);
        assert!(
            dummy.physics.vel_knockback.x < 0.0,
            "launched behind Mario's start facing"
        );
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn donkey_forward_throw_lifts_into_cargo_and_throws() {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut dk, &mut dummy);
        assert_eq!(dk.grab.catch, Some(1));
        to_catch_wait(&mut dk, &mut dummy);
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        assert_eq!(dk.status.status, Status::ThrowF);
        assert_eq!(dummy.status.status, Status::ThrownDonkeyF);
        for _ in 0..30 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            if dk.status.status == AnyStatus::Donkey(DonkeyStatus::ThrowFWait) {
                break;
            }
        }
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFWait)
        );
        assert_eq!(dummy.status.status, Status::Shouldered);
        assert_eq!(dummy.damage, 8, "the lift deals 8");
        assert_eq!(dummy.grab.breakout_wait, 14);

        // Walk with the cargo, then throw it.
        press(&mut dk, 0, 70);
        frame(&mut dk, &mut dummy);
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFWalkFast)
        );
        press(&mut dk, N64Buttons::A, 70);
        frame(&mut dk, &mut dummy);
        assert_eq!(dk.status.status, AnyStatus::Donkey(DonkeyStatus::ThrowFF));
        for _ in 0..30 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
        }
        assert_eq!(dk.status.anim_frame, 18.0, "WaitAsync(18) SetFlag2(1)");
        assert!(
            dummy.physics.vel_knockback.x > 0.0,
            "thrown the way Donkey Kong faces"
        );
        assert_eq!(dummy.status.status, Status::DamageFlyN);
        assert_eq!(dummy.damage, 16);
    }

    /// Donkey Kong in the cargo wait (`ThrowFWait`), a Mario held.
    fn donkey_cargo() -> (Fighter, Fighter) {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut dk, &mut dummy);
        to_catch_wait(&mut dk, &mut dummy);
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        for _ in 0..30 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            if dk.status.status == AnyStatus::Donkey(DonkeyStatus::ThrowFWait) {
                break;
            }
        }
        assert_eq!(dk.status.anim_frame, 0.0, "the wait does not play");
        for _ in 0..3 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
        }
        (dk, dummy)
    }

    /// `ftCommonThrowProcUpdate` and `ftDonkeyThrowFTurnProcUpdate` negate
    /// `lr` and the facing-relative `vel_ground` together: the turn keeps
    /// the port's world velocity.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn throw_turns_keep_the_world_ground_velocity() {
        let mut f = grounded(FighterKind::Donkey, 0, 0.0);
        f.facing = Facing::Right;
        status::set_status(&mut f, Status::ThrowB, 0.0, StatusTiming::frames(22.0));
        // Donkey Kong's back throw sets flag 1 at frame 4.
        f.status.anim_frame = 4.0;
        f.status.timing.anim_speed = 1.0;
        f.physics.vel_ground.x = 30.0;
        update_throw(&mut f);
        assert_eq!((f.facing, f.physics.vel_ground.x), (Facing::Left, 30.0));

        let (mut dk, mut dummy) = donkey_cargo();
        assert_eq!(dk.facing, Facing::Right);
        press(&mut dk, 0, -100);
        frame(&mut dk, &mut dummy);
        let turn = AnyStatus::Donkey(DonkeyStatus::ThrowFTurn);
        assert_eq!(dk.status.status, turn);
        dk.physics.vel_ground.x = 30.0;
        while dk.status.status == turn {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            assert!(
                dk.physics.vel_ground.x >= 0.0,
                "{}",
                dk.physics.vel_ground.x
            );
        }
        assert_eq!(dk.facing, Facing::Left);
    }

    /// RE-474's N64 Training trace of the cargo: the walk, the turn and
    /// the throw each start on `anim_frame` 1; the turn lasts 11 frames
    /// and the grounded throw 39, while the wait does not play.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn donkey_cargo_setters_play_their_first_frame_as_the_n64s() {
        fn frames_in(dk: &mut Fighter, dummy: &mut Fighter) -> u32 {
            let start = dk.status.status;
            let mut n = 1;
            loop {
                press(dk, 0, 0);
                frame(dk, dummy);
                if dk.status.status != start {
                    return n;
                }
                n += 1;
                assert!(n < 100, "{start:?} never ends");
            }
        }
        let (mut dk, mut dummy) = donkey_cargo();
        press(&mut dk, 0, 40);
        frame(&mut dk, &mut dummy);
        assert!(matches!(
            dk.status.status,
            AnyStatus::Donkey(
                DonkeyStatus::ThrowFWalkSlow
                    | DonkeyStatus::ThrowFWalkMiddle
                    | DonkeyStatus::ThrowFWalkFast
            )
        ));
        assert_eq!(dk.status.anim_frame, 1.0, "the walk");

        let (mut dk, mut dummy) = donkey_cargo();
        press(&mut dk, 0, -100);
        frame(&mut dk, &mut dummy);
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFTurn)
        );
        assert_eq!(dk.status.anim_frame, 1.0, "the turn");
        assert_eq!(frames_in(&mut dk, &mut dummy), 11);

        let (mut dk, mut dummy) = donkey_cargo();
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        assert_eq!(dk.status.status, AnyStatus::Donkey(DonkeyStatus::ThrowFF));
        assert_eq!(dk.status.anim_frame, 1.0, "the throw");
        assert_eq!(frames_in(&mut dk, &mut dummy), 39);
    }

    /// `ftDonkeyThrowFKneeBendSetStatus`, `ftDonkeyThrowFJumpSetStatus` and
    /// `ftDonkeyThrowFLandingSetStatus` pass an animation speed of 0 and do
    /// not play: `anim_frame` holds 0 while `kneebend_anim_frame` and
    /// `landing_anim_frame` count. The N64 rows are the castle replay's
    /// (`ssb-rom` `castle_replays.rs`, `re474/dkc2.txt`); unit fighters
    /// carry Mario's physics, so this checks the clocks only.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn donkey_cargo_jump_holds_anim_frame_as_the_n64s() {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut dk, &mut dummy);
        to_catch_wait(&mut dk, &mut dummy);
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        while dk.status.status != AnyStatus::Donkey(DonkeyStatus::ThrowFWait) {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
        }
        let tap = ssb_engine::input::ControllerState {
            buttons: N64Buttons(N64Buttons::C_UP),
            ..Default::default()
        };
        dk.set_input(tap, true, false);
        frame(&mut dk, &mut dummy);
        let knee = AnyStatus::Donkey(DonkeyStatus::ThrowFKneeBend);
        let fall = AnyStatus::Donkey(DonkeyStatus::ThrowFFall);
        assert_eq!(dk.status.status, knee);
        let mut knee_frames = 1.0;
        while dk.status.status == knee {
            assert_eq!(dk.status.anim_frame, 0.0, "the jumpsquat");
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            knee_frames += 1.0;
        }
        assert_eq!(knee_frames - 1.0, dk.attributes.kneebend_anim_length);
        assert_eq!(dk.status.status, fall);
        for _ in 0..4 {
            assert_eq!(dk.status.anim_frame, 0.0, "the rise");
            assert_eq!(dk.status.clock, 0.0);
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
        }
        // The landing lasts one frame (`landing_anim_frame <= 4.0F`).
        dk.physics.vel_air.y = THROWFFALL_SKIPLANDING_VEL_Y_MAX - 1.0;
        assert!(on_landing(&mut dk, 0.0));
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFLanding)
        );
        assert_eq!(dk.status.timing.anim_speed, 0.0);
        status::update(&mut dk);
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFWait)
        );
    }

    /// `ftDonkeyThrowFFSetStatus`: the grounded throw passes
    /// `FTSTATUS_PRESERVE_NONE`, the aerial one `FTSTATUS_PRESERVE_FASTFALL`.
    #[test]
    fn only_the_aerial_cargo_throw_keeps_the_fast_fall() {
        for ground in [true, false] {
            let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
            if !ground {
                dk.become_airborne();
            }
            dk.physics.is_fastfall = true;
            set_donkey_throwff(&mut dk, false);
            assert_eq!(dk.physics.is_fastfall, !ground, "ground={ground}");
        }
    }

    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn mashing_out_of_the_shoulder_knocks_both_back() {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut dk, &mut dummy);
        to_catch_wait(&mut dk, &mut dummy);
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        for _ in 0..30 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
        }
        assert_eq!(dummy.status.status, Status::Shouldered);
        for i in 0..40 {
            press(&mut dk, 0, 0);
            let button = if i % 2 == 0 { N64Buttons::A } else { 0 };
            press(&mut dummy, button, 0);
            frame(&mut dk, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
        }
        assert_eq!(dummy.grab.capture, None);
        assert_eq!(dk.grab.catch, None);
        assert!(dummy.hitstun > 0);
        assert!(dk.hitstun > 0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn cargo_keeps_a_light_hit_and_drops_on_a_strong_hit() {
        let mut dk = grounded(FighterKind::Donkey, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut dk, &mut dummy);
        to_catch_wait(&mut dk, &mut dummy);
        press(&mut dk, N64Buttons::A, 0);
        frame(&mut dk, &mut dummy);
        for _ in 0..30 {
            press(&mut dk, 0, 0);
            frame(&mut dk, &mut dummy);
            if dk.status.status == AnyStatus::Donkey(DonkeyStatus::ThrowFWait) {
                break;
            }
        }
        let mut hit = Hitbox {
            damage: 2,
            radius: 100.0,
            offset: Vec3::ZERO,
            angle: 45,
            kb_scale: 5,
            kb_weight: 0,
            kb_base: 0,
            element: crate::combat::Element::Normal,
            shield_damage: 0,
        };
        assert!(attack::apply_hitbox_at(&hit, dk.pos, 9, &mut dk).registered());
        assert_eq!(
            dk.status.status,
            AnyStatus::Donkey(DonkeyStatus::ThrowFDamage)
        );
        assert_eq!(dk.grab.catch, Some(dummy.port));

        hit.damage = 20;
        hit.kb_scale = 200;
        hit.kb_base = 100;
        assert!(attack::apply_hitbox_at(&hit, dk.pos, 9, &mut dk).registered());
        exchange(&mut dk, &mut dummy);
        assert_eq!(dk.grab.catch, None);
        assert_eq!(dummy.grab.capture, None);
        assert!(dummy.hitstun > 0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn walking_off_an_edge_while_holding_drops_the_hold() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        release_on_edge(&mut mario);
        exchange(&mut mario, &mut dummy);
        assert_eq!(mario.status.status, Status::Fall);
        assert_eq!(dummy.grab.capture, None);
        assert_eq!(dummy.status.status, Status::Wait);
    }

    #[test]
    fn thrown_tables_follow_the_attribute_arrays() {
        use FighterKind::*;
        assert_eq!(
            thrown_status(Mario, Fox, true),
            (Some(Status::ThrownMarioBStart), Status::ThrownMarioB)
        );
        assert_eq!(
            thrown_status(Donkey, Mario, false),
            (Some(Status::ThrownDonkeyF), Status::Shouldered)
        );
        assert_eq!(thrown_status(Fox, Fox, false), (None, Status::ThrownFoxF));
        assert_eq!(
            thrown_status(Fox, Donkey, false),
            (Some(Status::ThrownFoxFStart), Status::ThrownCommon)
        );
        assert_eq!(
            thrown_status(Fox, Samus, false),
            (Some(Status::ThrownFoxFStart), Status::ThrownFoxF)
        );
        assert_eq!(
            thrown_status(Fox, Mario, true),
            (None, Status::ThrownCommon)
        );
        assert_eq!(thrown_status(Fox, Purin, true), (None, Status::ThrownFoxB));
    }

    /// A third party's hit on a held fighter: `ftParamGetCapturedDamage`
    /// halves it, and `ftCommonDamageCheckCaptureKeepHold` keeps the hold
    /// while the queued damage stays under 6.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_light_hit_on_a_held_fighter_keeps_the_hold() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        let hit = Hitbox {
            damage: 9,
            offset: Vec3::ZERO,
            radius: 80.0,
            angle: 361,
            kb_scale: 100,
            kb_weight: 0,
            kb_base: 10,
            element: crate::combat::Element::Normal,
            shield_damage: 0,
        };
        let outcome = attack::apply_hitbox_at(&hit, dummy.pos, 9, &mut dummy);
        assert_eq!(outcome, attack::HitOutcome::Damaged);
        // (9 * 0.5 + 0.999) as i32 == 5, below the release threshold.
        assert_eq!(dummy.damage, 5);
        assert_eq!(dummy.status.status, Status::CaptureWait);
        assert_eq!(dummy.grab.capture, Some(0));
        exchange(&mut dummy, &mut mario);
        assert_eq!(mario.grab.catch, Some(1));
        assert_eq!(mario.status.status, Status::CatchWait);
    }

    /// At 6 or more queued damage the held fighter takes its normal damage
    /// status and the catcher loses its grip with
    /// `dFTCommonThrownNoDamageKnockback` (20 base knockback, no damage).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_strong_hit_on_a_held_fighter_breaks_the_hold() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        let facing = mario.facing;
        let hit = Hitbox {
            damage: 12,
            offset: Vec3::ZERO,
            radius: 80.0,
            angle: 361,
            kb_scale: 100,
            kb_weight: 0,
            kb_base: 10,
            element: crate::combat::Element::Normal,
            shield_damage: 0,
        };
        let outcome = attack::apply_hitbox_at(&hit, dummy.pos, 9, &mut dummy);
        assert_eq!(outcome, attack::HitOutcome::Damaged);
        assert_eq!(dummy.damage, 6);
        assert_eq!(dummy.grab.capture, None);
        assert!(!is_held(dummy.status.status));
        exchange(&mut dummy, &mut mario);
        assert_eq!(mario.grab.catch, None);
        assert_eq!(mario.damage, 0, "the catcher's release deals no damage");
        // 20 knockback -> 10.7 hitstun frames -> level 0, grounded.
        assert_eq!(mario.status.status, Status::DamageN1);
        assert_eq!(mario.facing, facing, "lr = fp->lr keeps the facing");
        assert!(
            mario.physics.vel_knockback.x * facing.sign() < 0.0,
            "pushed backwards"
        );
    }

    /// `ftMainSearchFighterAttack` skips `capture_gobj`: Mario's back-throw
    /// swing hits a bystander but never the fighter he is holding.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn mario_back_throw_swing_hits_a_bystander_but_not_the_held_fighter() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        // Without a skeleton, joint 10 falls back to the root and the swing
        // sits 120 units in front of Mario; the held fighter hangs at the
        // root, well inside the same box.
        let mut bystander = grounded(FighterKind::Fox, 2, 260.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        press(&mut mario, 0, -60);
        frame(&mut mario, &mut dummy);
        assert_eq!(mario.status.status, Status::ThrowB);
        let mut bystander_hit_at = None;
        for _ in 0..60 {
            press(&mut mario, 0, 0);
            press(&mut bystander, 0, 0);
            frame(&mut mario, &mut dummy);
            if dummy.grab.capture.is_none() {
                break;
            }
            let before = bystander.damage;
            crate::combat::resolve_frame(&mut [&mut mario, &mut dummy, &mut bystander]);
            if bystander.damage != before && bystander_hit_at.is_none() {
                bystander_hit_at = Some(mario.status.anim_frame);
            }
            assert_eq!(dummy.damage, 0, "the held fighter is never swung into");
        }
        let at = bystander_hit_at.expect("the swing reaches the bystander");
        assert!((18.0..46.0).contains(&at), "hit on frame {at}");
        assert_eq!(bystander.damage, 10);
        // The throw itself still lands on the held fighter.
        assert_eq!(dummy.damage, 16);
        // The bystander hit and the throw share Mario's `ThrowB` motion, so
        // the queue holds that one motion once.
        assert_eq!(mario.stale.next, 1);
        assert_eq!(mario.stale.entries[0].0, MotionAttackId::ThrowB);
    }

    fn strong_hit(damage: i32) -> crate::attack::Hitbox {
        crate::attack::Hitbox {
            damage,
            kb_base: 120,
            kb_scale: 100,
            ..*crate::weapon::MARIO_FIREBALL_HITBOX
        }
    }

    /// `ftCommonDamageUpdateMain` with both sides of a grab hit in one frame:
    /// neither resists, so the held fighter first takes its catcher's
    /// `throw_desc[1]` (`ftCommonThrownUpdateDamageStats`), the grip drops
    /// on both sides, and each enters its own damage status. The result is
    /// the same whichever fighter's `ftMainProcParams` runs first.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_catcher_and_its_held_fighter_hit_together_both_fly() {
        for held_first in [false, true] {
            let mut mario = grounded(FighterKind::Mario, 0, 0.0);
            let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
            grab(&mut mario, &mut dummy);
            to_catch_wait(&mut mario, &mut dummy);
            let desc = mario.grab.throw_desc.map_or(MARIO_CATCH[1], |d| d[1]);
            let throw = crate::stale::staled_damage(&mario, desc.damage);
            let lr = 1.0;
            let at = mario.pos;
            assert!(crate::combat::direct_hit(
                &mut mario,
                strong_hit(20),
                at,
                lr,
                9,
                crate::combat::DamageBy::World,
            ));
            // Held fighters take half (`ftParamGetCapturedDamage`): 4 < 6
            // keeps the hold (`ftCommonDamageCheckCaptureKeepHold`).
            assert!(crate::combat::direct_hit(
                &mut dummy,
                strong_hit(8),
                at,
                lr,
                9,
                crate::combat::DamageBy::World,
            ));
            assert_eq!(dummy.hits.damage_queue, 4);
            if held_first {
                crate::combat::finish_frame(&mut [&mut dummy, &mut mario]);
            } else {
                crate::combat::finish_frame(&mut [&mut mario, &mut dummy]);
            }
            assert_eq!(mario.grab.catch, None, "held_first={held_first}");
            assert_eq!(dummy.grab.capture, None);
            assert!(mario.hitstun > 0 && dummy.hitstun > 0);
            assert!(!matches!(
                mario.status.status,
                AnyStatus::Common(Status::CatchWait)
            ));
            assert!(!matches!(
                dummy.status.status,
                AnyStatus::Common(Status::CaptureWait)
            ));
            assert_eq!(mario.damage, 20);
            assert_eq!(i32::from(dummy.damage), 4 + throw);
        }
    }

    /// The held side alone: a light hit keeps the hold and freezes the
    /// catcher for the hit's hitlag in the same frame
    /// (`grab_fp->hitlag_tics = ftParamGetHitLag(...)`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_light_hit_on_the_held_fighter_freezes_its_catcher_at_once() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        let at = mario.pos;
        assert!(crate::combat::direct_hit(
            &mut dummy,
            strong_hit(8),
            at,
            1.0,
            9,
            crate::combat::DamageBy::World,
        ));
        crate::combat::finish_frame(&mut [&mut mario, &mut dummy]);
        assert_eq!(mario.grab.catch, Some(1));
        assert_eq!(dummy.grab.capture, Some(0));
        let lag = crate::combat::hitlag_frames(4, mario.status.status, 1.0);
        assert!(lag > 0);
        assert_eq!(mario.hitlag, lag);
        assert_eq!(dummy.hitlag, lag);
    }

    /// Fox's back throw makes two boxes on joint 20 for frames 11..19. On
    /// release, the thrown body's `SetDamageThrown` box (6) also lands.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn fox_back_throw_swing_hits_a_bystander() {
        let mut fox = grounded(FighterKind::Fox, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        let mut bystander = grounded(FighterKind::Mario, 2, -100.0);
        grab(&mut fox, &mut dummy);
        to_catch_wait(&mut fox, &mut dummy);
        press(&mut fox, 0, -60);
        frame(&mut fox, &mut dummy);
        assert_eq!(fox.status.status, Status::ThrowB);
        for _ in 0..30 {
            press(&mut fox, 0, 0);
            frame(&mut fox, &mut dummy);
            crate::combat::resolve_frame(&mut [&mut fox, &mut dummy, &mut bystander]);
        }
        assert_eq!(bystander.damage, 10 + 6);
        assert_eq!(bystander.damage_player, Some(0));
    }

    /// A second back throw of the same fighter is staled by the first:
    /// `ftParamGetStaledDamage(16) == (16 * 0.75 + 0.999) as i32 == 12`.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_repeated_throw_is_staled() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        let throw_back = |mario: &mut Fighter, dummy: &mut Fighter| {
            grab(mario, dummy);
            to_catch_wait(mario, dummy);
            press(mario, 0, -60);
            frame(mario, dummy);
            for _ in 0..60 {
                press(mario, 0, 0);
                frame(mario, dummy);
                if dummy.grab.capture.is_none() {
                    break;
                }
            }
        };
        throw_back(&mut mario, &mut dummy);
        assert_eq!(dummy.damage, 16);
        let (stale, motion) = (mario.stale, mario.motion);
        let counts = mario.stats.counts.clone();
        mario = grounded(FighterKind::Mario, 0, 0.0);
        mario.stale = stale;
        mario.motion = motion;
        // The same battle: the second throw's motion count follows the
        // first's (`gFTManagerMotionCount`).
        mario.stats.counts = counts;
        dummy = grounded(FighterKind::Mario, 1, 150.0);
        throw_back(&mut mario, &mut dummy);
        assert_eq!(dummy.damage, 12);
    }

    /// The unit rows and origin of `ft` joint 28 (Mario's hand) on How to
    /// Play's N64 frames, composed from the RDRAM `DObj`s (RE-472), at
    /// Mario's TopN scale.
    fn hand(rows: [[f32; 3]; 3], origin: [f32; 3]) -> JointTransform {
        let axis = |r: [f32; 3]| Vec3::new(r[0], r[1], r[2]) * 1.12;
        JointTransform {
            axes: [axis(rows[0]), axis(rows[1]), axis(rows[2])],
            origin: Vec3::new(origin[0], origin[1], origin[2]),
        }
    }

    /// RE-472, How to Play frame 3274: `func_ovl0_800C9A38` takes the
    /// scale off the hand's axes, so Luigi's child offset is scaled by his
    /// own size alone and he stands at x 374.95, not 381.15.
    #[test]
    fn a_caught_fighters_offset_is_not_scaled_by_its_catcher() {
        let (s, c) = (
            ssb_engine::math::sin_cos(core::f32::consts::FRAC_PI_2 + 3.140_625).0,
            ssb_engine::math::sin_cos(core::f32::consts::FRAC_PI_2 + 3.140_625).1,
        );
        let mut catcher = grounded(FighterKind::Mario, 0, 104.91);
        let joint = hand(
            [[c, 0.0, -s], [0.0, 1.0, 0.0], [s, 0.0, c]],
            [323.31, 229.2, 33.0],
        );
        catcher.grab.anchor = Some(joint.origin);
        // The runtime hands over `func_ovl0_800C9A38`'s unscaled matrix
        // (`slope_contour::unscaled_world`, RE-511).
        catcher.grab.anchor_transform = Some(JointTransform {
            axes: held_root_axes(joint),
            origin: joint.origin,
        });
        let mut held = grounded(FighterKind::Luigi, 1, 0.0);
        held.attributes.size = 1.12;
        capture_pulled(&mut held, catcher.port, holder_of(&catcher));
        held.grab.held_child_offset = Some(Vec3::new(0.0, 210.0, 46.1111));
        refresh_held_attachment(&mut held);
        assert!((held.pos.x - 374.95).abs() < 0.02, "{:?}", held.pos);
    }

    /// RE-472, How to Play frame 3348: Mario's forward throw releases Luigi
    /// from the hand this frame's play has posed, and
    /// `ftCommonThrownReleaseFighterLoseGrip` drops his TopN to his
    /// `joints[4]` (last posed 60 units under TopN) less 300; the release
    /// then sweeps the map from Mario.
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    #[test]
    fn a_thrown_fighter_drops_from_its_joint_4_under_the_hand_it_left() {
        let before = hand(
            [
                [0.38425, -0.92304, -0.01875],
                [0.92276, 0.38462, -0.02409],
                [0.02945, -0.00804, 0.99953],
            ],
            [470.4531, 289.0762, -80.7397],
        );
        let now = hand(
            [
                [0.35473, -0.92304, 0.14888],
                [0.84284, 0.38462, 0.37641],
                [-0.40471, -0.00804, 0.91441],
            ],
            [540.1672, 309.0349, 48.49],
        );
        let mut catcher = grounded(FighterKind::Mario, 0, 104.91);
        catcher.pos.y = -6.0;
        catcher.grab.catch = Some(1);
        let mut held = grounded(FighterKind::Luigi, 1, 0.0);
        held.attributes.size = 1.12;
        held.situation = Situation::Air;
        held.floor = None;
        held.status.status = Status::ThrownCommon.into();
        held.grab.capture = Some(0);
        held.grab.held_child_offset = Some(Vec3::ZERO);
        // Luigi's last sample: TopN at the hand he hung from, joint 4 below.
        let top = JointTransform {
            axes: held_collision_axes(before).map(|a| a * 1.12),
            origin: before.origin,
        };
        held.joint_transforms[0] = Some(top);
        held.joint_transforms[4] = Some(JointTransform {
            axes: top.axes,
            origin: top.point(Vec3::new(0.0, -60.0, 0.0)),
        });
        catcher.grab.anchor = Some(now.origin);
        catcher.grab.anchor_transform = Some(now);
        release_thrown(&mut catcher, -1.0);
        exchange(&mut catcher, &mut held);
        // `mpCommonSetFighterAir` zeroes TopN's depth after the drop.
        let want = Vec3::new(483.53, 283.19 - 300.0, 0.0);
        assert!((held.pos - want).length() < 0.2, "{:?}", held.pos);
        assert_eq!(held.grab.release_sweep, Some((catcher.pos, catcher.coll)));
        assert!(held.grab.capture.is_none());
    }

    // -----------------------------------------------------------------------
    // Grab audit: `ftMainSetStatus` clears `is_catchstatus` and
    // `capture_immune_mask` on every status change (ftmain.c:4505, 4522).
    // -----------------------------------------------------------------------

    /// Whether common grabs miss `f` (`capture_immune_mask & COMMON`).
    fn immune(f: &Fighter) -> bool {
        f.grab.capture_immune_mask & catch_kind::COMMON != 0
    }

    fn light_hit() -> Hitbox {
        Hitbox {
            damage: 9,
            offset: Vec3::ZERO,
            radius: 80.0,
            angle: 361,
            kb_scale: 100,
            kb_weight: 0,
            kb_base: 10,
            element: crate::combat::Element::Normal,
            shield_damage: 0,
        }
    }

    /// Z held, then Z + A: `Catch`'s first frame.
    fn start_catch(a: &mut Fighter, b: &mut Fighter) {
        press(a, N64Buttons::Z, 0);
        tick(a);
        press(a, N64Buttons::Z | N64Buttons::A, 0);
        press(b, 0, 0);
        frame(a, b);
        assert_eq!(a.status.status, Status::Catch, "{:?}", a.kind);
    }

    /// Ticks `f` with no input until it stands in `Wait`.
    fn settle(f: &mut Fighter, other: &mut Fighter) {
        for _ in 0..900 {
            if f.status.status == Status::Wait && other.status.status == Status::Wait {
                return;
            }
            press(f, 0, 0);
            press(other, 0, 0);
            tick(f);
            exchange(f, other);
            tick(other);
            exchange(other, f);
        }
        panic!(
            "{:?} {:?} / {:?} {:?} never settled",
            f.kind, f.status.status, other.kind, other.status.status
        );
    }

    /// `attacker` jabs `victim` from up close: whether the jab deals damage.
    fn jab_lands(attacker: &mut Fighter, victim: &mut Fighter) -> bool {
        victim.pos = attacker.pos + Vec3::new(90.0 * attacker.facing.sign(), 0.0, 0.0);
        victim.facing = attacker.facing.flipped();
        let before = victim.damage;
        for i in 0..20 {
            let a = if i == 0 { N64Buttons::A } else { 0 };
            press(attacker, a, 0);
            press(victim, 0, 0);
            tick(attacker);
            tick(victim);
            crate::combat::resolve_frame(&mut [&mut *attacker, &mut *victim]);
            if victim.damage != before {
                return true;
            }
        }
        false
    }

    /// Mario's whiffed `Catch`, hit out of on its third frame: the damage
    /// status clears `is_catchstatus`, so Mario's attacks land again.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_catch_hit_out_of_leaves_no_catch_status() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 900.0);
        start_catch(&mut mario, &mut dummy);
        for _ in 0..2 {
            press(&mut mario, 0, 0);
            press(&mut dummy, 0, 0);
            frame(&mut mario, &mut dummy);
        }
        assert_eq!(mario.status.status, Status::Catch);
        let at = mario.pos + Vec3::new(100.0, 0.0, 0.0);
        assert!(crate::combat::direct_hit(
            &mut mario,
            light_hit(),
            at,
            -1.0,
            9,
            crate::combat::DamageBy::World,
        ));
        crate::combat::finish_frame(&mut [&mut mario]);
        assert_ne!(mario.status.status, Status::Catch);
        assert!(!mario.grab.is_catchstatus, "{:?}", mario.status.status);
        assert!(!immune(&mario));
        settle(&mut mario, &mut dummy);
        assert!(jab_lands(&mut mario, &mut dummy), "Mario's jab never lands");
    }

    /// `ftCommonCatchProcMap`'s `ftCommonCatchCaptureSetStatusRelease`:
    /// walking off an edge mid-`Catch` falls with no catch status, and a
    /// catcher that was holding is grabbable again.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn a_ledge_fall_mid_catch_leaves_no_catch_status_or_immunity() {
        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 900.0);
        start_catch(&mut mario, &mut dummy);
        press(&mut mario, 0, 0);
        frame(&mut mario, &mut dummy);
        mario.floor = None;
        assert!(on_ground_lost(&mut mario));
        assert_eq!(mario.status.status, Status::Fall);
        assert!(!mario.grab.is_catchstatus);
        assert!(!crate::combat::is_catchstatus(&mario));
        assert!(!immune(&mario));

        let mut mario = grounded(FighterKind::Mario, 0, 0.0);
        let mut dummy = grounded(FighterKind::Mario, 1, 150.0);
        grab(&mut mario, &mut dummy);
        to_catch_wait(&mut mario, &mut dummy);
        mario.floor = None;
        assert!(on_ground_lost(&mut mario));
        exchange(&mut mario, &mut dummy);
        assert_eq!(mario.status.status, Status::Fall);
        assert!(!mario.grab.is_catchstatus);
        assert!(!immune(&mario), "the dropped catcher is grabbable");
        assert!(!immune(&dummy), "the dropped fighter is grabbable");
    }

    /// Every playable fighter grabs on its catch box's first frame, throws,
    /// and afterwards both fighters can be grabbed and hit again.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn every_fighter_grab_throw_then_regrab_and_hit() {
        for &kind in FighterKind::PLAYABLE {
            let mut catcher = grounded(kind, 0, 0.0);
            let mut held = grounded(FighterKind::Mario, 1, 150.0);
            held.facing = Facing::Left;
            start_catch(&mut catcher, &mut held);
            let window = catch_coll_frames(kind);
            let mut caught_at = None;
            for _ in 0..60 {
                let clock = catcher.status.clock;
                press(&mut catcher, 0, 0);
                press(&mut held, 0, 0);
                frame(&mut catcher, &mut held);
                if catcher.grab.catch.is_some() {
                    caught_at = Some(clock + 1.0);
                    break;
                }
            }
            let at = caught_at.unwrap_or_else(|| panic!("{kind:?} never grabbed"));
            assert!(
                window.contains(&at),
                "{kind:?} caught at {at}, window {window:?}"
            );
            to_catch_wait(&mut catcher, &mut held);
            // Kirby's suplex rises and falls by its figatree's root motion,
            // which a host test has no skeleton for: Kirby throws back.
            let back = crate::kirby::is_kirby(kind);
            for _ in 0..200 {
                if back {
                    let stick = (-80.0 * catcher.facing.sign()) as i8;
                    press(&mut catcher, 0, stick);
                } else {
                    press(&mut catcher, N64Buttons::A, 0);
                }
                press(&mut held, 0, 0);
                frame(&mut catcher, &mut held);
                press(&mut catcher, 0, 0);
                frame(&mut catcher, &mut held);
                if held.grab.capture.is_none() && catcher.grab.catch.is_none() {
                    break;
                }
            }
            assert!(held.grab.capture.is_none(), "{kind:?}: never released");
            assert!(held.damage > 0, "{kind:?}: the throw dealt no damage");
            settle(&mut catcher, &mut held);
            assert!(!catcher.grab.is_catchstatus, "{kind:?}");
            assert!(!immune(&catcher), "{kind:?}: catcher stays immune");
            assert!(!immune(&held), "{kind:?}: thrown fighter stays immune");
            // Re-grab, from the front.
            held.pos = catcher.pos + Vec3::new(150.0 * catcher.facing.sign(), 0.0, 0.0);
            held.facing = catcher.facing.flipped();
            start_catch(&mut catcher, &mut held);
            for _ in 0..60 {
                press(&mut catcher, 0, 0);
                press(&mut held, 0, 0);
                frame(&mut catcher, &mut held);
                if catcher.grab.catch.is_some() {
                    break;
                }
            }
            assert_eq!(catcher.grab.catch, Some(1), "{kind:?}: no re-grab");
            // Hit out of the hold: both fighters take damage statuses.
            let at = held.pos;
            assert!(crate::combat::direct_hit(
                &mut catcher,
                light_hit(),
                at,
                1.0,
                9,
                crate::combat::DamageBy::World,
            ));
            crate::combat::finish_frame(&mut [&mut catcher, &mut held]);
            exchange(&mut catcher, &mut held);
            exchange(&mut held, &mut catcher);
            settle(&mut catcher, &mut held);
            assert!(!catcher.grab.is_catchstatus, "{kind:?}");
            assert!(!immune(&catcher) && !immune(&held), "{kind:?}");
            assert!(
                jab_lands(&mut catcher, &mut held),
                "{kind:?}: jab never lands"
            );
            settle(&mut catcher, &mut held);
            assert!(
                jab_lands(&mut held, &mut catcher),
                "{kind:?}: held's jab never lands"
            );
        }
    }

    /// `ftMainProcSearchCatch` in link order, then the exchanges, as the
    /// match loop runs them.
    fn search_in_order(fs: &mut [&mut Fighter]) {
        let n = fs.len();
        for i in 0..n {
            let caught = {
                let others = fs
                    .iter()
                    .enumerate()
                    .filter(|&(j, _)| j != i)
                    .map(|(_, f)| &**f);
                nearest_catch(fs[i], others, TeamRules::FREE_FOR_ALL)
            };
            let Some(j) = caught.and_then(|port| fs.iter().position(|f| f.port == port)) else {
                continue;
            };
            let (lo, hi) = fs.split_at_mut(i.max(j));
            let (catcher, other) = if i < j {
                (&mut *lo[i], &mut *hi[0])
            } else {
                (&mut *hi[0], &mut *lo[j])
            };
            search_catch(catcher, other, TeamRules::FREE_FOR_ALL);
        }
        for i in 0..n {
            for j in 0..n {
                if i != j && partner(fs[i]) == Some(fs[j].port) {
                    let (lo, hi) = fs.split_at_mut(i.max(j));
                    let (a, b) = if i < j {
                        (&mut *lo[i], &mut *hi[0])
                    } else {
                        (&mut *hi[0], &mut *lo[j])
                    };
                    exchange(a, b);
                }
            }
        }
    }

    /// `ftMainProcSearchCatch` runs `proc_catch` and `proc_capture` inside
    /// each fighter's search: a fighter grabbed earlier in the frame is in
    /// `CapturePulled` (no catch status, immune) when the later fighters
    /// search. Two catchers never share one victim, and a victim never
    /// grabs on the frame it is grabbed.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn same_frame_catches_take_one_victim_once() {
        let at_catch = |kind, port, x: f32, facing| {
            let mut f = grounded(kind, port, x);
            f.facing = facing;
            set_catch(&mut f);
            // Into the catch box's first frame.
            while !catch_coll_frames(f.kind).contains(&f.status.clock) {
                status::play_anim(&mut f);
            }
            f
        };
        // Two catchers, one victim between them.
        let mut a = at_catch(FighterKind::Mario, 0, 0.0, Facing::Right);
        let mut b = grounded(FighterKind::Mario, 1, 150.0);
        let mut c = at_catch(FighterKind::Mario, 2, 300.0, Facing::Left);
        search_in_order(&mut [&mut a, &mut b, &mut c]);
        let holders = [a.grab.catch, c.grab.catch].iter().flatten().count();
        assert_eq!(holders, 1, "a {:?} c {:?}", a.grab.catch, c.grab.catch);
        assert_eq!(a.grab.catch, Some(1), "the first in link order wins");
        assert_ne!(c.status.status, Status::CatchPull);
        assert_eq!(b.grab.capture, Some(0));

        // A chain: a grabs b while b's own box touches c.
        let mut a = at_catch(FighterKind::Mario, 0, 0.0, Facing::Right);
        let mut b = at_catch(FighterKind::Mario, 1, 150.0, Facing::Right);
        let mut c = grounded(FighterKind::Mario, 2, 300.0);
        search_in_order(&mut [&mut a, &mut b, &mut c]);
        assert_eq!(a.grab.catch, Some(1));
        assert_eq!(b.grab.capture, Some(0));
        assert_eq!(b.grab.catch, None, "b was grabbed before its search");
        assert!(c.grab.capture.is_none());
        assert_eq!(c.status.status, Status::Wait);

        // Face to face, same frame: one catch.
        let mut a = at_catch(FighterKind::Mario, 0, 0.0, Facing::Right);
        let mut b = at_catch(FighterKind::Mario, 1, 150.0, Facing::Left);
        search_in_order(&mut [&mut a, &mut b]);
        assert_eq!(a.grab.catch, Some(1));
        assert_eq!(b.grab.catch, None);
        assert_eq!(b.status.status, Status::CapturePulled);
    }

    /// Every grab release that hits the fighter runs
    /// `ftCommonDamageInitDamageVars`, so Smash DI is armed
    /// (`ftcommonthrown2.c:165/248/285`, `ftcommoncapture.c:30/61`).
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn every_grab_damage_entry_sets_smash_di() {
        let catcher = Fighter::new(FighterKind::Mario, 0, 4);
        let staled = StaledThrow::of(&catcher, 8);
        let hit = desc(None, 8, 45, 100, 0, 60);
        let events = [
            GrabEvent::Release {
                lr: 1.0,
                script_id: None,
                desc: hit,
                shield_catch: false,
                staled,
            },
            GrabEvent::DamageRelease {
                desc: hit,
                shield_catch: false,
                staled,
            },
            GrabEvent::CaptureHitRelease,
            GrabEvent::BreakoutKnockback,
            GrabEvent::KirbyBreakout,
        ];
        for event in events {
            let mut from = Fighter::new(FighterKind::Mario, 0, 4);
            let mut to = Fighter::new(FighterKind::Mario, 1, 4);
            to.become_airborne();
            to.grab.holder = Some(holder_of(&from));
            to.grab.catch = Some(0);
            assert!(!to.is_smash_di);
            deliver(event, &mut from, &mut to);
            assert!(to.is_smash_di, "{event:?}");
        }
    }
}
