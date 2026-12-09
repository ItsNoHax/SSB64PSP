//! The item system: `itmanager.c`, `itmain.c`, `itprocess.c` and `itmap.c`,
//! with the two fighter items, Ness's PK Fire flame (`itnesspkfire.c`,
//! [`pk_fire`]) and Link's Bomb (`itlinkbomb.c`, [`link_bomb`]), and the
//! stage items Peach's Castle's Bumper (`itgbumper.c`, [`gbumper`]),
//! Mushroom Kingdom's POW Block (`itpowerblock.c`, [`power_block`]) and its
//! Piranha Plants (`itpakkun.c`, [`pakkun`]), and Saffron's five Pokémon
//! ([`monsters`]), plus the light containers Egg and Capsule ([`container`]),
//! the consumed utilities ([`utility`]) and the throwable ones: the
//! Motion-Sensor Bomb ([`msbomb`]), the Bob-omb ([`bombhei`]), the Bumper
//! ([`nbumper`]), both Shells ([`shell`]) and the Poké Ball ([`mball`])
//! with its thirteen Pokémon ([`mmonster`]).
//!
//! [`ItemPool`] is `gITManagerStructsAllocFree` and the item GObj link: 16
//! structs (`ITEM_ALLOC_MAX`), handed out last-freed first, and a creation
//! ordered list that every search walks. Each item runs the source's three
//! processes in their priorities:
//!
//! * `itProcessProcItemMain` ([`ItemPool::tick`], priority 3): hitlag, the
//!   status's `proc_update`, the pickup clock, movement, the map bounds,
//!   `proc_map`, and the attack positions and records.
//! * `itProcessProcSearchHitAll` ([`ItemPool::search_hurt`], priority 1):
//!   fighter attacks, other items' attacks and weapons against this item's
//!   damage collision.
//! * `itProcessProcHitCollisions` ([`ItemPool::resolve`], priority 0): the
//!   frame's damage, hit, shield/hop, set-off and reflection callbacks.
//!
//! The fighter side of `ftMainProcSearchHitAll` for items is
//! `ftMainSearchHitItem` ([`ItemPool::search_fighter`]).
//!
//! Fighters and the pool never hold references to each other. A fighter
//! asks for item work with [`ItemRequest`]s, which the pool applies with
//! [`ItemPool::take_requests`] right after that fighter's callbacks, as the
//! source's direct calls land inside them; the pool publishes what a
//! fighter's pickup search reads ([`ItemPool::publish`]) and the owners'
//! positions ([`ItemPool::observe_owner`]); and [`ItemPool::sync_owner`]
//! clears a fighter's hand when its item leaves it from the item's side.
//! Attack-record victims use [`ITEM_RECORD_BASE`] plus the struct index, as
//! the source keys records by `GObj` pointer, which a new item reuses too.
//!
//! Stage controllers make their items through [`crate::stage::StageItems`],
//! which the pool implements, and the items' calls back into the stage are
//! queued as [`StageItemEvent`]s ([`ItemPool::take_stage_events`]). The POW
//! Block and the Piranha Plants read their own `DObj` animation (a root
//! clock that ends, a translation it writes), which the runtime plays
//! through the [`ItemAnims`] port.
//!
//! Normal containers have spin, spawn/break/explosion effects and switch
//! gates. Colour animations, sounds and pickup arrows remain; `hidden`
//! keeps the despawn flash, which is display state.

use ssb_engine::math::{Vec2, Vec3};
use ssb_engine::memory::{FreeOrder, Handle, ObjectPool};

use crate::colanim::{ColAnim, ColAnimId};
use crate::combat::{AttackState, Element, HitStatus};
use crate::fighter::Fighter;
use crate::ground::{BodyColl, FloorState};
use crate::stale::MotionAttackId;
use crate::status::BlastZone;
use crate::weapon::MapSurface;

pub mod bombhei;
pub mod container;
pub mod equipment;
pub mod gbumper;
mod hit;
pub mod normal;
pub(crate) use hit::{damage_spark, queue_damage, touches_damage_coll, Attacker, Knock};
#[cfg(test)]
mod heavy_tests;
pub mod link_bomb;
mod map;
pub use map::set_explain;
pub mod mball;
pub mod mmonster;
#[cfg(test)]
mod mmonster_tests;
pub mod monsters;
pub mod msbomb;
pub mod nbumper;
pub mod pakkun;
pub mod pk_fire;
pub mod power_block;
pub mod shell;
#[cfg(test)]
mod stage_tests;
pub mod target;
pub mod tarubomb;
#[cfg(test)]
mod tarubomb_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod throwable_tests;
pub mod utility;
#[cfg(test)]
mod utility_tests;

/// `TableId::ItemAttributes`: every item's `ITAttributes` as
/// `ssb_tablegen::item_attributes::WORDS` words, in `ITEMS` order (ROM data
/// from the pack; zeros in a stub build).
static ATTRIBUTE_WORDS: ssb_tables::Table<[[i32; 43]; 45]> =
    ssb_tables::Table::new(ssb_tables::TableId::ItemAttributes);

/// Record `i` of [`ATTRIBUTE_WORDS`], decoded. Run once per static
/// ([`ssb_tables::Decoded`]); items keep a `&'static` to the result.
fn decode_attributes(i: usize) -> ItemAttributes {
    let w = &ATTRIBUTE_WORDS[i];
    let f = |at: usize| w[at] as f32;
    let v = |at: usize| Vec3::new(f(at), f(at + 1), f(at + 2));
    const TYPES: [ItemType; 7] = [
        ItemType::Damage,
        ItemType::Swing,
        ItemType::Shoot,
        ItemType::Throw,
        ItemType::Touch,
        ItemType::Consume,
        ItemType::Fighter,
    ];
    ItemAttributes {
        is_give_hitlag: w[0] != 0,
        is_display_colanim: w[1] != 0,
        weight: if w[2] != 0 {
            ItemWeight::Light
        } else {
            ItemWeight::Heavy
        },
        attack_offsets: [v(3), v(6)],
        damage_coll_offset: v(9),
        damage_coll_size: v(12),
        map_coll: BodyColl {
            top: f(15),
            center: f(16),
            bottom: f(17),
            width: f(18),
        },
        size: f(19),
        angle: w[20],
        kb_scale: w[21],
        damage: w[22],
        element: Element::from_raw(w[23] as u32),
        kb_weight: w[24],
        shield_damage: w[25],
        attack_count: w[26] as usize,
        can_setoff: w[27] != 0,
        priority: w[28],
        can_rehit_item: w[29] != 0,
        can_rehit_fighter: w[30] != 0,
        can_hop: w[31] != 0,
        can_reflect: w[32] != 0,
        can_shield: w[33] != 0,
        kb_base: w[34],
        ty: TYPES[w[35] as usize % TYPES.len()],
        hitstatus: HitStatus::from_raw(w[36] as u32),
        vel_scale: w[37] as u16,
        sounds: crate::item_sounds::ItemSounds {
            hit: w[38] as u16,
            drop: w[39] as u16,
            throw: w[40] as u16,
            smash: w[41] as u16,
        },
    }
}

macro_rules! item_tables {
    ($($i:literal $name:ident),* $(,)?) => {
        /// Each item's `ITAttributes`, named after its `ll*ItemAttributes`
        /// symbol; decoded once from [`ATTRIBUTE_WORDS`].
        pub mod attributes {
            use super::{decode_attributes, ItemAttributes};
            use ssb_tables::Decoded;
            $(pub static $name: Decoded<ItemAttributes> = Decoded::new(|| decode_attributes($i));)*
        }
        /// Each item's `ITAttributes::spin_speed`, percent: word 42 of its
        /// [`ATTRIBUTE_WORDS`] record.
        pub mod spin {
            use ssb_tables::{DArr, TableId};
            $(pub static $name: DArr<i32> = DArr::new(TableId::ItemAttributes, ($i * 43 + 42) * 4);)*
        }
        /// Each item's record index in [`ATTRIBUTE_WORDS`].
        #[allow(dead_code)]
        pub(crate) mod index {
            $(pub const $name: usize = $i;)*
        }
        const _: () = assert!([$($i),*].len() == 45);
    };
}
item_tables!(
    0 CAPSULE, 1 TOMATO, 2 HEART, 3 STAR, 4 SWORD, 5 BAT, 6 HARISEN, 7 LGUN, 8 FFLOWER,
    9 HAMMER, 10 MSBOMB, 11 BOMBHEI, 12 STARROD, 13 GSHELL, 14 RSHELL, 15 BOX, 16 TARU,
    17 NBUMPER, 18 MBALL, 19 WARK, 20 KABIGON, 21 TOSAKINTO, 22 MEW, 23 NYARS, 24 LIZARDON,
    25 SPEAR, 26 KAMEX, 27 MLUCKY, 28 EGG, 29 STARMIE, 30 SAWAMURA, 31 DOGAS, 32 PIPPI,
    33 GBUMPER, 34 LINK_BOMB, 35 PK_FIRE, 36 PAKKUN, 37 POWER_BLOCK, 38 GLUCKY, 39 MARUMINE,
    40 PORYGON, 41 HITOKAGE, 42 FUSHIGIBANA, 43 TARUBOMB, 44 TARGET,
);

/// The [`index`] records `ids`, decoded: for the per-kind arrays, which
/// decode once through a [`ssb_tables::Decoded`].
pub(crate) fn decode_attribute_list<const N: usize>(ids: [usize; N]) -> [ItemAttributes; N] {
    ids.map(decode_attributes)
}

/// Each `ll*AttackEvents` table: `(timer, angle, damage, size)` per
/// `ITAttackEvent` (`TableId::ItemAttackEvents`), decoded once.
pub mod attack_events {
    use ssb_tables::{Decoded, Table, TableId};
    type Events = [(u16, i32, i32, f32); 4];
    static WORDS: Table<[[[i32; 4]; 4]; 9]> = Table::new(TableId::ItemAttackEvents);
    fn decode(i: usize) -> Events {
        WORDS[i].map(|[timer, angle, damage, size]| (timer as u16, angle, damage, size as f32))
    }
    pub static CAPSULE: Decoded<Events> = Decoded::new(|| decode(0));
    pub static MSBOMB: Decoded<Events> = Decoded::new(|| decode(1));
    pub static BOMBHEI: Decoded<Events> = Decoded::new(|| decode(2));
    pub static BOX: Decoded<Events> = Decoded::new(|| decode(3));
    pub static TARU: Decoded<Events> = Decoded::new(|| decode(4));
    pub static EGG: Decoded<Events> = Decoded::new(|| decode(5));
    pub static LINK_BOMB: Decoded<Events> = Decoded::new(|| decode(6));
    pub static TARUBOMB: Decoded<Events> = Decoded::new(|| decode(7));
    /// `llGRYamabukiMapMarumineAttackEvents` (file 264).
    pub static MARUMINE: Decoded<Events> = Decoded::new(|| decode(8));
}

/// `ITEM_ALLOC_MAX`.
pub const ITEM_ALLOC_MAX: usize = 16;

pub(crate) fn damage_object(kind: ItemKind) -> crate::spgame::bonus::DamageObject {
    use crate::spgame::bonus::DamageObject as D;
    match kind {
        ItemKind::MMonster(_) => D::PokemonItem,
        ItemKind::MSBomb => D::MSBomb,
        ItemKind::GBumper => D::GroundBumper,
        ItemKind::NBumper => D::Bumper,
        _ => D::Other,
    }
}

/// Attack-record victim ids from this value name an item struct; fighters
/// use their port and weapons [`crate::combat::WEAPON_RECORD_BASE`].
pub const ITEM_RECORD_BASE: u8 = 0x40;

/// `GMATTACKREC_NUM_MAX`.
const ATTACK_RECORDS: usize = 4;
/// `ITEM_ATKCOLL_NUM_MAX`.
pub const ATTACK_COLLS: usize = 2;

/// `ITEM_REHIT_TIME_DEFAULT`.
pub const REHIT_TIME: i32 = 16;
/// `ITEM_PICKUP_WAIT_DEFAULT`.
pub const PICKUP_WAIT_DEFAULT: u16 = 1400;
/// `ITEM_DESPAWN_FLASH_BEGIN_DEFAULT`.
const DESPAWN_FLASH_BEGIN: u16 = 180;
/// `ITEM_ARROW_FLASH_INT_DEFAULT`.
const ARROW_FLASH_INT: u8 = 45;
/// `ifCommonItemArrowProcDisplay` draws while `arrow_timer >= 15`.
const ARROW_SHOW_FROM: u8 = 15;
/// `ITEM_REFLECT_MUL_DEFAULT` (US), `..._ADD_...` and `..._MAX_...`.
const REFLECT_MUL: f32 = 1.8;
const REFLECT_ADD: f32 = 0.99;
const REFLECT_MAX: i32 = 100;
/// `ITEM_HOP_ANGLE_DEFAULT`: `F_CST_DTOR32(135.0F)`.
const HOP_ANGLE: f32 = 2.356_194_5;
/// `F_CST_DTOR32(90.0F)`.
const DEG_90: f32 = core::f32::consts::FRAC_PI_2;
/// `ITEM_THROW_NUM_MAX`, `ITEM_THROW_DESPAWN_RANDOM`,
/// `ITEM_LANDING_DESPAWN_CHECK` and `ITEM_LANDING_NUM_MAX`.
const THROW_NUM_MAX: u8 = 4;
const THROW_DESPAWN_RANDOM: i32 = 4;
const LANDING_DESPAWN_CHECK: u8 = 1;
const LANDING_NUM_MAX: u8 = 2;
/// `GMCOMMON_PERCENT_DAMAGE_MAX`.
const PERCENT_DAMAGE_MAX: i32 = 999;

/// `GMHITCOLLISION_FLAG_*`.
pub const INTERACT_FIGHTER: u8 = 1 << 0;
pub const INTERACT_WEAPON: u8 = 1 << 1;
pub const INTERACT_ITEM: u8 = 1 << 2;
pub const INTERACT_ALL: u8 = INTERACT_FIGHTER | INTERACT_WEAPON | INTERACT_ITEM;

/// The ported `ITKind`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    Target,
    Container(container::Kind),
    Utility(utility::Kind),
    Equipment(equipment::Kind),
    MSBomb,
    BombHei,
    NBumper,
    Shell(shell::Kind),
    MBall,
    NessPKFire,
    LinkBomb,
    GBumper,
    PowerBlock,
    Pakkun,
    TaruBomb,
    Monster(monsters::Kind),
    MMonster(mmonster::Kind),
}

impl ItemKind {
    /// The `ITKind` of a common kind (`<= nITKindCommonEnd`): the
    /// containers, utilities, held utilities and throwables, 0 to 19.
    pub fn common_index(self) -> Option<u8> {
        Some(match self {
            Self::Container(k) => k as u8,
            Self::Utility(k) => k as u8,
            Self::Equipment(k) => 7 + k as u8,
            Self::MSBomb => 14,
            Self::BombHei => 15,
            Self::NBumper => 16,
            Self::Shell(k) => k as u8,
            Self::MBall => 19,
            _ => return None,
        })
    }

    /// Whether the kind's maker gives it a pickup arrow
    /// (`ip->arrow_gobj = ifCommonItemArrowMakeInterface(ip)`): every
    /// common kind but the Star.
    pub fn has_arrow(self) -> bool {
        self.common_index().is_some() && self != Self::Utility(utility::Kind::Star)
    }

    /// `ITAttributes::spin_speed` as a fraction, for the kinds that spin.
    pub fn spin_speed(self) -> Option<f32> {
        match self {
            Self::Container(k) => Some(k.spin_speed()),
            Self::Utility(k) => Some(k.spin_speed()),
            Self::Equipment(k) => Some(k.spin_speed()),
            Self::MSBomb => Some(*spin::MSBOMB as f32 * 0.01),
            Self::NBumper => Some(*spin::NBUMPER as f32 * 0.01),
            Self::MBall => Some(*spin::MBALL as f32 * 0.01),
            Self::BombHei => Some(*spin::BOMBHEI as f32 * 0.01),
            Self::Shell(shell::Kind::Green) => Some(*spin::GSHELL as f32 * 0.01),
            Self::Shell(shell::Kind::Red) => Some(*spin::RSHELL as f32 * 0.01),
            Self::TaruBomb => Some(*spin::TARUBOMB as f32 * 0.01),
            _ => None,
        }
    }
}

/// `ITType`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemType {
    Damage,
    Swing,
    Shoot,
    Throw,
    Touch,
    Consume,
    Fighter,
}

/// `ITWeight`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemWeight {
    Heavy,
    Light,
}

/// `nMPKineticsGround` / `nMPKineticsAir`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ga {
    Ground,
    Air,
}

/// `ITAttributes`, as far as gameplay reads it. The words are decoded from
/// the relocData files (bitfields packed in 32-bit units, big-endian); the
/// layout is checked against `251_ITCommonData.c`'s Bob-omb (RE-352).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemAttributes {
    pub is_give_hitlag: bool,
    /// `is_display_colanim`: the item draws through
    /// `itDisplayColAnim{OPA,XLU}ProcDisplay`, which sets the
    /// environment colour its second combiner cycle blends towards.
    pub is_display_colanim: bool,
    pub weight: ItemWeight,
    pub attack_offsets: [Vec3; ATTACK_COLLS],
    pub damage_coll_offset: Vec3,
    /// Full extents; the damage collision is half of this.
    pub damage_coll_size: Vec3,
    pub map_coll: BodyColl,
    /// Diameter; the attack is half of this.
    pub size: f32,
    pub angle: i32,
    pub kb_scale: i32,
    pub damage: i32,
    pub element: Element,
    pub kb_weight: i32,
    pub shield_damage: i32,
    pub attack_count: usize,
    pub can_setoff: bool,
    pub priority: i32,
    pub can_rehit_item: bool,
    pub can_rehit_fighter: bool,
    pub can_hop: bool,
    pub can_reflect: bool,
    pub can_shield: bool,
    pub kb_base: i32,
    pub ty: ItemType,
    pub hitstatus: HitStatus,
    /// Percent.
    pub vel_scale: u16,
    /// `hit_sfx`, `drop_sfx`, `throw_sfx` and `smash_sfx`, generated from
    /// the ROM ([`crate::item_sounds`]).
    pub sounds: crate::item_sounds::ItemSounds,
}

/// `GMAttackRecord` for an item attack; `victim` is a record id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ItemRecord {
    pub victim: Option<u8>,
    pub is_interact_hurt: bool,
    pub is_interact_shield: bool,
    pub is_interact_reflect: bool,
    pub timer_rehit: i32,
    pub group_id: u8,
}

impl Default for ItemRecord {
    fn default() -> Self {
        ItemRecord {
            victim: None,
            is_interact_hurt: false,
            is_interact_shield: false,
            is_interact_reflect: false,
            timer_rehit: 0,
            group_id: 7,
        }
    }
}

impl ItemRecord {
    pub(crate) fn is_clear(&self) -> bool {
        !self.is_interact_hurt
            && !self.is_interact_shield
            && !self.is_interact_reflect
            && self.group_id == 7
    }

    fn mark(&mut self, kind: HitType) {
        match kind {
            HitType::Damage => self.is_interact_hurt = true,
            HitType::Shield => self.is_interact_shield = true,
            HitType::ShieldRehit => {
                self.is_interact_shield = true;
                self.timer_rehit = REHIT_TIME;
            }
            HitType::Reflect => {
                self.is_interact_reflect = true;
                self.timer_rehit = REHIT_TIME;
            }
            HitType::Attack(group) => self.group_id = group,
            HitType::DamageRehit => {
                self.is_interact_hurt = true;
                self.timer_rehit = REHIT_TIME;
            }
        }
    }
}

/// `nGMHitType*`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HitType {
    Damage,
    Shield,
    ShieldRehit,
    Reflect,
    Attack(u8),
    DamageRehit,
}

/// `ITAttackPos`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ItemAttackPos {
    pub pos_curr: Vec3,
    pub pos_prev: Vec3,
}

/// `ITAttackColl`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemAttackColl {
    pub state: AttackState,
    pub damage: i32,
    pub throw_mul: f32,
    pub stale: f32,
    pub element: Element,
    pub offsets: [Vec3; ATTACK_COLLS],
    /// Radius.
    pub size: f32,
    pub angle: i32,
    pub kb_scale: i32,
    pub kb_weight: i32,
    pub kb_base: i32,
    pub shield_damage: i32,
    pub priority: i32,
    pub interact_mask: u8,
    pub can_setoff: bool,
    pub can_rehit_item: bool,
    pub can_rehit_fighter: bool,
    pub can_rehit_shield: bool,
    pub can_hop: bool,
    pub can_reflect: bool,
    pub can_shield: bool,
    /// `fgm_id`: the hit sound, `attr->hit_sfx` until an explosion or a
    /// monster event replaces it.
    pub fgm_id: u16,
    pub motion_attack_id: MotionAttackId,
    pub stat: crate::spgame::live::AttackStat,
    pub motion_count: u16,
    pub count: usize,
    pub pos: [ItemAttackPos; ATTACK_COLLS],
    pub records: [ItemRecord; ATTACK_RECORDS],
}

impl ItemAttackColl {
    /// The record for `victim`, or a clear one.
    pub fn record(&self, victim: u8) -> ItemRecord {
        self.records
            .iter()
            .find(|r| r.victim == Some(victim))
            .copied()
            .unwrap_or_default()
    }

    /// `itProcessSetHitInteractStats`. A new victim takes the first empty
    /// slot, or slot 0 when all four are taken, keeping that slot's flags.
    pub(crate) fn set_hit_interact(&mut self, victim: u8, kind: HitType) {
        if let Some(r) = self.records.iter_mut().find(|r| r.victim == Some(victim)) {
            r.mark(kind);
            return;
        }
        let slot = self
            .records
            .iter()
            .position(|r| r.victim.is_none())
            .unwrap_or(0);
        self.records[slot].victim = Some(victim);
        self.records[slot].mark(kind);
    }

    /// `itMainClearAttackRecord`.
    fn clear_records(&mut self) {
        self.records = [ItemRecord::default(); ATTACK_RECORDS];
    }

    /// The attack as a fighter-pipeline hitbox with `damage` already output.
    pub fn hitbox(&self, damage: i32) -> crate::attack::Hitbox {
        crate::attack::Hitbox {
            damage,
            offset: Vec3::ZERO,
            radius: self.size,
            angle: self.angle,
            kb_scale: self.kb_scale,
            kb_weight: self.kb_weight,
            kb_base: self.kb_base,
            element: self.element,
            shield_damage: self.shield_damage,
        }
    }
}

/// `ITDamageColl`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ItemDamageColl {
    pub interact_mask: u8,
    pub hitstatus: HitStatus,
    pub offset: Vec3,
    /// Half extents.
    pub size: Vec3,
}

/// Each kind's status, standing for the proc table `itMainSetStatus`
/// copies in. `Init` is the item descriptor's own procs, before the first
/// status is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemStatus {
    Target,
    Container(container::Status),
    Utility(utility::Status),
    Equipment(equipment::Status),
    MSBomb(msbomb::Status),
    BombHei(bombhei::Status),
    NBumper(nbumper::Status),
    Shell(shell::Status),
    MBall(mball::Status),
    PKFire(pk_fire::Status),
    LinkBomb(link_bomb::Status),
    GBumper(gbumper::Status),
    PowerBlock(power_block::Status),
    Pakkun(pakkun::Status),
    TaruBomb(tarubomb::Status),
    Monster(monsters::Status),
    MMonster(mmonster::Status),
}

/// `ITStruct::item_vars`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ItemVars {
    pub target_index: u8,
    /// The item root's rotation: descriptor 1's `DObj`, since
    /// `itManagerMakeItem` ejects descriptor 0's placeholder (RE-432).
    /// `rotate_z` is its Z.
    pub container_root_yaw: f32,
    pub container_root_pitch: f32,
    pub equipment_child_yaw: f32,
    pub taru_roll_step: f32,
    /// `linkbomb.scale_id`, `scale_int`, `drop_update_wait`.
    pub bomb_scale_id: i32,
    pub bomb_scale_int: i32,
    pub bomb_drop_update_wait: u16,
    /// `bumper.hit_anim_length`.
    pub bumper_hit_anim_length: u16,
    /// A Race to the Finish Bumper's `llGRBonus3MapBumpersAnimJoint` index.
    pub bonus3_bumper_joint: Option<u8>,
    /// Board the Platforms' course-local descriptor index (past root).
    pub bonus2_bumper_joint: Option<u8>,
    /// `pakkun.pos` and `pakkun.is_wait_fighter`.
    pub pakkun_pos: Vec3,
    pub pakkun_is_wait_fighter: bool,
    /// Which `pakkun_gobj` slot made the plant: its tree in the runtime.
    pub pakkun_index: u8,
    pub monster_offset: Vec3,
    pub monster_flags: u8,
    pub monster_spawn_wait: u16,
    pub monster_eggs: u8,
    /// The Motion-Sensor Bomb's armed shape shows (its child 0) and its
    /// ball hides (child 1).
    pub msbomb_attached: bool,
    /// `bombhei.smoke_delay`, and the root's display list: the tree's own
    /// (`llITCommonDataBombHeiWalkRightDisplayList`) or the left-walking
    /// one (`itBombHeiCommonSetWalkLR`).
    pub bombhei_smoke_delay: u16,
    pub bombhei_walk_right: bool,
    /// The shells' root `rotate.y`.
    pub shell_rotate_y: f32,
    /// `ITCommonItemVarsShell`.
    pub shell_damage_all_delay: u8,
    pub shell_dust_int: u8,
    pub shell_health: u8,
    pub shell_is_damage: bool,
    pub shell_is_setup: bool,
    pub shell_interact: u8,
    pub shell_vel_x: f32,
    /// `bumper.damage_all_delay`; the attached model and material.
    pub bumper_damage_all_delay: u16,
    pub bumper_attached: bool,
    /// `mball.is_rebound`, and `mball.owner_gobj` with that fighter's team
    /// and handicap.
    pub mball_is_rebound: bool,
    pub mball_owner: Option<(u8, u8, u8)>,
    /// The open halves show and the closed ball hides.
    pub mball_open: bool,
    /// `mball.effect_gobj`: the rays the opened ball made.
    pub mball_rays: Option<u32>,
    /// `pkfire.xf`: the flame particle's transform, which follows the
    /// flame ([`crate::wpeffect::WeaponEffect::PKFireFollow`]).
    pub pkfire_xf: Option<u8>,
    /// A Poké Ball Pokémon's.
    pub mmonster: mmonster::Vars,
}

/// `ITStruct`.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// The battle's motion and stat counts (`gFTManager*Count`), which
    /// `itManagerMakeItem` and `itMainSetStatus` draw.
    pub counts: crate::manager_counts::ManagerCounts,
    pub kind: ItemKind,
    pub ty: ItemType,
    /// `owner_gobj`, a fighter port.
    pub owner: Option<u8>,
    /// `team`: the owner's, or [`crate::team::TEAM_DEFAULT`] with none.
    pub team: u8,
    /// `player` (`ITEM_PORT_DEFAULT` is `None`).
    pub player: Option<u8>,
    /// `player_num`, as the port of the fighter it numbers (`None` for 0).
    /// Set with `player` everywhere but `itMainCopyDamageStats`, which
    /// leaves it (itmain.c:259): a shell hit by another fighter keeps its
    /// last holder's number, or none.
    pub player_num: Option<u8>,
    pub handicap: u8,
    pub percent_damage: i32,
    pub hitlag_tics: u32,
    pub lr: f32,
    pub vel_ground: f32,
    pub vel_air: Vec3,
    /// The root DObj's `translate`.
    pub pos: Vec3,
    /// `coll_data.pos_prev`.
    pub pos_prev: Vec3,
    /// The root DObj's `scale`.
    pub scale: Vec3,
    pub coll: BodyColl,
    pub ga: Ga,
    /// `coll_data.floor_line_id`, `floor_flags` and `floor_angle`.
    pub floor: FloorState,
    pub mask_prev: u16,
    pub mask_curr: u16,
    pub lwall_normal: Vec2,
    pub rwall_normal: Vec2,
    pub ceil_normal: Vec2,
    /// `coll_data.{lwall,rwall,ceil}_line_id`.
    pub lwall_line: u16,
    pub rwall_line: u16,
    pub ceil_line: u16,
    /// `is_attach_surface` with `attach_line_id`: the line whose motion
    /// carries the item.
    pub attach_line: Option<u16>,
    pub attack: ItemAttackColl,
    pub damage_coll: ItemDamageColl,
    pub hit_normal_damage: i32,
    pub hit_lr: f32,
    pub hit_refresh_damage: i32,
    pub hit_attack_damage: i32,
    pub hit_shield_damage: i32,
    pub shield_collide_angle: f32,
    pub shield_collide_dir: Vec3,
    /// `reflect_gobj`, a fighter port.
    pub reflect_by: Option<u8>,
    pub damage_highest: i32,
    pub damage_knockback: f32,
    pub damage_queue: i32,
    pub damage_angle: i32,
    pub damage_element: Element,
    pub damage_lr: f32,
    /// `damage_gobj`'s port.
    pub damage_by: Option<u8>,
    pub damage_port: Option<u8>,
    /// `damage_player_num`: the hitter's `player_num` (an item hitter's
    /// [`Item::player_num`]), read only by the POW Block's quake.
    pub damage_player_num: Option<u8>,
    pub damage_team: u8,
    pub damage_handicap: u8,
    pub damage_lag: i32,
    pub lifetime: i32,
    pub vel_scale: f32,
    pub is_allow_pickup: bool,
    pub is_hold: bool,
    pub times_landed: u8,
    pub times_thrown: u8,
    pub weight: ItemWeight,
    pub is_damage_all: bool,
    pub is_thrown: bool,
    pub pickup_wait: u16,
    pub is_allow_knockback: bool,
    pub is_static_damage: bool,
    pub multi: u16,
    pub event_id: u8,
    /// `GOBJ_FLAG_HIDDEN`: the despawn flash and the Bomb's explosion.
    pub hidden: bool,
    /// `gcPlayAnimAll` calls on the item's DObjs: one when it is made, then
    /// one per `itProcessProcItemMain` outside hitlag. Presentation only.
    pub anim_ticks: u16,
    /// The runtime has started this item's tree ([`ItemAnims::make`]). A
    /// stage controller makes its items without the runtime at hand, so the
    /// tree starts on the item's first process: its `itManagerMakeItem`
    /// play and that process's own play run back to back, as they do in
    /// the source's frame, with nothing reading the tree between.
    pub anim_made: bool,
    /// The root DObj's `rotate.z` (the knocked-out Piranha Plant's flip).
    /// Presentation only.
    pub rotate_z: f32,
    /// Common/appear/thrown spin for normal containers.
    pub spin_step: f32,
    /// `dobj->mobj->palette_id` (the Bumper's lit frames). Presentation
    /// only.
    pub palette: u8,
    /// Direct MObj texture selection by a ground Pokémon.
    pub texture: u8,
    pub arrow_timer: u8,
    /// The script a status added to the root's DObj or first MObj: the
    /// Bob-omb's walk and the Shells' spin. Presentation only (RE-442).
    pub root_script: Option<RootScript>,
    /// `colanim`: the Bob-omb's, the Link Bomb's and the Hammer's
    /// warnings (`itMainCheckSetColAnimID`). Its colour draws only for
    /// an item whose attributes set `is_display_colanim`.
    pub colanim: ColAnim,
    pub status: ItemStatus,
    pub vars: ItemVars,
    /// Where `ITStruct::attr` points.
    pub attr: &'static ItemAttributes,
}

impl Item {
    /// `itMainCheckSetColAnimID`.
    pub fn check_set_colanim(&mut self, id: ColAnimId, length: i32) -> bool {
        self.colanim.check_set(id, length)
    }

    /// `itMainClearColAnim`.
    pub fn clear_colanim(&mut self) {
        self.colanim.reset();
    }

    /// `itMainDestroyItem`'s dust: every item but one leaving its owner's
    /// hand and the stage Pokémon (`nITKindGroundMonsterStart` to
    /// `nITKindGroundMonsterEnd`) makes `efManagerDustExpandLargeMakeEffect`
    /// at its position.
    fn push_destroy_dust(&self, emit: &mut crate::wpeffect::Emit) {
        let held = self.is_hold && self.owner.is_some();
        if !held && !matches!(self.kind, ItemKind::Monster(_)) {
            emit.push(crate::wpeffect::WeaponEffect::DustExpandLarge(self.pos));
        }
    }

    /// `gcAddDObjAnimJoint` / `gcAddMObjMatAnimJoint` on the root at frame
    /// 0, then the caller's `gcPlayAnimAll`.
    pub(crate) fn add_root_script(&mut self) {
        self.root_script = Some(RootScript {
            added: self.anim_ticks,
            cleared: None,
        });
    }

    /// `event32 = NULL` on the root script: it ends at its next command
    /// fetch. A second clear changes nothing.
    pub(crate) fn clear_root_script(&mut self) {
        if let Some(script) = self.root_script.as_mut() {
            script.cleared.get_or_insert(self.anim_ticks);
        }
    }

    /// `ifCommonItemArrowProcDisplay`'s gate: the arrow draws while the
    /// item can be picked up, for 30 of every 45 frames.
    pub fn is_arrow_shown(&self) -> bool {
        self.kind.has_arrow() && self.is_allow_pickup && self.arrow_timer >= ARROW_SHOW_FROM
    }

    /// `itVisualsUpdateColAnim`.
    fn update_colanim(&mut self) {
        if self.colanim.update() {
            self.clear_colanim();
        }
    }

    /// `itManagerMakeItem`'s field setup, without the GObj and the map
    /// projection.
    fn new(
        kind: ItemKind,
        attr: &'static ItemAttributes,
        status: ItemStatus,
        attack_state: AttackState,
        pos: Vec3,
        vel: Vec3,
        counts: &crate::manager_counts::ManagerCounts,
    ) -> Self {
        // `itManagerMakeItemSetupCommon` (itmanager.c:340, :343).
        let motion_count = counts.motion();
        let stat_count = counts.stat();
        let mut item = Item {
            counts: counts.clone(),
            kind,
            ty: attr.ty,
            owner: None,
            team: crate::team::TEAM_DEFAULT,
            player: None,
            player_num: None,
            handicap: crate::stale::HANDICAP_DEFAULT,
            percent_damage: 0,
            hitlag_tics: 0,
            lr: 1.0,
            vel_ground: 0.0,
            vel_air: vel,
            pos,
            pos_prev: pos,
            scale: Vec3::new(1.0, 1.0, 1.0),
            coll: attr.map_coll,
            ga: Ga::Air,
            floor: FloorState::NONE,
            mask_prev: 0,
            mask_curr: 0,
            lwall_normal: Vec2::ZERO,
            rwall_normal: Vec2::ZERO,
            ceil_normal: Vec2::ZERO,
            lwall_line: 0,
            rwall_line: 0,
            ceil_line: 0,
            attach_line: None,
            attack: ItemAttackColl {
                state: attack_state,
                damage: attr.damage,
                throw_mul: 1.0,
                stale: 1.0,
                element: attr.element,
                offsets: attr.attack_offsets,
                size: attr.size * 0.5,
                angle: attr.angle,
                kb_scale: attr.kb_scale,
                kb_weight: attr.kb_weight,
                kb_base: attr.kb_base,
                shield_damage: attr.shield_damage,
                priority: attr.priority,
                interact_mask: INTERACT_ALL,
                can_setoff: attr.can_setoff,
                can_rehit_item: attr.can_rehit_item,
                can_rehit_fighter: attr.can_rehit_fighter,
                can_rehit_shield: false,
                can_hop: attr.can_hop,
                can_reflect: attr.can_reflect,
                can_shield: attr.can_shield,
                fgm_id: attr.sounds.hit,
                motion_attack_id: MotionAttackId::None,
                stat: crate::spgame::live::AttackStat {
                    flags: crate::spgame::live::Flags(
                        crate::spgame::bonus::HitAttackId::Null as u16,
                    ),
                    count: stat_count,
                },
                motion_count,
                count: attr.attack_count,
                pos: [ItemAttackPos::default(); ATTACK_COLLS],
                records: [ItemRecord::default(); ATTACK_RECORDS],
            },
            damage_coll: ItemDamageColl {
                interact_mask: INTERACT_ALL,
                hitstatus: attr.hitstatus,
                offset: attr.damage_coll_offset,
                size: attr.damage_coll_size * 0.5,
            },
            hit_normal_damage: 0,
            hit_lr: 0.0,
            hit_refresh_damage: 0,
            hit_attack_damage: 0,
            hit_shield_damage: 0,
            shield_collide_angle: 0.0,
            shield_collide_dir: Vec3::ZERO,
            reflect_by: None,
            damage_highest: 0,
            damage_knockback: 0.0,
            damage_queue: 0,
            damage_angle: 0,
            damage_element: Element::Normal,
            damage_lr: 0.0,
            damage_by: None,
            damage_port: None,
            damage_player_num: None,
            damage_team: crate::team::TEAM_DEFAULT,
            damage_handicap: crate::stale::HANDICAP_DEFAULT,
            damage_lag: 0,
            lifetime: 0,
            vel_scale: f32::from(attr.vel_scale) * 0.01,
            is_allow_pickup: false,
            is_hold: false,
            times_landed: 0,
            times_thrown: 0,
            weight: attr.weight,
            is_damage_all: false,
            is_thrown: false,
            pickup_wait: PICKUP_WAIT_DEFAULT,
            is_allow_knockback: false,
            is_static_damage: false,
            multi: 0,
            event_id: 0,
            hidden: false,
            // `itManagerMakeItem` plays the animation it adds once.
            anim_ticks: 1,
            anim_made: false,
            rotate_z: 0.0,
            spin_step: 0.0,
            palette: 0,
            texture: 0,
            arrow_timer: 0,
            root_script: None,
            colanim: ColAnim::default(),
            status,
            vars: ItemVars::default(),
            attr,
        };
        item.set_spin_vel_lr();
        item
    }

    /// `itMainSetSpinVelLR`, less the spin itself.
    pub(crate) fn set_spin_vel_lr(&mut self) {
        self.lr = if self.vel_air.x >= 0.0 { 1.0 } else { -1.0 };
        if let Some(spin) = self.kind.spin_speed() {
            self.spin_step = spin * 0.314_159_27 * self.lr;
        }
    }

    /// `itMainApplyGravityClampTVel`.
    pub(crate) fn apply_gravity_clamp_tvel(&mut self, gravity: f32, tvel: f32) {
        crate::wpmap::apply_gravity_clamp_tvel(&mut self.vel_air, gravity, tvel);
    }

    /// `itMainGetDamageOutput`.
    pub fn damage_output(&self) -> i32 {
        let damage = if self.is_thrown {
            let mag = self.vel_air.length() * 0.1;
            ((self.attack.damage as f32 + mag) * self.attack.throw_mul) as i32
        } else {
            self.attack.damage
        };
        (damage as f32 * self.attack.stale + 0.999) as i32
    }

    /// `itProcessUpdateAttackPositions`, including the source's shared
    /// state: a new second attack sweeps from its old position.
    pub fn update_attack_positions(&mut self) {
        for i in 0..self.attack.count.min(ATTACK_COLLS) {
            let world = self.attack.offsets[i] + self.pos;
            let p = &mut self.attack.pos[i];
            match self.attack.state {
                AttackState::Off => {}
                AttackState::New => {
                    p.pos_curr = world;
                    self.attack.state = AttackState::Transfer;
                }
                AttackState::Transfer | AttackState::Interpolate => {
                    self.attack.state = AttackState::Interpolate;
                    p.pos_prev = p.pos_curr;
                    p.pos_curr = world;
                }
            }
        }
    }

    /// `itProcessUpdateAttackRecords`.
    fn update_attack_records(&mut self) {
        if self.attack.state == AttackState::Off {
            return;
        }
        for r in &mut self.attack.records {
            if r.victim.is_some() && r.timer_rehit > 0 {
                r.timer_rehit -= 1;
                if r.timer_rehit <= 0 {
                    *r = ItemRecord::default();
                }
            }
        }
    }

    /// `itMainRefreshAttackColl`.
    pub(crate) fn refresh_attack_coll(&mut self) {
        self.attack.clear_records();
        self.attack.state = AttackState::New;
        self.update_attack_positions();
    }

    /// `itMainClearOwnerStats`.
    pub(crate) fn clear_owner_stats(&mut self) {
        self.is_damage_all = true;
        self.owner = None;
        self.team = crate::team::TEAM_DEFAULT;
    }

    /// `itMainSetGroundAllowPickup`.
    pub(crate) fn set_ground_allow_pickup(&mut self) {
        self.attack.state = AttackState::Off;
        self.vel_air = Vec3::ZERO;
        self.is_allow_pickup = true;
        self.times_landed = 0;
        // `itMainResetPlayerVars`.
        self.owner = None;
        self.team = crate::team::TEAM_DEFAULT;
        self.player = None;
        self.player_num = None;
        self.handicap = crate::stale::HANDICAP_DEFAULT;
        self.attack.throw_mul = 1.0;
        map::set_ground(self);
    }

    /// `itMainCopyDamageStats`: the attacker becomes the owner. The source
    /// copies `player_num` onto itself (itmain.c:259), so
    /// [`Item::player_num`] stays. `display_mode = damage_display_mode`
    /// (itmain.c:261) is not modelled: every source of the value
    /// (`ftmanager.c:732`, `itmanager.c:161`, `wpmanager.c:46`) is
    /// `nDBDisplayModeMaster` and nothing writes another, so the copy never
    /// changes it.
    pub(crate) fn copy_damage_stats(&mut self) {
        self.owner = self.damage_by;
        self.team = self.damage_team;
        self.player = self.damage_port;
        self.handicap = self.damage_handicap;
    }

    /// `itMainSetStatus`'s common half: the procs come from `status`.
    pub(crate) fn set_status(&mut self, status: ItemStatus) {
        self.attack.stat = crate::spgame::live::AttackStat {
            flags: crate::spgame::live::Flags(crate::spgame::bonus::HitAttackId::Null as u16),
            count: self.counts.stat(),
        };
        self.status = status;
        self.is_thrown = false;
    }

    /// `itMainVelSetRebound`.
    pub(crate) fn vel_set_rebound(&mut self) {
        self.vel_air.x *= -0.06;
        self.vel_air.y = self.vel_air.y * -0.3 + 25.0;
    }

    /// `itMainCommonProcHop`.
    pub(crate) fn common_proc_hop(&mut self) {
        self.vel_air = rotate_about(
            self.vel_air,
            self.shield_collide_dir,
            self.shield_collide_angle * 2.0,
        );
        self.set_spin_vel_lr();
    }

    /// `itMainCommonProcReflector`: `reflector_lr` is the new owner's
    /// facing.
    pub(crate) fn common_proc_reflector(&mut self, reflector_lr: f32) {
        if self.vel_air.x * reflector_lr < 0.0 {
            self.vel_air.x = -self.vel_air.x;
        }
    }

    /// The item's world damage-collision centre.
    pub fn damage_coll_pos(&self) -> Vec3 {
        self.pos + self.damage_coll.offset
    }

    /// Whether its record id names this struct.
    pub fn floor_line(&self) -> Option<u16> {
        self.floor.line
    }

    /// The tree the runtime animates for this item through [`ItemAnims`].
    pub fn anim_target(&self) -> ItemAnimTarget {
        match self.kind {
            ItemKind::Target => ItemAnimTarget::Target(self.vars.target_index),
            ItemKind::PowerBlock => ItemAnimTarget::PowerBlock,
            ItemKind::Pakkun => ItemAnimTarget::Pakkun(self.vars.pakkun_index),
            ItemKind::Monster(k) => ItemAnimTarget::Monster(k),
            ItemKind::GBumper if self.vars.bonus2_bumper_joint.is_some() => {
                ItemAnimTarget::Bonus2Bumper(self.vars.bonus2_bumper_joint.unwrap())
            }
            ItemKind::GBumper => match self.vars.bonus3_bumper_joint {
                Some(i) => ItemAnimTarget::Bonus3Bumper(i),
                None => ItemAnimTarget::Untracked,
            },
            _ => ItemAnimTarget::Untracked,
        }
    }

    /// A play's writes to the root DObj's translation, which is the item's
    /// position.
    pub(crate) fn apply_root_write(&mut self, write: RootWrite) {
        let [x, y, z] = write.translate;
        if let Some(x) = x {
            self.pos.x = x;
        }
        if let Some(y) = y {
            self.pos.y = y;
        }
        if let Some(z) = z {
            self.pos.z = z;
        }
    }
}

/// When a root script ran, on the item's [`Item::anim_ticks`] clock. The
/// status that adds it plays the tree once more (`gcPlayAnimAll`) on the
/// tick it is added, after that tick's own play; one that clears it does so
/// after that tick's play.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RootScript {
    pub added: u16,
    pub cleared: Option<u16>,
}

impl RootScript {
    /// Plays the script has had by `anim_ticks`, and how many of them came
    /// before it was cleared.
    pub fn plays(&self, anim_ticks: u16) -> (u16, Option<u16>) {
        let plays = |at: u16| at.wrapping_sub(self.added).wrapping_add(1);
        (plays(anim_ticks), self.cleared.map(plays))
    }
}

/// The item trees whose animation gameplay reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAnimTarget {
    Target(u8),
    /// An item whose animation is presentation only.
    Untracked,
    PowerBlock,
    /// A Piranha Plant by its `pakkun_gobj` slot.
    Pakkun(u8),
    Monster(monsters::Kind),
    /// A Race to the Finish Bumper by its `llGRBonus3MapBumpersAnimJoint`
    /// index: [`ItemAnims::make`] also adds that script and plays it
    /// (`gcAddDObjAnimJoint` + `gcPlayAnimAll` in `grBonus3MakeBumpers`).
    Bonus3Bumper(u8),
    Bonus2Bumper(u8),
}

/// The scripts an item starts on itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemAnim {
    /// `llGRInishieMapPowerBlockAnimJoint` on the root.
    PowerBlockDamage,
    /// `llGRInishieMapPakkunAppearAnimJoint` on the root and
    /// `llGRInishieMapPakkunAppearMatAnimJoint` on its `MObj`.
    PakkunAppear,
    /// `llGRInishieMapPakkunDamagedMatAnimJoint` on the root's `MObj`.
    PakkunDamaged,
}

/// What one `gcPlayAnimAll` wrote to the root's translation: an axis is
/// `Some` when a live track set it.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct RootWrite {
    pub translate: [Option<f32>; 3],
}

/// The runtime half of the items' `DObj` animation. A new item's tree
/// starts its `ITAttributes` scripts (`gcAddAnimAll` + `gcPlayAnimAll` in
/// `itManagerMakeItem`); [`ItemPool`] then drives it. The defaults are a
/// tree with no scripts: every root clock is idle and nothing is written.
pub trait ItemAnims {
    /// The root DObj clock after its latest play.
    fn root_frame(&self, _target: ItemAnimTarget) -> f32 {
        0.0
    }
    /// `itManagerMakeItem`'s `gcAddAnimAll` + `gcPlayAnimAll`.
    fn make(&mut self, _target: ItemAnimTarget) {}
    /// `gcPlayAnimAll`: `itProcessProcItemMain` outside hitlag.
    fn play(&mut self, _target: ItemAnimTarget) -> RootWrite {
        RootWrite::default()
    }
    /// `gcAddDObjAnimJoint` / `gcAddMObjMatAnimJoint` at frame 0, then the
    /// caller's `gcPlayAnimAll`.
    fn add_play(&mut self, _target: ItemAnimTarget, _anim: ItemAnim) -> RootWrite {
        RootWrite::default()
    }
    /// `DObjGetStruct(item_gobj)->anim_wait == AOBJ_ANIM_NULL`.
    fn root_idle(&self, _target: ItemAnimTarget) -> bool {
        true
    }
    /// `DObjGetStruct(item_gobj)->anim_wait = AOBJ_ANIM_NULL`.
    fn stop_root(&mut self, _target: ItemAnimTarget) {}
    /// `dobj->mobj->anim_wait = AOBJ_ANIM_NULL`.
    fn stop_material(&mut self, _target: ItemAnimTarget) {}
}

/// Item trees with no runtime.
pub struct NoItemAnims;
impl ItemAnims for NoItemAnims {}

/// A stage call an item makes, delivered by
/// [`crate::stage::Stage::apply_item_events`] after the item's update or
/// collision pass, before the next process phase.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageItemEvent {
    TargetBroken,
    /// `grInishiePowerBlockSetDamage`: the quake, sparing `hitter`
    /// (`ip->damage_gobj`) and crediting `damage_port` (`ip->damage_port`);
    /// its victims take `damage_player_num` (`ip->damage_player_num`).
    PowerBlockDamage {
        handicap: u8,
        hitter: Option<u8>,
        damage_port: Option<u8>,
        damage_player_num: Option<u8>,
    },
    /// `grInishiePowerBlockSetWait`: the block is gone.
    PowerBlockGone,
    /// `grYamabukiGateSetClosedWait`.
    MonsterClose,
    /// `grYamabukiGateClearMonsterGObj` after a knockout.
    MonsterClear,
}

/// Stage calls one frame can queue, including ten simultaneous target breaks.
const STAGE_EVENTS_MAX: usize = ITEM_ALLOC_MAX;

/// `lbCommonReflect2D`.
pub(crate) fn reflect_2d(v: &mut Vec3, n: Vec2) {
    map::reflect(v, n);
}

/// `syVectorRotateAbout3D`.
pub(crate) fn rotate_about(v: Vec3, dir: Vec3, angle: f32) -> Vec3 {
    let mag_yz = ssb_engine::math::sqrt(dir.y * dir.y + dir.z * dir.z);
    let (sin, cos) = ssb_engine::math::sin_cos(angle);
    let (ratio_z, ratio_y);
    let (rot_x, rot_y, rot_z);
    if mag_yz != 0.0 {
        ratio_z = dir.z / mag_yz;
        ratio_y = dir.y / mag_yz;
        rot_x = v.x;
        rot_y = v.y * ratio_z - v.z * ratio_y;
        rot_z = v.y * ratio_y + v.z * ratio_z;
    } else {
        ratio_z = 0.0;
        ratio_y = 0.0;
        rot_x = v.x;
        rot_y = v.y;
        rot_z = v.z;
    }
    let mut im_z = rot_x * mag_yz - rot_z * dir.x;
    let mut im_x = rot_x * dir.x + rot_z * mag_yz;
    let rot_x = im_z * cos - rot_y * sin;
    let rot_y = im_z * sin + rot_y * cos;
    im_z = rot_x * mag_yz + im_x * dir.x;
    im_x = -rot_x * dir.x + im_x * mag_yz;
    if mag_yz != 0.0 {
        Vec3::new(
            im_z,
            rot_y * ratio_z + im_x * ratio_y,
            -rot_y * ratio_y + im_x * ratio_z,
        )
    } else {
        Vec3::new(im_z, rot_y, im_x)
    }
}

/// What the pool reads of a fighter that holds or reflects items, sampled
/// by [`ItemPool::observe_owner`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OwnerView {
    pub pos: Vec3,
    pub facing: f32,
    pub coll: BodyColl,
    /// `fp->team`, which the Pokémon's opponent searches read.
    pub team: u8,
    /// World positions of `joint_itemlight_id` and `joint_itemheavy_id`.
    pub hold_light: Vec3,
    pub hold_heavy: Vec3,
}

/// A fighter's held item (`FTStruct::item_gobj`) and what its interrupts
/// read of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldItem {
    pub slot: u8,
    pub kind: ItemKind,
    pub ty: ItemType,
    pub weight: ItemWeight,
}

/// An item a fighter's pickup search may take (`ftCommonGetFindItem`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PickupCandidate {
    pub item: HeldItem,
    pub pos: Vec3,
    pub coll: BodyColl,
    pub floor_line: Option<u16>,
}

/// The items in link order, as [`ItemPool::publish`] last saw them.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ItemView {
    pub candidates: [Option<PickupCandidate>; ITEM_ALLOC_MAX],
}

/// Item work a fighter's callbacks ask for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ItemRequest {
    /// `itLinkBombMakeItem`: a Bomb in the fighter's hand.
    MakeLinkBomb {
        pos: Vec3,
    },
    UseAmmo(u16),
    Scale(f32),
    HammerWarning,
    /// `itMainSetFighterHold` on an item found by the pickup search.
    Hold {
        slot: u8,
    },
    /// `itMainSetFighterThrow`.
    Throw {
        vel: Vec3,
        throw_mul: f32,
        is_smash: bool,
    },
    /// `itMainSetFighterDrop`.
    Drop {
        vel: Vec3,
        throw_mul: f32,
    },
    /// `itMainDestroyItem` from the fighter (`ftCommonDead`).
    Destroy,
}

/// Queued requests (`FTStruct` has no such field: these are direct calls in
/// the source, delivered at the end of the callback that made them).
pub const REQUESTS_MAX: usize = 2;

/// The fighter-item link, kept on [`Fighter::items`].
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct FighterItems {
    /// `FTStruct::item_gobj`.
    pub held: Option<HeldItem>,
    pub held_multi: u16,
    pub requests: [Option<ItemRequest>; REQUESTS_MAX],
    pub view: ItemView,
}

impl FighterItems {
    pub fn request(&mut self, request: ItemRequest) {
        if let Some(slot) = self.requests.iter_mut().find(|r| r.is_none()) {
            *slot = Some(request);
        }
    }
}

/// A PK Fire flame to make (`itNessPKFireMakeItem`), queued by the weapon
/// pool's spark hit callback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PKFireSpawn {
    pub owner_port: u8,
    /// `wp->team`, which `itNessPKFireMakeItem` copies.
    pub team: u8,
    pub pos: Vec3,
    pub weapon_pos: Vec3,
    pub weapon_coll: BodyColl,
    pub stale: crate::stale::WeaponStale,
}

/// `gITManagerStructsAllocFree` and the item link.
#[derive(Debug, Clone, PartialEq)]
pub struct ItemPool {
    /// `gITManagerStructsAllocFree`: last freed, first handed out; a
    /// handle is `slot | serial << 16`.
    pool: ObjectPool<Item, ITEM_ALLOC_MAX>,
    /// Live structs in link (creation) order.
    order: [u8; ITEM_ALLOC_MAX],
    order_len: usize,
    owners: [Option<OwnerView>; 4],
    /// A held item left this port's hand from the item's side.
    released: [bool; 4],
    /// The hand an item-side `itMainSetFighterRelease` queried, marked on
    /// the owner at [`ItemPool::sync_owner`].
    release_queries: [Option<ItemWeight>; 4],
    /// A registered hit to record in its thrower's stale queue:
    /// `(port, attack id, motion count)`.
    landed: [Option<(u8, MotionAttackId, u16)>; ITEM_ALLOC_MAX],
    /// The battle's team-attack rule ([`crate::team`]).
    pub team_rules: crate::team::TeamRules,
    pub normal_switches: normal::Switches,
    pub normal_drops: normal::DropWeights,
    /// `gITManagerAppearActor`, made after the ground (`grCommonSetupInitAll`).
    pub appear: Option<normal::AppearActor>,
    /// The battle camera's look-at X (`CObj::vec.at.x`), which the Star's
    /// maker reads.
    pub camera_at_x: f32,
    events: [Option<StageItemEvent>; STAGE_EVENTS_MAX],
    monster_attack_prev: u8,
    /// `gITManagerMonsterData` (`itManagerInitMonsterVars`).
    monster_data: MonsterData,
    /// `gSCManagerBackupData.unlock_mask & LBBACKUP_UNLOCK_MASK_NEWCOMERS`:
    /// Mew can come out of a Poké Ball. Default backup data unlocks
    /// nothing.
    pub unlock_newcomers: bool,
    /// `dITManagerForceMonsterKind`: non-zero makes every Poké Ball release
    /// Pokémon `MBALL_MONSTER_START - 1 +` this, and 1..=5 every Saffron
    /// gate monster `this - 1` (`gryamabuki.c:89`), with no draw. A debug word,
    /// 0 in the shipped data; the N64 replays write it as their traces did.
    pub force_monster_kind: u8,
    mew_caught: [bool; 4],
    monster_shots: [Option<crate::monster_weapon::MonsterShot>; ITEM_ALLOC_MAX],
    /// Free weapon structs, from [`Self::observe_weapons`]: an item's weapon
    /// maker fails without one.
    weapon_free: u8,
    fx: crate::wpeffect::WeaponFx,
    /// The battle's motion and stat counts, which every item made here
    /// carries ([`crate::manager_counts`]).
    pub counts: crate::manager_counts::ManagerCounts,
    /// Items' rumble commands, drained by the match after the items tick.
    pub rumble: crate::rumble::Cmds,
}

impl Default for ItemPool {
    /// `itManagerInitItems`: struct 0 is handed out first.
    fn default() -> Self {
        ItemPool {
            pool: ObjectPool::with_order(FreeOrder::Lifo),
            order: [0; ITEM_ALLOC_MAX],
            order_len: 0,
            owners: [None; 4],
            released: [false; 4],
            release_queries: [None; 4],
            landed: [None; ITEM_ALLOC_MAX],
            team_rules: crate::team::TeamRules::FREE_FOR_ALL,
            normal_switches: normal::Switches::default(),
            normal_drops: normal::DropWeights::default(),
            appear: None,
            camera_at_x: 0.0,
            events: [None; STAGE_EVENTS_MAX],
            monster_attack_prev: 4,
            monster_data: MonsterData::default(),
            unlock_newcomers: false,
            force_monster_kind: 0,
            mew_caught: [false; 4],
            monster_shots: [None; ITEM_ALLOC_MAX],
            weapon_free: crate::weapon::MAX_WEAPONS as u8,
            fx: crate::wpeffect::WeaponFx::default(),
            counts: crate::manager_counts::ManagerCounts::new(),
            rumble: crate::rumble::Cmds::default(),
        }
    }
}

/// `nITKindMBallMonsterStart` (Onix), `nITKindMBallCommonEnd` (Clefairy)
/// and `nITKindMew`.
pub const MBALL_MONSTER_START: u8 = 32;
pub const MBALL_COMMON_END: u8 = 43;
pub const MEW: u8 = 44;

/// `ITMonsterData`: the last two Pokémon released, which the next draw
/// leaves out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonsterData {
    pub monster_curr: u8,
    pub monster_prev: u8,
    pub monsters_num: u8,
}

impl Default for MonsterData {
    /// `itManagerInitMonsterVars`.
    fn default() -> Self {
        MonsterData {
            monster_curr: u8::MAX,
            monster_prev: u8::MAX,
            monsters_num: MEW - MBALL_MONSTER_START,
        }
    }
}

impl MonsterData {
    /// `itMainMakeMonster`'s choice of `ITKind`. Mew needs a newcomer
    /// unlocked and a 1 in 151 draw, and never follows itself.
    pub fn choose(&mut self, unlock_newcomers: bool) -> u8 {
        let index = if unlock_newcomers
            && crate::rng::rand_int_range(151) == 0
            && self.monster_curr != MEW
            && self.monster_prev != MEW
        {
            MEW
        } else {
            let mut ids = [0u8; (MBALL_COMMON_END - MBALL_MONSTER_START + 1) as usize];
            let mut j = 0;
            for i in MBALL_MONSTER_START..=MBALL_COMMON_END {
                if i != self.monster_curr && i != self.monster_prev {
                    ids[j] = i;
                    j += 1;
                }
            }
            // The count falls from 12 to 10 as the last two fill, so the
            // draw stays within the filled ids. With Mew among the last
            // two, one more id fills than the draw reaches.
            ids[crate::rng::rand_int_range(i32::from(self.monsters_num)) as usize]
        };
        if self.monsters_num != 10 {
            self.monsters_num -= 1;
        }
        self.monster_prev = self.monster_curr;
        self.monster_curr = index;
        index
    }
}

/// Owner effects of an item callback.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub(crate) struct Effects {
    /// The item left this fighter's hand (`fp->item_gobj = NULL`).
    pub release_owner: Option<u8>,
    /// `itMainSetFighterRelease` from the item's own update queried the
    /// owner's hand joint for this weight.
    pub release_query: Option<ItemWeight>,
}

impl ItemPool {
    /// `itManagerMakeItemSetupCommon` for a supported container.
    pub fn spawn_container(&mut self, kind: container::Kind, pos: Vec3, vel: Vec3) -> Option<u8> {
        let slot = self.alloc(container::make(&self.counts, kind, pos, vel))?;
        let mut emit = crate::wpeffect::Emit::default();
        emit.push(crate::wpeffect::WeaponEffect::ItemSpawnSwirl(pos));
        self.fx.extend(self.order_len as u32 - 1, &emit);
        Some(slot)
    }

    /// `itManagerMakeItemSetupCommon(parent, index, pos, vel, flags)` for a
    /// common kind (`ITKind` 0..=19). `parent` is the item a container's
    /// contents project from (`ITEM_FLAG_COLLPROJECT | ...PARENT_ITEM`).
    /// Kinds without a ported maker make nothing (RE-433).
    pub fn make_setup_common<I, F>(
        &mut self,
        index: u8,
        parent: Option<(Vec3, BodyColl)>,
        pos: Vec3,
        vel: Vec3,
        surfaces: &F,
    ) -> Option<u8>
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        self.make_setup_common_from(index, parent, None, pos, vel, surfaces)
    }

    /// [`Self::make_setup_common`] with the parent item's kind, which
    /// `itEggMakeItem` reads under `ITEM_FLAG_PARENT_ITEM`.
    fn make_setup_common_from<I, F>(
        &mut self,
        index: u8,
        parent: Option<(Vec3, BodyColl)>,
        parent_kind: Option<ItemKind>,
        pos: Vec3,
        vel: Vec3,
        surfaces: &F,
    ) -> Option<u8>
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        if self.pool.is_full() {
            return None;
        }
        let mut item = match index {
            0 => container::make(&self.counts, container::Kind::Crate, pos, vel),
            1 => container::make(&self.counts, container::Kind::Barrel, pos, vel),
            2 => container::make(&self.counts, container::Kind::Capsule, pos, vel),
            3 => container::make(&self.counts, container::Kind::Egg, pos, vel),
            7..=13 => equipment::make(&self.counts, equipment::Kind::from_index(index)?, pos, vel),
            14 => msbomb::make(&self.counts, pos, vel),
            15 => bombhei::make(&self.counts, pos, vel),
            16 => nbumper::make(&self.counts, pos, vel),
            17 => shell::make(&self.counts, shell::Kind::Green, pos, vel),
            18 => shell::make(&self.counts, shell::Kind::Red, pos, vel),
            19 => mball::make(&self.counts, pos, vel),
            _ => utility::make(
                &self.counts,
                utility::Kind::from_index(index)?,
                pos,
                vel,
                self.camera_at_x,
            ),
        };
        if let Some((parent_pos, parent_coll)) = parent {
            map::run_default_collision(&mut item, parent_pos, parent_coll, surfaces);
        }
        if index == 3 && parent_kind == Some(ItemKind::MMonster(mmonster::Kind::MLucky)) {
            container::egg_from_mlucky(&mut item);
        }
        item.update_attack_positions();
        // `itMainSetAppearSpin(item_gobj, FALSE)`: slow, unsigned.
        item.spin_step = item.kind.spin_speed().unwrap_or(0.0) * core::f32::consts::PI / 18.0;
        let slot = self.alloc(item)?;
        let mut emit = crate::wpeffect::Emit::default();
        emit.push(crate::wpeffect::WeaponEffect::ItemSpawnSwirl(pos));
        self.fx.extend(self.order_len as u32 - 1, &emit);
        Some(slot)
    }

    /// `itMainMakeMonster` after its draw: `kind`'s maker from the open
    /// ball `ball`, then the ball's owner, team, player and handicap.
    pub fn make_mmonster<I, F>(
        &mut self,
        kind: mmonster::Kind,
        ball: &Item,
        surfaces: &F,
    ) -> Option<u8>
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let slot = self.make_mmonster_at(kind, ball, Vec3::new(0.0, 16.0, 0.0), surfaces)?;
        if kind == mmonster::Kind::Mew {
            if let Some(player) = ball.player.filter(|&p| p < 4) {
                self.mew_caught[player as usize] = true;
            }
        }
        Some(slot)
    }

    /// `itManagerMakeItemKind` of a Pokémon from the open ball `ball` at
    /// `vel`, with the ball's owner, team, player and handicap.
    fn make_mmonster_at<I, F>(
        &mut self,
        kind: mmonster::Kind,
        ball: &Item,
        vel: Vec3,
        surfaces: &F,
    ) -> Option<u8>
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        if self.pool.is_full() {
            return None;
        }
        let owners = self.owners;
        let mut monster = mmonster::make(&self.counts, kind, ball, vel, &owners, surfaces);
        monster.owner = ball.owner;
        monster.team = ball.team;
        monster.player = ball.player;
        monster.player_num = ball.player_num;
        monster.handicap = ball.handicap;
        self.alloc(monster)
    }

    /// A Pokémon from a Poké Ball resting at `pos` that `owner` (with
    /// `team`) threw, for captures and tests.
    pub fn spawn_mmonster<I, F>(
        &mut self,
        kind: mmonster::Kind,
        pos: Vec3,
        owner: Option<u8>,
        team: u8,
        surfaces: &F,
    ) -> Option<u8>
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let mut ball = mball::make(&self.counts, pos, Vec3::ZERO);
        ball.owner = owner;
        ball.player = owner;
        ball.player_num = owner;
        ball.team = team;
        self.make_mmonster(kind, &ball, surfaces)
    }

    /// `itManagerMakeAppearActor`, after the stage's ground is made.
    /// `points` are the stage's `nMPMapObjKindItem` positions.
    pub fn make_appear_actor(
        &mut self,
        stage_weights: Option<&[u8; 20]>,
        points: impl IntoIterator<Item = Vec3>,
    ) {
        self.appear = normal::AppearActor::new(self.normal_switches, stage_weights, points);
    }

    /// `itManagerAppearActorProcUpdate` (Item actor link, before the item
    /// link's main processes). `started` is past `nSCBattleGameStatusWait`.
    #[inline(never)]
    pub fn tick_appear<I, F>(&mut self, started: bool, surfaces: F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let can_alloc = !self.pool.is_full();
        let Some(spawn) = self
            .appear
            .as_mut()
            .and_then(|a| a.tick(started, can_alloc))
        else {
            return;
        };
        crate::sound::play_fgm(crate::sound::id::nSYAudioFGMItemSpawn1);
        self.make_setup_common(spawn.kind, None, spawn.pos, Vec3::ZERO, &surfaces);
    }
    /// Reads the weapon pool before the item processes: its free structs
    /// (an item's weapon maker fails without one) and the last weapon pass's
    /// rock events, which Onix reads in its update: a rock that left the
    /// stage (`itIwarkWeaponRockProcDead`) or met a new floor
    /// (`rumble_frame`).
    pub fn observe_weapons(&mut self, weapons: &mut crate::weapon::WeaponPool) {
        self.weapon_free = weapons.free_count() as u8;
        for (handle, dead) in weapons.take_rock_events() {
            let Some(slot) = self.slot_of(handle) else {
                continue;
            };
            if let Some(item) = self.pool.slot_value_mut(usize::from(slot)) {
                if matches!(item.kind, ItemKind::MMonster(_)) {
                    mmonster::rock_event(item, dead);
                }
            }
        }
    }

    /// Item-made weapons enter the weapon link before its main processes.
    pub fn flush_monster_shots(&mut self, weapons: &mut crate::weapon::WeaponPool) {
        // Mostly empty: taking it copied the whole queue each frame (RE-580).
        if self.monster_shots.iter().all(Option::is_none) {
            return;
        }
        for shot in core::mem::take(&mut self.monster_shots)
            .into_iter()
            .flatten()
        {
            weapons.spawn_monster_shot(shot);
        }
    }
    pub fn flush_effects(&mut self, sink: &mut dyn crate::effect::HitEffectSink) {
        for fx in self.fx.drain_sorted() {
            sink.weapon(&fx);
        }
    }
    /// Live items in link order.
    pub fn items(&self) -> impl Iterator<Item = &Item> + '_ {
        self.order[..self.order_len]
            .iter()
            .filter_map(|&s| self.pool.slot_value(usize::from(s)))
    }

    pub fn get(&self, slot: u8) -> Option<&Item> {
        self.pool.slot_value(usize::from(slot))
    }

    pub fn get_mut(&mut self, slot: u8) -> Option<&mut Item> {
        self.pool.slot_value_mut(usize::from(slot))
    }

    /// Writes a copied-out item back to its struct, which is still live.
    fn put(&mut self, slot: u8, item: Item) {
        let live = self.pool.slot_value_mut(usize::from(slot));
        debug_assert!(
            live.is_some(),
            "item struct {slot} was freed while copied out"
        );
        if let Some(live) = live {
            *live = item;
        }
    }

    pub fn active_count(&self) -> usize {
        self.order_len
    }

    /// `itManagerGetNextStructAlloc` plus the GObj link.
    fn alloc(&mut self, item: Item) -> Option<u8> {
        let slot = self.pool.insert(item).ok()?.index() as u8;
        self.landed[usize::from(slot)] = None;
        self.order[self.order_len] = slot;
        self.order_len += 1;
        Some(slot)
    }

    /// `itMainDestroyItem`: a held item leaves its fighter's hand.
    fn destroy(&mut self, slot: u8) {
        let Some(item) = self.pool.remove_at(usize::from(slot)) else {
            return;
        };
        if item.is_hold {
            if let Some(port) = item.owner {
                self.mark_released(port);
                // `ftParamSetHammerParams`' `ftParamTryUpdateItemMusic`.
                crate::music::request_update();
            }
        }
        if let Some(i) = self.order[..self.order_len].iter().position(|&s| s == slot) {
            self.order.copy_within(i + 1..self.order_len, i);
            self.order_len -= 1;
        }
    }

    fn mark_released(&mut self, port: u8) {
        if let Some(r) = self.released.get_mut(usize::from(port)) {
            *r = true;
        }
    }

    fn apply_effects(&mut self, effects: Effects) {
        if let Some(port) = effects.release_owner {
            self.mark_released(port);
            if let Some(q) = self.release_queries.get_mut(usize::from(port)) {
                *q = effects.release_query.or(*q);
            }
        }
    }

    /// Records the fighter's hold joints and position for this frame's item
    /// callbacks. Call after the fighter's tick.
    pub fn observe_owner(&mut self, f: &Fighter) {
        let Some(slot) = self.owners.get_mut(usize::from(f.port)) else {
            return;
        };
        *slot = Some(owner_view(f));
    }

    /// Writes this frame's item-side changes back to the fighter: a held item
    /// that exploded or was destroyed leaves its hand.
    pub fn sync_owner(&mut self, f: &mut Fighter) {
        let port = usize::from(f.port);
        if port < 4 && core::mem::take(&mut self.mew_caught[port]) {
            f.stats.emit(crate::spgame::live::Event::Mew);
        }
        // `itMainSetFighterRelease`'s `gmCollisionGetFighterPartsWorldPosition`
        // on the hand, made during the item's update (RE-511).
        if let Some(weight) = self.release_queries.get_mut(port).and_then(Option::take) {
            mark_hold_query(f, weight);
        }
        if port < self.released.len() && self.released[port] {
            self.released[port] = false;
            if let Some(held) = f.items.held {
                let still = self
                    .get(held.slot)
                    .is_some_and(|i| i.is_hold && i.owner == Some(f.port));
                if !still {
                    f.items.held = None;
                }
            }
        }
    }

    /// Every item as the CPU reads it, in link order
    /// ([`crate::computer::behave::World::items`]).
    pub fn cpu_sights(&self) -> impl Iterator<Item = crate::computer::behave::ItemSight> + '_ {
        self.order[..self.order_len]
            .iter()
            .filter_map(|&s| self.pool.slot_value(usize::from(s)))
            .map(|item| {
                let a = &item.attack;
                let mut attack_pos = [Vec2::ZERO; ATTACK_COLLS];
                for (p, at) in attack_pos.iter_mut().zip(&a.pos) {
                    *p = Vec2::new(at.pos_curr.x, at.pos_curr.y);
                }
                crate::computer::behave::ItemSight {
                    pos: item.pos,
                    owner: item.owner,
                    team: item.team,
                    kind: item.kind,
                    weight: item.weight,
                    is_allow_pickup: item.is_allow_pickup,
                    is_damage_all: item.is_damage_all,
                    floor_line: if item.ga == Ga::Ground {
                        item.floor_line()
                    } else {
                        None
                    },
                    coll: item.coll,
                    vel_x: item.vel_air.x,
                    lr: item.lr,
                    attack_live: !matches!(a.state, AttackState::Off | AttackState::New)
                        && a.interact_mask & INTERACT_FIGHTER != 0,
                    attack_size: a.size,
                    attack_count: a.count.min(ATTACK_COLLS),
                    attack_pos,
                }
            })
    }

    /// Fills the fighter's [`ItemView`] for its pickup search. Call right
    /// before the fighter's tick.
    pub fn publish(&self, f: &mut Fighter) {
        let mut view = ItemView::default();
        for (n, item) in self.order[..self.order_len]
            .iter()
            .filter_map(|&s| self.pool.slot_value(usize::from(s)).map(|i| (s, i)))
            .enumerate()
        {
            let (slot, item) = item;
            if item.is_allow_pickup {
                view.candidates[n] = Some(PickupCandidate {
                    item: held_item(slot, item),
                    pos: item.pos,
                    coll: item.coll,
                    floor_line: item.floor_line(),
                });
            }
        }
        f.items.held_multi = self
            .held_slot(f)
            .and_then(|s| self.get(s))
            .map_or(0, |i| i.multi);
        f.items.view = view;
    }

    /// Applies the fighter's [`ItemRequest`]s in order. Call right after the
    /// fighter's callbacks (its tick, or `ftMainProcParams` for a drop).
    // Keep this process boundary under LTO: inlining the map sweeps into
    // the PSP app loop overflows a MIPS PC16 branch (RE-352).
    #[inline(never)]
    pub fn take_requests<I, F>(&mut self, f: &mut Fighter, surfaces: F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let requests = core::mem::take(&mut f.items.requests);
        for request in requests.into_iter().flatten() {
            match request {
                ItemRequest::UseAmmo(cost) => {
                    if let Some(item) = self.held_slot(f).and_then(|s| self.get_mut(s)) {
                        item.multi = item.multi.wrapping_sub(cost);
                    }
                }
                ItemRequest::Scale(scale) => {
                    if let Some(item) = self.held_slot(f).and_then(|s| self.get_mut(s)) {
                        item.scale = Vec3::new(scale, scale, scale);
                    }
                }
                ItemRequest::HammerWarning => {
                    // `itHammerCommonSetColAnim`.
                    if let Some(item) = self.held_slot(f).and_then(|s| self.get_mut(s)) {
                        item.check_set_colanim(ColAnimId::ITEM_HAMMER_END, 0);
                    }
                }
                ItemRequest::MakeLinkBomb { pos } => {
                    let item = link_bomb::make(&self.counts, pos);
                    if let Some(slot) = self.alloc(item) {
                        self.set_fighter_hold(slot, f);
                    }
                }
                ItemRequest::Hold { slot } => {
                    if self.get(slot).is_some_and(|i| i.is_allow_pickup) {
                        self.set_fighter_hold(slot, f);
                    }
                }
                ItemRequest::Throw {
                    vel,
                    throw_mul,
                    is_smash,
                } => {
                    if let Some(slot) = self.held_slot(f) {
                        self.set_fighter_throw(slot, f, vel, throw_mul, is_smash, &surfaces);
                    }
                }
                ItemRequest::Drop { vel, throw_mul } => {
                    if let Some(slot) = self.held_slot(f) {
                        self.set_fighter_drop(slot, f, vel, throw_mul, &surfaces);
                    }
                }
                ItemRequest::Destroy => {
                    if let Some(slot) = self.held_slot(f) {
                        self.destroy(slot);
                    }
                    f.items.held = None;
                }
            }
        }
        let port = usize::from(f.port);
        if port < self.released.len() {
            self.released[port] = false;
        }
    }

    /// The struct the fighter holds. A fighter that asked to throw has
    /// already let go of its [`HeldItem`], so the item's side decides.
    fn held_slot(&self, f: &Fighter) -> Option<u8> {
        self.order[..self.order_len].iter().copied().find(|&s| {
            self.pool.values()[usize::from(s)]
                .as_ref()
                .is_some_and(|i| i.is_hold && i.owner == Some(f.port))
        })
    }

    /// A held item's attach joint (`gcAddXObjForDObjFixed(joint, 0x52)`,
    /// `func_ovl0_800C9F70`) reads the owner's hand through
    /// `func_ovl0_800C9A38` as the item draws, after the fighters, and only
    /// while `itDisplayCheckItemVisible` lets it draw. The marks reach the
    /// next frame's display when hitlag skips `ftMainPlayAnim` (RE-511).
    pub fn mark_held_display(&self, f: &Fighter) {
        if !f.is_item_show || f.is_invisible {
            return;
        }
        let Some(item) = self.held_slot(f).and_then(|s| self.get(s)) else {
            return;
        };
        if item.hidden {
            return;
        }
        let joint = match item.weight {
            ItemWeight::Heavy => crate::grab::itemheavy_joint(f.kind),
            ItemWeight::Light => Some(crate::item_throw::itemlight_joint(f.kind)),
        };
        if let Some(j) = joint {
            f.mark_joint_query_parent(j as u8);
        }
    }

    /// `itMainSetFighterHold`.
    fn set_fighter_hold(&mut self, slot: u8, f: &mut Fighter) {
        let view = owner_view(f);
        let Some(item) = self.get_mut(slot) else {
            return;
        };
        item.owner = Some(f.port);
        item.team = f.team;
        item.is_allow_pickup = false;
        item.is_hold = true;
        item.player = Some(f.port);
        item.player_num = Some(f.port);
        item.handicap = f.handicap;
        item.vel_air = Vec3::ZERO;
        map::set_air(item);
        item.pos = hold_pos(item, &view);
        // `dITMainProcHoldList`.
        match item.kind {
            ItemKind::Equipment(_) => equipment::hold(item),
            ItemKind::LinkBomb => link_bomb::hold_set_status(item),
            ItemKind::Container(_) => container::hold(item),
            ItemKind::MSBomb => msbomb::hold(item),
            ItemKind::BombHei => bombhei::hold(item),
            ItemKind::NBumper => nbumper::hold(item),
            ItemKind::Shell(_) => shell::hold(item),
            ItemKind::MBall => mball::hold(item, f.team, f.handicap),
            _ => {}
        }
        // A light item's pickup sound, or the fighter's `heavyget_sfx`
        // unless it has none (`nSYAudioFGMVoiceEnd`).
        if item.weight == ItemWeight::Light {
            crate::sound::play_fgm(crate::sound::id::nSYAudioFGMItemGet);
        } else if let Some(attr) = crate::motion::combat_attrs(f.kind) {
            if attr.heavyget_sfx != crate::sound::id::nSYAudioFGMVoiceEnd {
                crate::sound::play_fgm(attr.heavyget_sfx);
            }
        }
        crate::rumble::make(f, 6, 0);
        item.pickup_wait = PICKUP_WAIT_DEFAULT;
        f.items.held = Some(held_item(slot, item));
        f.items.held_multi = item.multi;
    }

    /// `itMainSetFighterRelease`.
    fn set_fighter_release<I, F>(
        item: &mut Item,
        view: &OwnerView,
        vel: Vec3,
        throw_mul: f32,
        surfaces: &F,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let hold = hold_pos(item, view);
        item.pos = Vec3::new(hold.x, hold.y, 0.0);
        map::run_default_collision(item, view.pos, view.coll, surfaces);
        item.is_hold = false;
        item.vel_air = vel * item.vel_scale;
        item.times_thrown = (item.times_thrown + 1) & 7;
        item.is_thrown = true;
        item.attack.throw_mul = throw_mul;
        // `ftParamSetHammerParams`' `ftParamTryUpdateItemMusic` (and the
        // Hammer's own `itHammer{Thrown,Dropped}SetStatus` one).
        crate::music::request_update();
        item.refresh_attack_coll();
    }

    /// `itMainSetFighterThrow`.
    fn set_fighter_throw<I, F>(
        &mut self,
        slot: u8,
        f: &mut Fighter,
        vel: Vec3,
        throw_mul: f32,
        is_smash: bool,
        surfaces: &F,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let view = owner_view(f);
        let Some(item) = self.get_mut(slot) else {
            return;
        };
        // itmain.c:382-390: a light item rumbles only on a smash throw.
        if item.weight != ItemWeight::Light {
            crate::rumble::make(f, if is_smash { 9 } else { 6 }, 0);
        } else if is_smash {
            crate::rumble::make(f, 6, 0);
        }
        // `dITMainProcThrownList`.
        match item.kind {
            ItemKind::Equipment(_) => equipment::release(item, false, f.facing.sign()),
            ItemKind::LinkBomb => link_bomb::thrown_set_status(item),
            ItemKind::Container(_) => container::thrown(item),
            ItemKind::MSBomb => msbomb::thrown(item),
            ItemKind::BombHei => bombhei::thrown(item),
            ItemKind::NBumper => nbumper::thrown(item),
            ItemKind::Shell(_) => shell::thrown(item),
            ItemKind::MBall => mball::thrown(item),
            _ => {}
        }
        Self::set_fighter_release(item, &view, vel, throw_mul, surfaces);
        item.attack.stat = f.stats.attack;
        crate::sound::play_fgm(if is_smash {
            item.attr.sounds.smash
        } else {
            item.attr.sounds.throw
        });
        // `itMainSetThrownSpin`.
        if let Some(spin) = item.kind.spin_speed() {
            item.spin_step =
                spin * if is_smash {
                    -0.366_519_15
                } else {
                    -core::f32::consts::PI / 18.0
                } * if vel.x < 0.0 { -1.0 } else { 1.0 };
        }
        f.items.held = None;
    }

    /// `itMainSetFighterDrop`.
    fn set_fighter_drop<I, F>(
        &mut self,
        slot: u8,
        f: &mut Fighter,
        vel: Vec3,
        throw_mul: f32,
        surfaces: &F,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let view = owner_view(f);
        let Some(item) = self.get_mut(slot) else {
            return;
        };
        if item.kind == ItemKind::LinkBomb {
            link_bomb::dropped_set_status(item);
        } else if let ItemKind::Container(k) = item.kind {
            container::dropped(item);
            item.spin_step = k.spin_speed() * 0.314_159_27 * if vel.x >= 0.0 { 1.0 } else { -1.0 };
        } else {
            // `dITMainProcDroppedList`.
            match item.kind {
                ItemKind::Utility(utility::Kind::Tomato | utility::Kind::Heart) => {
                    utility::dropped(item)
                }
                ItemKind::Equipment(_) => equipment::release(item, true, f.facing.sign()),
                ItemKind::MSBomb => msbomb::dropped(item),
                ItemKind::BombHei => bombhei::dropped(item),
                ItemKind::NBumper => nbumper::dropped(item),
                ItemKind::Shell(_) => shell::dropped(item),
                ItemKind::MBall => mball::dropped(item),
                _ => {}
            }
        }
        Self::set_fighter_release(item, &view, vel, throw_mul, surfaces);
        item.attack.stat = crate::spgame::live::AttackStat {
            flags: crate::spgame::live::Flags(crate::spgame::bonus::HitAttackId::ItemThrow as u16),
            count: f.stats.attack.count,
        };
        crate::sound::play_fgm(item.attr.sounds.drop);
        f.items.held = None;
    }

    /// `itNessPKFireMakeItem` for each flame the weapon pool queued. A flame
    /// that found an item slot makes its particle in `effects` at the
    /// spawn position.
    #[inline(never)]
    pub fn take_weapon_spawns<I, F>(
        &mut self,
        weapons: &mut crate::weapon::WeaponPool,
        surfaces: F,
        effects: &mut dyn crate::effect::HitEffectSink,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        for spawn in weapons.take_item_spawns() {
            let pos = spawn.pos;
            let item = pk_fire::make(&self.counts, spawn, &surfaces);
            if let Some(slot) = self.alloc(item) {
                let xf = effects.pk_fire_flame(pos);
                if let Some(item) = self.pool.slot_value_mut(usize::from(slot)) {
                    item.vars.pkfire_xf = (xf != crate::particle::NIL).then_some(xf);
                }
            }
        }
    }

    /// `itProcessProcItemMain` for every item, in link order. Call once per
    /// frame after the fighters and before the weapons. `fighters` holds
    /// every fighter's `TopN` translation in link order
    /// ([`pakkun::fighter_top`]).
    #[inline(never)]
    pub fn tick<I, F>(
        &mut self,
        surfaces: F,
        bounds: Option<BlastZone>,
        fighters: &[Vec3],
        anims: &mut dyn ItemAnims,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        self.tick_with_effects(
            surfaces,
            bounds,
            fighters,
            anims,
            &mut crate::effect::NoEffects,
        );
    }

    /// Item main with direct effect-manager calls, preserving maker RNG
    /// before container contents are selected.
    #[inline(never)]
    pub fn tick_with_effects<I, F>(
        &mut self,
        surfaces: F,
        bounds: Option<BlastZone>,
        fighters: &[Vec3],
        anims: &mut dyn ItemAnims,
        effects_sink: &mut dyn crate::effect::HitEffectSink,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let owners = self.owners;
        let mut events = self.events;
        let mut shots = self.monster_shots;
        let mut weapon_free = self.weapon_free;
        // gcRunGObjProcess reads priority_next after the callback. Makers
        // append to the live link, so their main processes run in this pass.
        let mut cursor = 0;
        let mut link = 0;
        while cursor < self.order_len {
            let slot = self.order[cursor];
            let Some(mut item) = self.pool.slot_value(usize::from(slot)).cloned() else {
                unreachable!("live item link names an empty struct");
            };
            let handle = self.handle_of(slot);
            let mut effects = Effects::default();
            let mut push = |e| push_event(&mut events, e);
            let mut emit = crate::wpeffect::Emit::default();
            let mut spawn = ShotBuf {
                shots: &mut shots,
                free: &mut weapon_free,
            };
            let mut common = CommonPort {
                pool: self,
                surfaces: &surfaces,
                effects: effects_sink,
            };
            let mut ctx = ProcCtx {
                common: &mut common,
                owners: &owners,
                fighters,
                anims: &mut *anims,
                events: &mut push,
                shots: &mut spawn,
                fx: &mut emit,
                bounds,
                handle,
            };
            let alive = process_main(&mut item, &mut ctx, &surfaces, bounds, &mut effects);
            if !alive {
                item.push_destroy_dust(&mut emit);
            }
            self.put(slot, item);
            self.fx.extend(link as u32, &emit);
            self.apply_effects(effects);
            if !alive {
                self.destroy(slot);
            } else {
                cursor += 1;
            }
            link += 1;
        }
        self.events = events;
        self.monster_shots = shots;
        self.weapon_free = weapon_free;
    }

    /// `itProcessProcHitCollisions` for every item. `fighters` supplies the
    /// reflectors' current facing; call after `ftMainProcParams`.
    pub fn resolve<I, F>(&mut self, fighters: &[&Fighter], anims: &mut dyn ItemAnims, surfaces: F)
    where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        self.resolve_with_effects(fighters, anims, surfaces, &mut crate::effect::NoEffects);
    }
    #[inline(never)]
    pub fn resolve_with_effects<I, F>(
        &mut self,
        fighters: &[&Fighter],
        anims: &mut dyn ItemAnims,
        surfaces: F,
        effects_sink: &mut dyn crate::effect::HitEffectSink,
    ) where
        F: Fn() -> I,
        I: IntoIterator<Item = MapSurface>,
    {
        let mut events = self.events;
        // Collision callbacks can make container contents too. Their
        // priority-0 process runs now; priority 3 has already passed.
        let mut cursor = 0;
        let mut link = 0;
        while cursor < self.order_len {
            let slot = self.order[cursor];
            let Some(mut item) = self.pool.slot_value(usize::from(slot)).cloned() else {
                unreachable!("live item link names an empty struct");
            };
            let mut push = |e| push_event(&mut events, e);
            let mut emit = crate::wpeffect::Emit::default();
            let mut common = CommonPort {
                pool: self,
                surfaces: &surfaces,
                effects: effects_sink,
            };
            let alive = hit_collisions(
                &mut item,
                fighters,
                anims,
                &mut push,
                &mut common,
                &mut emit,
            );
            if !alive {
                item.push_destroy_dust(&mut emit);
            }
            self.fx.extend(link as u32, &emit);
            self.put(slot, item);
            if !alive {
                self.destroy(slot);
            } else {
                cursor += 1;
            }
            link += 1;
        }
        self.events = events;
    }

    /// The stage calls this frame's items made, in order.
    pub fn take_stage_events(&mut self) -> impl Iterator<Item = StageItemEvent> {
        core::mem::take(&mut self.events).into_iter().flatten()
    }

    /// The live struct a stage handle names.
    fn slot_of(&self, handle: u32) -> Option<u8> {
        // The slot is the low byte; bits 8-15 are never set.
        let h = Handle::from_bits(handle & 0xFFFF_00FF);
        self.pool.get(h).map(|_| h.index() as u8)
    }

    fn handle_of(&self, slot: u8) -> u32 {
        u32::from(slot) | (u32::from(self.pool.serial(usize::from(slot)).unwrap_or(0)) << 16)
    }

    /// Records this frame's landed item hits in the thrower's stale queue
    /// (`ftParamUpdateStaleQueue` from `ftMainUpdateDamageStatItem`).
    pub fn record_landed(&mut self, owner: &mut Fighter) {
        for landed in &mut self.landed {
            if let Some((port, id, count)) = *landed {
                if port == owner.port {
                    owner.stale.push(id, count);
                    *landed = None;
                }
            }
        }
    }
}

fn push_event(events: &mut [Option<StageItemEvent>; STAGE_EVENTS_MAX], e: StageItemEvent) {
    if let Some(slot) = events.iter_mut().find(|s| s.is_none()) {
        *slot = Some(e);
    }
}

impl crate::stage::StageItems for ItemPool {
    fn force_monster_kind(&self) -> u8 {
        self.force_monster_kind
    }

    /// `itManagerMakeItemSetupCommon` with `ITEM_FLAG_PARENT_GROUND`. A
    /// stage item has no owner, so its `motion_count` never reaches a stale
    /// queue. Ground Pokémon use the same allocation and handle rules.
    fn make_item(&mut self, kind: crate::stage::StageItem, pos: Vec3) -> Option<u32> {
        use crate::stage::StageItem;
        let item = match kind {
            StageItem::Target(i) => target::make(&self.counts, pos, i),
            StageItem::Bonus2Bumper(i) => {
                let mut item = gbumper::make(&self.counts, pos, false);
                item.vars.bonus2_bumper_joint = Some(i);
                item
            }
            StageItem::Bumper { castle, joint } => {
                let mut item = gbumper::make(&self.counts, pos, castle);
                item.vars.bonus3_bumper_joint = joint;
                item
            }
            StageItem::TaruBomb => tarubomb::make(&self.counts, pos),
            StageItem::PowerBlock => power_block::make(&self.counts, pos),
            StageItem::Pakkun(i) => pakkun::make(&self.counts, i, pos),
            StageItem::Monster(id) => {
                let kind = monsters::Kind::from_id(id)?;
                if self.pool.is_full() {
                    return None;
                }
                monsters::make(&self.counts, kind, pos, &mut self.monster_attack_prev)
            }
        };
        let slot = self.alloc(item)?;
        Some(self.handle_of(slot))
    }

    fn item_pos_width(&self, handle: u32) -> Option<(Vec3, f32)> {
        let item = self.get(self.slot_of(handle)?)?;
        Some((item.pos, item.coll.width))
    }

    fn set_item_x(&mut self, handle: u32, x: f32) {
        if let Some(item) = self.slot_of(handle).and_then(|s| self.get_mut(s)) {
            item.pos.x = x;
        }
    }

    fn pakkun_set_wait_fighter(&mut self, handle: u32) {
        if let Some(item) = self.slot_of(handle).and_then(|s| self.get_mut(s)) {
            pakkun::set_wait_fighter(item);
        }
    }
}

/// What an item's callbacks reach besides the item itself.
struct ProcCtx<'a> {
    common: &'a mut dyn normal::CommonItems,
    owners: &'a [Option<OwnerView>; 4],
    fighters: &'a [Vec3],
    anims: &'a mut dyn ItemAnims,
    events: &'a mut dyn FnMut(StageItemEvent),
    shots: &'a mut dyn mmonster::ShotSink,
    fx: &'a mut crate::wpeffect::Emit,
    bounds: Option<BlastZone>,
    /// The item's own handle ([`ItemPool::handle_of`]).
    handle: u32,
}

/// The frame's item-made weapons, made in the weapon link by
/// [`ItemPool::flush_monster_shots`]; `free` counts the weapon structs left.
struct ShotBuf<'a> {
    shots: &'a mut [Option<crate::monster_weapon::MonsterShot>; ITEM_ALLOC_MAX],
    free: &'a mut u8,
}

impl mmonster::ShotSink for ShotBuf<'_> {
    fn has_free(&self) -> bool {
        *self.free > 0 && self.shots.iter().any(Option::is_none)
    }
    fn push(&mut self, shot: crate::monster_weapon::MonsterShot) {
        if !self.has_free() {
            return;
        }
        if let Some(s) = self.shots.iter_mut().find(|s| s.is_none()) {
            *s = Some(shot);
            *self.free -= 1;
        }
    }
}

fn owner_view(f: &Fighter) -> OwnerView {
    let light = crate::item_throw::itemlight_joint(f.kind);
    let heavy = crate::grab::itemheavy_joint(f.kind).unwrap_or(0);
    OwnerView {
        pos: f.pos,
        facing: f.facing.sign(),
        coll: f.coll,
        team: f.team,
        hold_light: f.joint_world(light as u8, Vec3::ZERO),
        hold_heavy: f.joint_world(heavy as u8, Vec3::ZERO),
    }
}

fn held_item(slot: u8, item: &Item) -> HeldItem {
    HeldItem {
        slot,
        kind: item.kind,
        ty: item.ty,
        weight: item.weight,
    }
}

/// `itMainSetFighterHold` and `itMainSetFighterRelease` read the hand
/// through `gmCollisionGetFighterPartsWorldPosition`, which marks the
/// joint's chain queried (RE-511). The fighter's own process calls them, so
/// the mark is made where the fighter queues the request: one made in its
/// update loses TopN's mark to `ftMainProcPhysicsMap`'s clear, as on the N64.
pub(crate) fn mark_hold_query(f: &Fighter, weight: ItemWeight) {
    let joint = match weight {
        ItemWeight::Heavy => crate::grab::itemheavy_joint(f.kind),
        ItemWeight::Light => Some(crate::item_throw::itemlight_joint(f.kind)),
    };
    if let Some(j) = joint {
        f.mark_joint_query(j as u8);
    }
}

fn hold_pos(item: &Item, view: &OwnerView) -> Vec3 {
    match item.weight {
        ItemWeight::Heavy => view.hold_heavy,
        ItemWeight::Light => view.hold_light,
    }
}

/// `itProcessProcItemMain`. Returns whether the item lives on.
fn process_main<I, F>(
    item: &mut Item,
    ctx: &mut ProcCtx<'_>,
    surfaces: &F,
    bounds: Option<BlastZone>,
    effects: &mut Effects,
) -> bool
where
    F: Fn() -> I,
    I: IntoIterator<Item = MapSurface>,
{
    if item.hitlag_tics > 0 {
        item.hitlag_tics -= 1;
    }
    let target = item.anim_target();
    if !item.anim_made {
        item.anim_made = true;
        ctx.anims.make(target);
    }
    if item.hitlag_tics == 0 {
        item.anim_ticks = item.anim_ticks.wrapping_add(1);
        if target != ItemAnimTarget::Untracked {
            let write = ctx.anims.play(target);
            item.apply_root_write(write);
        }
    }
    if item.hitlag_tics == 0 && !proc_update(item, ctx, surfaces, effects) {
        return false;
    }
    let owners = ctx.owners;
    if item.is_allow_pickup {
        item.pickup_wait = item.pickup_wait.wrapping_sub(1) & 0xFFF;
        if item.pickup_wait <= DESPAWN_FLASH_BEGIN {
            if item.pickup_wait == 0 {
                // `efManagerSparkleWhiteScaleMakeEffect(translate, 1.0F)`,
                // then `itMainDestroyItem`.
                ctx.fx
                    .push(crate::wpeffect::WeaponEffect::SparkleWhiteScale(item.pos));
                return false;
            }
            if !item.pickup_wait.is_multiple_of(2) {
                item.hidden = !item.hidden;
            }
        }
        if item.arrow_timer == 0 {
            item.arrow_timer = ARROW_FLASH_INT;
        }
        item.arrow_timer -= 1;
    } else if !matches!(
        item.status,
        ItemStatus::LinkBomb(link_bomb::Status::Explode)
            | ItemStatus::MSBomb(msbomb::Status::Explode)
            | ItemStatus::BombHei(bombhei::Status::Explode)
            | ItemStatus::NBumper(nbumper::Status::GDisappear)
            | ItemStatus::Monster(monsters::Status::Explode)
            | ItemStatus::Container(container::Status::Explode)
            | ItemStatus::Container(container::Status::Roll)
    ) {
        // `item_gobj->flags = GOBJ_FLAG_NONE`, except that the explosions
        // and the Bumper's blink hide the root DObj rather than the GObj.
        item.hidden = false;
    }
    if item.is_hold {
        if let Some(view) = item
            .owner
            .and_then(|p| owners.get(usize::from(p)).copied().flatten())
        {
            item.pos = hold_pos(item, &view);
        }
        item.update_colanim();
        return true;
    }
    item.pos_prev = item.pos;
    if item.hitlag_tics == 0 {
        item.pos += item.vel_air;
    }
    // `itProcessProcItemMain` carries surface attachments before the bounds
    // gate, including hitlag frames. The map callback consumes this carried
    // target. An attached item follows its own line; a grounded one its
    // floor.
    let attached = item
        .attach_line
        .filter(|&line| crate::map::line_exists(surfaces, line));
    if let Some(line) = attached {
        item.pos += crate::map::line_speed(surfaces, line);
    } else if item.ga == Ga::Ground {
        if let Some(line) = item.floor.line {
            item.pos += crate::map::line_speed(surfaces, line);
        }
    }
    if let Some(b) = bounds {
        if item.pos.y < b.bottom
            || item.pos.x > b.right
            || item.pos.x < b.left
            || item.pos.y > b.top
        {
            // `ip->proc_dead`, which only a knocked-out Piranha Plant has.
            match item.status {
                ItemStatus::Pakkun(pakkun::Status::Damaged) => pakkun::proc_dead(item, ctx.anims),
                _ => return false,
            }
        }
    }
    if has_proc_map(item) {
        item.mask_prev = item.mask_curr;
        item.mask_curr = 0;
        if !proc_map(item, surfaces, ctx.common, ctx.fx) {
            return false;
        }
    }
    item.update_attack_positions();
    item.update_attack_records();
    item.update_colanim();
    true
}

/// `ip->proc_update`. Returns whether the item lives on.
fn proc_update<I, F>(
    item: &mut Item,
    ctx: &mut ProcCtx<'_>,
    surfaces: &F,
    effects: &mut Effects,
) -> bool
where
    F: Fn() -> I,
    I: IntoIterator<Item = MapSurface>,
{
    match item.status {
        ItemStatus::Target => true,
        ItemStatus::Container(s) => container::update(item, s, ctx.fx),
        ItemStatus::Utility(s) => utility::update(item, s),
        ItemStatus::Equipment(s) => equipment::update(item, s),
        ItemStatus::MSBomb(s) => msbomb::update(item, s, ctx.owners, ctx.fx),
        ItemStatus::BombHei(s) => bombhei::update(item, s, ctx.owners, surfaces, ctx.fx),
        ItemStatus::NBumper(s) => nbumper::update(item, s, surfaces),
        ItemStatus::Shell(s) => shell::update(item, s, ctx.owners, surfaces, ctx.fx),
        ItemStatus::MBall(s) => match mball::update(item, s, ctx.common) {
            mball::Update::Live => true,
            mball::Update::MakeMonster => {
                ctx.common.make_monster(item);
                false
            }
        },
        ItemStatus::PKFire(s) => pk_fire::proc_update(item, s, ctx.fx),
        ItemStatus::LinkBomb(s) => link_bomb::proc_update(item, s, ctx.owners, surfaces, effects),
        ItemStatus::GBumper(_) => gbumper::proc_update(item),
        ItemStatus::PowerBlock(s) => power_block::proc_update(item, s, ctx.anims, ctx.events),
        ItemStatus::Pakkun(s) => pakkun::proc_update(item, s, ctx.fighters, ctx.anims),
        ItemStatus::TaruBomb(s) => tarubomb::update(item, s),
        ItemStatus::Monster(s) => monsters::proc_update(
            item, s, ctx.anims, ctx.events, ctx.shots, ctx.fx, ctx.common,
        ),
        ItemStatus::MMonster(s) => mmonster::update(
            item,
            s,
            &mut mmonster::Ctx {
                owners: ctx.owners,
                bounds: ctx.bounds,
                shots: &mut *ctx.shots,
                fx: &mut *ctx.fx,
                common: &mut *ctx.common,
                handle: ctx.handle,
            },
        ),
    }
}

/// Whether the status has a `proc_map`: the stage items have none, so
/// `itProcessProcItemMain` leaves their map masks alone.
fn has_proc_map(item: &Item) -> bool {
    match item.status {
        ItemStatus::Equipment(s) => return s != equipment::Status::Hold,
        ItemStatus::MSBomb(s) => return msbomb::has_proc_map(s),
        ItemStatus::BombHei(s) => return bombhei::has_proc_map(s),
        ItemStatus::NBumper(s) => return nbumper::has_proc_map(s),
        ItemStatus::Shell(s) => return shell::has_proc_map(s),
        ItemStatus::MBall(s) => return mball::has_proc_map(s),
        ItemStatus::MMonster(s) => return mmonster::has_proc_map(item, s),
        ItemStatus::TaruBomb(s) => return tarubomb::has_proc_map(s),
        _ => {}
    }
    matches!(
        item.status,
        ItemStatus::PKFire(_)
            | ItemStatus::LinkBomb(_)
            | ItemStatus::Utility(_)
            | ItemStatus::Container(
                container::Status::Init
                    | container::Status::Wait
                    | container::Status::Fall
                    | container::Status::Thrown
                    | container::Status::Dropped
                    | container::Status::Roll
            )
    )
}

/// `ip->proc_map`. Returns whether the item lives on.
fn proc_map<I, F>(
    item: &mut Item,
    surfaces: &F,
    common: &mut dyn normal::CommonItems,
    fx: &mut crate::wpeffect::Emit,
) -> bool
where
    F: Fn() -> I,
    I: IntoIterator<Item = MapSurface>,
{
    match item.status {
        ItemStatus::Container(s) => return container::proc_map(item, s, surfaces, common, fx),
        ItemStatus::Utility(s) => return utility::proc_map(item, s, surfaces),
        ItemStatus::Equipment(s) => return equipment::proc_map(item, s, surfaces),
        ItemStatus::MSBomb(s) => return msbomb::proc_map(item, s, surfaces, common),
        ItemStatus::BombHei(s) => return bombhei::proc_map(item, s, surfaces),
        ItemStatus::NBumper(s) => return nbumper::proc_map(item, s, surfaces),
        ItemStatus::Shell(s) => return shell::proc_map(item, s, surfaces),
        ItemStatus::MBall(s) => return mball::proc_map(item, s, surfaces, common),
        ItemStatus::MMonster(s) => return mmonster::proc_map(item, s, surfaces),
        ItemStatus::TaruBomb(s) => return tarubomb::proc_map(item, s, surfaces, common, fx),
        ItemStatus::PKFire(s) => pk_fire::proc_map(item, s, surfaces),
        ItemStatus::LinkBomb(s) => link_bomb::proc_map(item, s, surfaces),
        ItemStatus::Target
        | ItemStatus::GBumper(_)
        | ItemStatus::PowerBlock(_)
        | ItemStatus::Pakkun(_)
        | ItemStatus::Monster(_) => {}
    }
    true
}

/// The kind's callback for one `itProcessProcHitCollisions` event, or
/// `None` without one. `Some(false)` destroys the item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HitProc {
    Damage,
    Hit,
    Hop,
    Shield,
    SetOff,
    Reflector,
}

/// One item callback's reach into the runtime and the stage.
struct HitCtx<'a> {
    common: &'a mut dyn normal::CommonItems,
    fx: &'a mut crate::wpeffect::Emit,
    anims: &'a mut dyn ItemAnims,
    events: &'a mut dyn FnMut(StageItemEvent),
}

/// `reflector` is the reflecting fighter's facing and X position.
fn run_hit_proc(
    item: &mut Item,
    proc: HitProc,
    reflector: (f32, f32),
    ctx: &mut HitCtx<'_>,
) -> Option<bool> {
    let reflector_lr = reflector.0;
    match item.status {
        ItemStatus::Target => target::hit(item, proc, ctx),
        ItemStatus::Container(s) => container::hit(item, s, proc, ctx.common, ctx.fx),
        ItemStatus::Utility(s) => utility::hit_proc(item, s, proc),
        ItemStatus::Equipment(s) => equipment::hit(item, s, proc, reflector_lr),
        ItemStatus::MSBomb(s) => msbomb::hit_proc(item, s, proc, reflector_lr, ctx.fx),
        ItemStatus::BombHei(s) => bombhei::hit_proc(item, s, proc, reflector_lr, ctx.fx),
        ItemStatus::NBumper(s) => nbumper::hit_proc(item, s, proc, reflector_lr),
        ItemStatus::Shell(s) => shell::hit_proc(item, s, proc, reflector),
        ItemStatus::MBall(s) => mball::hit_proc(item, s, proc),
        ItemStatus::PKFire(s) => pk_fire::hit_proc(item, s, proc, ctx.fx),
        ItemStatus::LinkBomb(s) => link_bomb::hit_proc(item, s, proc, reflector_lr),
        ItemStatus::GBumper(_) => gbumper::hit_proc(item, proc),
        ItemStatus::PowerBlock(s) => {
            power_block::hit_proc(item, s, proc, ctx.anims, ctx.fx, ctx.events)
        }
        ItemStatus::Pakkun(s) => pakkun::hit_proc(item, s, proc, ctx.anims),
        ItemStatus::TaruBomb(s) => tarubomb::hit_proc(item, s, proc, ctx.common, ctx.fx),
        ItemStatus::Monster(s) => monsters::hit_proc(item, s, proc, ctx.anims, ctx.events),
        ItemStatus::MMonster(s) => mmonster::hit_proc(item, s, proc),
    }
}

/// `itProcessProcHitCollisions`. Returns whether the item lives on.
fn hit_collisions(
    item: &mut Item,
    fighters: &[&Fighter],
    anims: &mut dyn ItemAnims,
    events: &mut dyn FnMut(StageItemEvent),
    common: &mut dyn normal::CommonItems,
    fx: &mut crate::wpeffect::Emit,
) -> bool {
    let ctx = &mut HitCtx {
        anims,
        events,
        common,
        fx,
    };
    if item.damage_queue != 0 {
        item.percent_damage = (item.percent_damage + item.damage_queue).min(PERCENT_DAMAGE_MAX);
        item.damage_lag = item.damage_queue;
        if run_hit_proc(item, HitProc::Damage, (0.0, 0.0), ctx) == Some(false) {
            return false;
        }
    }
    if (item.hit_normal_damage != 0 || item.hit_refresh_damage != 0)
        && run_hit_proc(item, HitProc::Hit, (0.0, 0.0), ctx) == Some(false)
    {
        return false;
    }
    if item.hit_shield_damage != 0 {
        let mut hopped = false;
        if item.attack.can_hop && item.ga == Ga::Air && item.shield_collide_angle < HOP_ANGLE {
            item.shield_collide_angle = (item.shield_collide_angle - DEG_90).max(0.0);
            if run_hit_proc(item, HitProc::Hop, (0.0, 0.0), ctx) == Some(false) {
                return false;
            }
            hopped = true;
        }
        if !hopped && run_hit_proc(item, HitProc::Shield, (0.0, 0.0), ctx) == Some(false) {
            return false;
        }
    }
    if item.hit_attack_damage != 0
        && run_hit_proc(item, HitProc::SetOff, (0.0, 0.0), ctx) == Some(false)
    {
        return false;
    }
    if let Some(port) = item.reflect_by {
        let reflector = fighters.iter().find(|f| f.port == port);
        item.owner = Some(port);
        item.player = Some(port);
        item.player_num = Some(port);
        if let Some(r) = reflector {
            item.team = r.team;
            item.handicap = r.handicap;
            item.attack.stat = r.stats.attack;
        }
        let lr = reflector.map_or(1.0, |r| r.facing.sign());
        let x = reflector.map_or(item.pos.x, |r| r.pos.x);
        if run_hit_proc(item, HitProc::Reflector, (lr, x), ctx) == Some(false) {
            return false;
        }
        if !item.is_static_damage {
            item.attack.damage =
                ((item.attack.damage as f32 * REFLECT_MUL + REFLECT_ADD) as i32).min(REFLECT_MAX);
        }
    }
    if item.damage_lag != 0 {
        item.hitlag_tics = u32::from(crate::combat::hitlag_frames(
            item.damage_lag,
            crate::status::Status::Wait.into(),
            1.0,
        ));
    }
    item.hit_normal_damage = 0;
    item.hit_refresh_damage = 0;
    item.hit_attack_damage = 0;
    item.hit_shield_damage = 0;
    item.reflect_by = None;
    item.damage_highest = 0;
    item.damage_queue = 0;
    item.damage_lag = 0;
    item.damage_knockback = 0.0;
    true
}

/// A direct manager call can allocate while the parent callback runs. The
/// child joins the pool immediately, so later searches see it this frame.
struct CommonPort<'a, F> {
    pool: &'a mut ItemPool,
    surfaces: &'a F,
    effects: &'a mut dyn crate::effect::HitEffectSink,
}
impl<I, F> normal::CommonItems for CommonPort<'_, F>
where
    F: Fn() -> I,
    I: IntoIterator<Item = MapSurface>,
{
    fn smash_container(&mut self, pos: Vec3, piece: crate::effect::SmashPiece) {
        self.effects.container_smash(pos, piece);
    }
    fn mball_rays(&mut self, pos: Vec3) -> Option<u32> {
        self.effects.mball_rays(pos)
    }
    fn move_display(&mut self, seq: u32, pos: Vec3) {
        self.effects.move_display(seq, pos);
    }
    fn rumble_player(&mut self, port: u8, id: u8, len: i32) {
        self.pool
            .rumble
            .push(crate::rumble::Cmd::MakeIfMan { port, id, len });
    }
    fn eggs_enabled(&self) -> bool {
        self.pool.normal_switches.enabled(3)
    }
    fn make_egg(&mut self, parent: &Item, pos: Vec3, vel: Vec3) -> bool {
        if self.pool.pool.is_full() {
            return false;
        }
        let mut egg = container::make(&self.pool.counts, container::Kind::Egg, pos, vel);
        map::run_default_collision(&mut egg, parent.pos, parent.coll, self.surfaces);
        // Ground Chansey is GLucky, not MLucky: no direction RNG here.
        egg.update_attack_positions();
        self.pool.alloc(egg).is_some()
    }
    fn open_container(&mut self, parent: &mut Item) -> bool {
        // `itMainMakeContainerItem`.
        let Some(kind) = self.pool.normal_drops.choose().filter(|&k| k <= 19) else {
            return false;
        };
        let vel = Vec3::new(0.0, CONTAINER_VEL_Y[usize::from(kind)], 0.0);
        let parent_at = (parent.pos, parent.coll);
        if self
            .pool
            .make_setup_common(kind, Some(parent_at), parent.pos, vel, self.surfaces)
            .is_some()
        {
            // `itMainSetAppearSpin(parent_gobj, TRUE)`.
            parent.spin_step =
                parent.kind.spin_speed().unwrap_or(0.0) * 16.0 * core::f32::consts::PI / 180.0;
        }
        true
    }
    fn make_monster(&mut self, parent: &Item) {
        // `itMBallCommonProcUpdate` (`itmball.c:320`): a forced kind skips
        // `itMainMakeMonster`'s draw and bookkeeping, makes the Pokémon at
        // rest and records no Mew.
        let force = self.pool.force_monster_kind;
        if force != 0 {
            if let Some(kind) = mmonster::Kind::from_item_kind(force + MBALL_MONSTER_START - 1) {
                self.pool
                    .make_mmonster_at(kind, parent, Vec3::ZERO, self.surfaces);
            }
            return;
        }
        // `itMainMakeMonster`: the draw and its bookkeeping, then the maker,
        // then the ball's owner, team, player, handicap and Mew record.
        let index = self.pool.monster_data.choose(self.pool.unlock_newcomers);
        if let Some(kind) = mmonster::Kind::from_item_kind(index) {
            self.pool.make_mmonster(kind, parent, self.surfaces);
        }
    }
    fn make_common_egg(&mut self, parent: &Item, pos: Vec3, vel: Vec3) -> Option<i8> {
        let slot = self.pool.make_setup_common_from(
            3,
            Some((parent.pos, parent.coll)),
            Some(parent.kind),
            pos,
            vel,
            self.surfaces,
        )?;
        Some(self.pool.get(slot).map_or(1, |egg| egg.lr as i8))
    }
    fn open_crate(&mut self, parent: &mut Item) -> bool {
        // `itBoxCommonCheckSpawnItems`, after the smash effect.
        let drops = self.pool.normal_drops;
        let Some(mut kind) = drops.choose().filter(|&k| k <= 19) else {
            return false;
        };
        let (count, first) = match crate::rng::rand_int_range(5) {
            0 | 1 => (1, 0),
            2 => (2, 1),
            _ => (3, 3),
        };
        let parent_at = (parent.pos, parent.coll);
        let identical = crate::rng::rand_int_range(32) == 0;
        for (j, &(x, y)) in BOX_SPAWN_VELOCITIES[first..first + count]
            .iter()
            .enumerate()
        {
            if !identical && j != 0 {
                kind = drops.choose_utility().unwrap_or(kind);
            }
            let vel = Vec3::new(x, y, 0.0);
            self.pool
                .make_setup_common(kind, Some(parent_at), parent.pos, vel, self.surfaces);
        }
        crate::sound::play_fgm(crate::sound::id::nSYAudioFGMFireFlowerShoot);
        true
    }
}

/// `llITCommonDataContainerVelocitiesY` (file 251 + 0), by `ITKind`.
static CONTAINER_VEL_Y: ssb_tables::Table<[f32; 20]> =
    ssb_tables::Table::new(ssb_tables::TableId::ContainerVelocitiesY);
/// `dITBoxItemSpawnVelocities`: one item, two, then three.
static BOX_SPAWN_VELOCITIES: ssb_tables::Decoded<[(f32, f32); 6]> =
    ssb_tables::Decoded::new(|| {
        let v = *crate::d_arrays::IT_BOX_ITEM_SPAWN_VELOCITIES;
        let mut out = [(0.0, 0.0); 6];
        let mut i = 0;
        while i < out.len() {
            out[i] = (v[i][0], v[i][1]);
            i += 1;
        }
        out
    });
