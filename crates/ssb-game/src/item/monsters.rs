//! Saffron City's five ground Pokémon (`itglucky.c`, `itmarumine.c`,
//! `ithitokage.c`, `itfushigibana.c`, `itporygon.c`). Their animations
//! write local X/Y each play; the callbacks add the map object's offset.

use super::{HitProc, Item, ItemAnims, ItemAttributes, ItemKind, ItemStatus, StageItemEvent};
use crate::combat::{AttackState, Element, HitStatus};
use crate::monster_weapon::MonsterShot;
use crate::wpeffect::{Emit, WeaponEffect as Fx};
use ssb_engine::math::{sin_cos, Vec3};

/// `nITKindGroundMonsterStart` order, also the gate's random IDs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Chansey,
    Electrode,
    Charmander,
    Venusaur,
    Porygon,
}

impl Kind {
    pub fn from_id(id: u8) -> Option<Self> {
        Some(match id {
            0 => Self::Chansey,
            1 => Self::Electrode,
            2 => Self::Charmander,
            3 => Self::Venusaur,
            4 => Self::Porygon,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Common,
    Damaged,
    Explode,
}

/// Per [`Kind`]: file 264's `ll*ItemAttributes` at 0xBC, 0x104, 0x1FC, 0x278
/// and 0x16C.
pub static ATTRIBUTES: ssb_tables::Decoded<[ItemAttributes; 5]> = ssb_tables::Decoded::new(|| {
    super::decode_attribute_list([
        super::index::GLUCKY,
        super::index::MARUMINE,
        super::index::HITOKAGE,
        super::index::FUSHIGIBANA,
        super::index::PORYGON,
    ])
});

/// The shared `dGRYamabukiMonsterAttackKind` anti-repeat rule. Draw only
/// after allocation succeeds, as the two source makers do.
pub(super) fn make(
    counts: &crate::manager_counts::ManagerCounts,
    kind: Kind,
    pos: Vec3,
    prev: &mut u8,
) -> Item {
    let mut item = Item::new(
        ItemKind::Monster(kind),
        &ATTRIBUTES[kind as usize],
        ItemStatus::Monster(Status::Common),
        if kind == Kind::Electrode {
            AttackState::Off
        } else {
            AttackState::New
        },
        pos,
        Vec3::ZERO,
        counts,
    );
    item.vars.monster_offset = pos;
    item.is_allow_knockback = true;
    item.vars.monster_eggs = 1;
    if matches!(kind, Kind::Charmander | Kind::Venusaur) {
        let mut flags = crate::rng::rand_int_range(4) as u8;
        if flags == *prev || flags & *prev != 0 {
            flags = (flags + 1) % 4;
        }
        *prev = flags;
        item.vars.monster_flags = flags;
        item.texture = u8::from(flags == 2);
    }
    if kind == Kind::Chansey {
        item.attack.interact_mask = super::INTERACT_FIGHTER;
    }
    item.update_attack_positions();
    // Each maker's last call, once the item exists (the caller checked
    // for a free item).
    crate::sound::play_fgm(match kind {
        Kind::Chansey => crate::sound::id::nSYAudioVoiceYamabukiLucky,
        Kind::Electrode => crate::sound::id::nSYAudioVoiceYamabukiMarumine,
        Kind::Charmander => crate::sound::id::nSYAudioVoiceYamabukiHitokage,
        Kind::Venusaur => crate::sound::id::nSYAudioVoiceYamabukiFushigibana,
        Kind::Porygon => crate::sound::id::nSYAudioVoiceYamabukiPorygon,
    });
    item
}

fn kind(item: &Item) -> Kind {
    let ItemKind::Monster(k) = item.kind else {
        unreachable!()
    };
    k
}

/// `llGRYamabukiMapPorygonHitParties` and `...FushigibanaHitParties`
/// (file 264): both `ITMonsterEvent`s each, `[timer, angle, damage, size,
/// knockback_scale, knockback_weight, knockback_base, element, can_setoff,
/// shield_damage]` (`TableId::MonsterEvents`; `fgm_id` in
/// [`crate::item_sounds::monster_event`]).
static MONSTER_EVENTS: ssb_tables::Table<[[[i32; 10]; 2]; 2]> =
    ssb_tables::Table::new(ssb_tables::TableId::MonsterEvents);

/// `itPorygonCommonUpdateMonsterEvent` and
/// `itFushigibanaCommonUpdateMonsterEvent` (`itporygon.c:42-78`,
/// `itfushigibana.c:77-113`): the two `ITMonsterEvent`s, full-size radii
/// (unlike ITAttributes).
fn monster_event(item: &mut Item, k: Kind) {
    let (table, sounds) = match k {
        Kind::Porygon => (0, *crate::item_sounds::monster_event::PORYGON_HIT_PARTIES),
        Kind::Venusaur => (
            1,
            *crate::item_sounds::monster_event::FUSHIGIBANA_HIT_PARTIES,
        ),
        _ => unreachable!(),
    };
    let id = usize::from(item.event_id).min(1);
    let [timer, angle, damage, size, kb_scale, kb_weight, kb_base, element, can_setoff, shield_damage] =
        MONSTER_EVENTS[table][id];
    if i32::from(item.multi) == timer {
        let a = &mut item.attack;
        a.angle = angle;
        a.damage = damage;
        a.size = size as f32;
        a.kb_scale = kb_scale;
        a.kb_weight = kb_weight;
        a.kb_base = kb_base;
        a.element = Element::from_raw(element as u32);
        a.can_setoff = can_setoff != 0;
        a.shield_damage = shield_damage;
        a.fgm_id = sounds[id];
        // `event_id++`, back to 1 at 2.
        item.event_id = 1;
    }
    item.multi = item.multi.wrapping_add(1);
}

/// `itMarumineExplodeUpdateAttackEvent` (`itmarumine.c:96-121`):
/// `llGRYamabukiMapMarumineAttackEvents`.
fn explode_event(item: &mut Item) {
    let (timer, angle, damage, size) =
        super::attack_events::MARUMINE[usize::from(item.event_id).min(3)];
    if item.multi == timer {
        item.attack.angle = angle;
        item.attack.damage = damage;
        item.attack.size = size;
        item.attack.can_reflect = false;
        item.attack.can_shield = false;
        item.attack.element = Element::Fire;
        item.attack.can_setoff = false;
        item.event_id = (item.event_id + 1).min(3);
    }
}

pub(super) fn proc_update(
    item: &mut Item,
    status: Status,
    anims: &mut dyn ItemAnims,
    event: &mut dyn FnMut(StageItemEvent),
    shots: &mut dyn super::mmonster::ShotSink,
    fx: &mut Emit,
    common: &mut dyn super::normal::CommonItems,
) -> bool {
    let k = kind(item);
    if status == Status::Damaged {
        item.apply_gravity_clamp_tvel(1.2, 100.0);
        item.rotate_z -= 0.104_719_76 * item.lr;
        return true;
    }
    item.pos.x += item.vars.monster_offset.x;
    item.pos.y += item.vars.monster_offset.y;
    if status == Status::Explode {
        explode_event(item);
        item.multi += 1;
        if item.multi == 6 {
            event(StageItemEvent::MonsterClose);
            return false;
        }
        return true;
    }
    if matches!(k, Kind::Venusaur | Kind::Porygon) {
        monster_event(item, k);
        if item.multi == if k == Kind::Venusaur { 128 } else { 32 } {
            fx.push(Fx::DustLight {
                pos: Vec3::new(item.pos.x, 0.0, item.pos.z),
                lr: -1,
            });
        }
    }
    let frame = anims.root_frame(item.anim_target());
    if matches!(k, Kind::Charmander | Kind::Venusaur) {
        let flags = item.vars.monster_flags;
        let shooting = flags == 2 || (flags & 1 != 0 && (40.0..=120.0).contains(&frame));
        item.texture = u8::from(shooting);
        if shooting {
            if item.vars.monster_spawn_wait == 0 {
                let off = if k == Kind::Charmander {
                    -250.0
                } else {
                    -540.0
                };
                let pos = item.pos + Vec3::new(off, 0.0, 0.0);
                shots.push(MonsterShot::saffron(k == Kind::Venusaur, pos));
                // `itHitokageCommonMakeFlame` sounds the flame whether or
                // not the weapon was made.
                if k == Kind::Charmander {
                    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMLizardonFlame);
                }
                item.vars.monster_spawn_wait = if k == Kind::Charmander { 8 } else { 16 };
                if k == Kind::Venusaur {
                    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMMonsterShoot);
                    fx.push(Fx::DustCollide(pos));
                }
            } else if k == Kind::Charmander {
                item.vars.monster_spawn_wait -= 1;
            }
            // Venusaur decrements even on the spawn frame; Charmander's
            // else branch yields a nine-frame interval.
            if k == Kind::Venusaur && item.vars.monster_spawn_wait > 0 {
                item.vars.monster_spawn_wait -= 1;
            }
        }
    }
    if k == Kind::Chansey && (80.0..=85.0).contains(&frame) {
        if item.multi == 0 && item.vars.monster_eggs != 0 {
            let mut made = !common.eggs_enabled();
            if !made {
                let pos = item.pos + Vec3::new(-200.0, 200.0, 0.0);
                let vel = Vec3::new(
                    -(crate::rng::rand_float() * 8.0 + 8.0),
                    crate::rng::rand_float() * 8.0 + 30.0,
                    0.0,
                );
                made = common.make_egg(item, pos, vel);
                if made {
                    // `itGLuckyCommonUpdateEggSpawn`'s sound (sic).
                    crate::sound::play_fgm(crate::sound::id::nSYAudioFGMKirbySpecialLwStart);
                    fx.push(Fx::ItemSpawnSwirl(pos));
                    fx.push(Fx::DustLight { pos, lr: -1 });
                }
            }
            if made {
                item.multi = 10;
                item.vars.monster_eggs -= 1;
            }
        }
        if item.vars.monster_eggs != 0 && item.multi > 0 {
            item.multi -= 1;
        }
    }
    if anims.root_idle(item.anim_target()) {
        if k == Kind::Electrode {
            item.refresh_attack_coll();
            item.clear_owner_stats();
            item.vars.monster_offset = Vec3::ZERO;
            item.damage_coll.hitstatus = HitStatus::None;
            item.hidden = true;
            item.attack.fgm_id = crate::sound::id::nSYAudioFGMExplodeL;
            item.refresh_attack_coll();
            item.multi = 0;
            item.attack.throw_mul = 1.0;
            item.event_id = 0;
            explode_event(item);
            item.set_status(ItemStatus::Monster(Status::Explode));
            fx.push(Fx::ScaledExplosion {
                pos: item.pos,
                scale: 1.4,
            });
            fx.push(Fx::Quake(1));
            crate::sound::play_fgm(crate::sound::id::nSYAudioFGMExplodeL);
        } else {
            event(StageItemEvent::MonsterClose);
            return false;
        }
    }
    true
}

pub(super) fn hit_proc(
    item: &mut Item,
    status: Status,
    proc: HitProc,
    anims: &mut dyn ItemAnims,
    event: &mut dyn FnMut(StageItemEvent),
) -> Option<bool> {
    let k = kind(item);
    if status != Status::Common {
        return None;
    }
    if k == Kind::Chansey && proc == HitProc::Hit {
        item.attack.state = AttackState::Off;
        return Some(true);
    }
    if matches!(k, Kind::Chansey | Kind::Charmander) && proc == HitProc::Damage {
        if item.damage_knockback >= 100.0 {
            let angle = crate::attack::sakurai_angle_radians(
                item.damage_angle,
                item.ga == super::Ga::Air,
                item.damage_knockback,
            );
            let (sin, cos) = sin_cos(angle);
            item.vel_air = Vec3::new(
                cos * item.damage_knockback * -item.damage_lr,
                sin * item.damage_knockback,
                0.0,
            );
            item.attack.state = AttackState::Off;
            item.damage_coll.hitstatus = HitStatus::None;
            anims.stop_root(item.anim_target());
            event(StageItemEvent::MonsterClear);
            item.set_status(ItemStatus::Monster(Status::Damaged));
        }
        return Some(true);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::{ItemAnimTarget, ItemPool, RootWrite};
    use crate::stage::{StageItem, StageItems};

    #[derive(Default)]
    struct Clock {
        frame: f32,
        idle: bool,
        enabled: bool,
        egg_success: bool,
        attempts: u8,
        stopped: bool,
    }
    impl ItemAnims for Clock {
        fn play(&mut self, _: ItemAnimTarget) -> RootWrite {
            RootWrite {
                translate: [Some(-100.0), Some(0.0), None],
            }
        }
        fn root_frame(&self, _: ItemAnimTarget) -> f32 {
            self.frame
        }
        fn root_idle(&self, _: ItemAnimTarget) -> bool {
            self.idle
        }
        fn stop_root(&mut self, _: ItemAnimTarget) {
            self.stopped = true;
        }
    }
    impl super::super::normal::CommonItems for Clock {
        fn open_container(&mut self, _: &mut Item) -> bool {
            false
        }
        fn eggs_enabled(&self) -> bool {
            self.enabled
        }
        fn make_egg(&mut self, _: &Item, pos: Vec3, vel: Vec3) -> bool {
            self.attempts += 1;
            assert_eq!(pos, Vec3::new(-200.0, 200.0, 0.0));
            assert!((-16.0..=-8.0).contains(&vel.x) && (30.0..38.0).contains(&vel.y));
            self.egg_success
        }
    }

    struct Shots(Vec<MonsterShot>);
    impl super::super::mmonster::ShotSink for Shots {
        fn has_free(&self) -> bool {
            true
        }
        fn push(&mut self, shot: MonsterShot) {
            self.0.push(shot);
        }
    }

    fn update(item: &mut Item, clock: &mut Clock) -> (Vec<StageItemEvent>, Vec<MonsterShot>) {
        let ItemStatus::Monster(status) = item.status else {
            panic!()
        };
        let (mut events, mut shots) = (Vec::new(), Shots(Vec::new()));
        let mut maker = Clock {
            enabled: clock.enabled,
            egg_success: clock.egg_success,
            ..Clock::default()
        };
        proc_update(
            item,
            status,
            clock,
            &mut |e| events.push(e),
            &mut shots,
            &mut Emit::default(),
            &mut maker,
        );
        clock.attempts += maker.attempts;
        (events, shots.0)
    }

    #[test]
    fn gate_ids_allocate_all_five_and_failure_does_not_draw_attack_rng() {
        let mut pool = ItemPool::default();
        for id in 0..5 {
            let h = pool.make_item(StageItem::Monster(id), Vec3::ZERO).unwrap();
            assert_eq!(
                pool.get((h & 0xFF) as u8).unwrap().kind,
                ItemKind::Monster(Kind::from_id(id).unwrap())
            );
        }
        for _ in 5..16 {
            pool.make_item(
                StageItem::Bumper {
                    castle: true,
                    joint: None,
                },
                Vec3::ZERO,
            )
            .unwrap();
        }
        let seed = crate::rng::seed();
        assert!(pool.make_item(StageItem::Monster(2), Vec3::ZERO).is_none());
        assert_eq!(crate::rng::seed(), seed);
    }

    #[test]
    fn flame_and_razor_preserve_their_different_spawn_frame_decrements() {
        for (k, interval) in [(Kind::Charmander, 9), (Kind::Venusaur, 16)] {
            let mut item = make(
                &crate::manager_counts::ManagerCounts::new(),
                k,
                Vec3::ZERO,
                &mut 4,
            );
            item.vars.monster_flags = 1;
            let mut clock = Clock {
                frame: 39.0,
                ..Clock::default()
            };
            assert!(update(&mut item, &mut clock).1.is_empty());
            let mut frames = Vec::new();
            for frame in 40..=121 {
                clock.frame = frame as f32;
                if !update(&mut item, &mut clock).1.is_empty() {
                    frames.push(frame);
                }
            }
            assert_eq!(frames[0], 40);
            assert!(frames.windows(2).all(|f| f[1] - f[0] == interval));
            assert!(frames.last().unwrap() <= &120);
            assert_eq!(item.texture, 0);
            item.vars.monster_flags = 2;
            item.vars.monster_spawn_wait = 0;
            assert_eq!(update(&mut item, &mut clock).1.len(), 1);
            assert_eq!(item.texture, 1); // instant is outside the window test
        }
    }

    /// The event tables against `src/relocData/264_GRYamabukiMap.c`'s
    /// initialisers: the fields the behaviour tests below do not reach.
    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn event_tables_match_the_reloc_data_initialisers() {
        // `[timer, angle, element, can_setoff, shield_damage]` per event.
        let pick = |e: [i32; 10]| [e[0], e[1], e[7], e[8], e[9]];
        assert_eq!(
            MONSTER_EVENTS[0].map(pick),
            [[0, 40, 0, 0, 0], [8, 40, 0, 0, 0]]
        );
        assert_eq!(
            MONSTER_EVENTS[1].map(pick),
            [[0, 40, 0, 0, 0], [8, 361, 0, 0, 0]]
        );
        let marumine = *super::super::attack_events::MARUMINE;
        assert_eq!(
            marumine.map(|e| (e.0, e.1, e.2)),
            [(0, 361, 30), (2, 361, 30), (4, 361, 20), (6, 361, 10)]
        );
        assert_eq!(marumine[3].3, 200.0);
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn porygon_and_venusaur_replace_the_entire_authored_hit_event() {
        for (k, first, second) in [
            (Kind::Porygon, (18, 40, 0, 70), (8, 70, 0, 40)),
            (Kind::Venusaur, (20, 100, 90, 0), (8, 70, 0, 30)),
        ] {
            let mut item = make(
                &crate::manager_counts::ManagerCounts::new(),
                k,
                Vec3::ZERO,
                &mut 4,
            );
            let mut clock = Clock::default();
            update(&mut item, &mut clock);
            let fields = |a: &Item| {
                (
                    a.attack.damage,
                    a.attack.kb_scale,
                    a.attack.kb_weight,
                    a.attack.kb_base,
                )
            };
            assert_eq!(fields(&item), first);
            assert_eq!(item.attack.size, 300.0);
            for _ in 1..=8 {
                update(&mut item, &mut clock);
            }
            assert_eq!(fields(&item), second);
            assert_eq!(item.event_id, 1);
        }
    }

    #[test]
    #[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
    fn electrode_explosion_stays_hidden_and_closes_after_six_updates() {
        let mut pool = ItemPool::default();
        pool.make_item(StageItem::Monster(1), Vec3::ZERO).unwrap();
        let mut clock = Clock {
            idle: true,
            ..Clock::default()
        };
        let tick = |pool: &mut ItemPool, c: &mut Clock| {
            pool.tick(core::iter::empty::<crate::weapon::MapSurface>, None, &[], c)
        };
        tick(&mut pool, &mut clock);
        assert_eq!(pool.get(0).unwrap().attack.size, 700.0);
        for (i, size) in [700.0, 700.0, 350.0, 350.0, 300.0].into_iter().enumerate() {
            tick(&mut pool, &mut clock);
            let item = pool.get(0).unwrap();
            assert!(item.hidden && !item.attack.can_shield && !item.attack.can_reflect);
            assert_eq!((item.multi, item.attack.size), (i as u16 + 1, size));
        }
        tick(&mut pool, &mut clock);
        assert_eq!(pool.active_count(), 0);
        assert_eq!(
            pool.take_stage_events().collect::<Vec<_>>(),
            [StageItemEvent::MonsterClose]
        );
    }

    #[test]
    fn strong_hits_clear_the_gate_and_stop_only_the_root_animation() {
        for k in [Kind::Chansey, Kind::Charmander] {
            let mut item = make(
                &crate::manager_counts::ManagerCounts::new(),
                k,
                Vec3::ZERO,
                &mut 4,
            );
            let mut clock = Clock::default();
            let mut events = Vec::new();
            item.damage_knockback = 99.99;
            hit_proc(
                &mut item,
                Status::Common,
                HitProc::Damage,
                &mut clock,
                &mut |e| events.push(e),
            );
            assert_eq!(item.status, ItemStatus::Monster(Status::Common));
            item.damage_knockback = 100.0;
            item.damage_angle = 90;
            item.damage_lr = 1.0;
            hit_proc(
                &mut item,
                Status::Common,
                HitProc::Damage,
                &mut clock,
                &mut |e| events.push(e),
            );
            assert_eq!(events, [StageItemEvent::MonsterClear]);
            assert!(clock.stopped);
            assert_eq!(item.status, ItemStatus::Monster(Status::Damaged));
            assert_eq!(item.attack.state, AttackState::Off);
            assert_eq!(item.damage_coll.hitstatus, HitStatus::None);
            assert!((item.vel_air.y - 100.0).abs() < 0.001);
            update(&mut item, &mut clock);
            assert!((item.vel_air.y - 98.8).abs() < 0.001);
        }
    }

    #[test]
    fn chansey_disabled_egg_takes_no_rng_and_enabled_egg_retries_allocation() {
        let mut item = make(
            &crate::manager_counts::ManagerCounts::new(),
            Kind::Chansey,
            Vec3::ZERO,
            &mut 4,
        );
        let mut clock = Clock {
            frame: 80.0,
            ..Clock::default()
        };
        let seed = crate::rng::seed();
        update(&mut item, &mut clock);
        assert_eq!(
            (item.vars.monster_eggs, clock.attempts, crate::rng::seed()),
            (0, 0, seed)
        );
        item.vars.monster_eggs = 1;
        item.multi = 0;
        clock.enabled = true;
        update(&mut item, &mut clock);
        assert_eq!((item.vars.monster_eggs, clock.attempts), (1, 1));
        clock.egg_success = true;
        update(&mut item, &mut clock);
        assert_eq!((item.vars.monster_eggs, clock.attempts), (0, 2));
        assert_eq!(item.multi, 10);
        hit_proc(
            &mut item,
            Status::Common,
            HitProc::Hit,
            &mut clock,
            &mut |_| {},
        );
        assert_eq!(item.attack.state, AttackState::Off);
    }
}
