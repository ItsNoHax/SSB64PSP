use super::*;
use crate::collision::Segment;
use crate::ground::Standing;
use crate::weapon::MapSurface;

/// One floor from -2000 to 2000 at y 0, walled below its ends.
fn flat() -> [MapSurface; 1] {
    [MapSurface {
        kind: MapSurfaceKind::Floor,
        segment: Segment {
            x1: -2000,
            y1: 0,
            x2: 2000,
            y2: 0,
            flags: 0,
        },
        topology: None,
        motion: None,
    }]
}

fn zone(top: f32, bottom: f32, left: f32, right: f32) -> BlastZone {
    BlastZone {
        top,
        bottom,
        left,
        right,
    }
}

fn world(opponents: &[Opponent]) -> World<'_, impl Fn() -> [MapSurface; 1]> {
    World {
        surfaces: flat,
        geometry: zone(0.0, 0.0, -2000.0, 2000.0),
        stage: StageBounds {
            map: zone(6000.0, -3000.0, -6000.0, 6000.0),
            camera: zone(4000.0, -1000.0, -4000.0, 4000.0),
            rebirth: Vec2::new(0.0, 2000.0),
            fog_color: [0; 3],
        },
        gkind: None,
        opponents,
        items: &[],
        weapon_threats: &[],
        team_rules: crate::team::TeamRules::FREE_FOR_ALL,
        is_1p_game: false,
        pk_thunder_trail: None,
        twister: None,
        acid: None,
    }
}

fn standing_mario(x: f32) -> Fighter {
    let mut f = Fighter::new(FighterKind::Mario, 1, 3);
    f.attributes = crate::physics::PhysicsAttributes::mario();
    f.pos = Vec3::new(x, 0.0, 0.0);
    f.situation = Situation::Ground;
    f.floor = Some(Standing {
        line: 0,
        flags: 0,
        normal: Vec2::new(0.0, 1.0),
    });
    f
}

fn cpu(f: &Fighter, behavior: Behavior) -> Computer {
    let mut com = Computer::setup(f, 3);
    com.behavior = behavior;
    com.trait_kind = super::super::attack::Trait::None;
    com.setup_cliffs(&world(&[]));
    com
}

fn player_at(x: f32) -> Opponent {
    Opponent {
        pos: Vec3::new(x, 0.0, 0.0),
        vel_air: Vec3::ZERO,
        status: AnyStatus::Common(Status::Wait),
        grounded: true,
        floor_line: Some(0),
        facing: Facing::Right,
        damage: 0,
        star_invincible: false,
        has_hammer: false,
        kind: FighterKind::Mario,
        damage_size: Vec2::new(150.0, 300.0),
        tvel_base: 80.0,
        gravity: 3.5,
    }
}

#[test]
fn the_outer_edges_are_the_recovery_aims() {
    let f = standing_mario(0.0);
    let com = cpu(&f, Behavior::Stand);
    assert_eq!(com.cliff_left, Vec2::new(-2000.0, 0.0));
    assert_eq!(com.cliff_right, Vec2::new(2000.0, 0.0));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_standing_cpu_keeps_the_stick_neutral() {
    let f = standing_mario(500.0);
    let mut com = cpu(&f, Behavior::Stand);
    com.stick = (60, 60);
    let w = world(&[]);
    for _ in 0..5 {
        com.process(&f, &w);
    }
    assert_eq!(com.objective, Objective::Stand);
    assert_eq!(com.stick, (0, 0));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn off_the_side_a_cpu_recovers_back_toward_the_stage() {
    let mut f = standing_mario(3000.0);
    f.situation = Situation::Air;
    f.floor = None;
    f.pos.y = -500.0;
    f.physics.vel_air.y = -10.0;
    let mut com = cpu(&f, Behavior::Stand);
    let w = world(&[]);
    com.process(&f, &w);
    assert_eq!(com.objective, Objective::Recover);
    // Past the right side: aim 1,100 units back in.
    assert_eq!(com.target_pos.x, 3000.0 - 1100.0);
    // `MoveAuto` in the air points full left.
    for _ in 0..3 {
        com.process(&f, &w);
    }
    assert!(com.stick.0 < 0, "{:?}", com.stick);
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_walking_cpu_paces_inside_its_floor() {
    crate::rng::set_seed(7);
    let f = standing_mario(0.0);
    let mut com = cpu(&f, Behavior::Walk);
    let w = world(&[]);
    com.process(&f, &w);
    assert!(com.target_pos.x >= -2000.0 && com.target_pos.x <= 2000.0);
    if com.objective == Objective::Walk {
        for _ in 0..3 {
            com.process(&f, &w);
        }
        assert_eq!(
            com.stick.0.signum(),
            (com.target_pos.x - f.pos.x).signum() as i8
        );
    }
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_jumping_cpu_tilts_the_stick_up_to_jump() {
    let f = standing_mario(0.0);
    let mut com = cpu(&f, Behavior::Jump);
    let w = world(&[]);
    com.process(&f, &w);
    assert_eq!(com.target_pos.y, 1100.0);
    let mut up = false;
    for _ in 0..60 {
        com.process(&f, &w);
        up |= com.stick.1 > 0;
    }
    assert!(up, "the stick never tilted up");
}

#[test]
fn an_evading_cpu_keeps_away_from_the_player() {
    let f = standing_mario(0.0);
    let mut com = cpu(&f, Behavior::Evade);
    let opponents = [player_at(-1000.0)];
    let w = world(&opponents);
    com.process(&f, &w);
    // The player is on the left, so run to 2,500 units past them on the
    // right, inside the floor.
    assert_eq!(com.target_pos.x, -1000.0 + 2500.0);
    assert_eq!(com.objective, Objective::Evade);
    // Past the floor's end the target flips to the player's other side, and
    // a jump command is queued instead.
    let mut com = cpu(&f, Behavior::Evade);
    let opponents = [player_at(-300.0)];
    let w = world(&opponents);
    com.process(&f, &w);
    assert_eq!(com.target_pos.x, -300.0 - 2500.0);
    assert_eq!(
        com.command.map(|c| c.0),
        Some(input::MOVE_AUTO_STICK_TILT_HI_RELEASE_Z)
    );
}

#[test]
fn the_nearest_player_on_stage_is_the_target() {
    let f = standing_mario(0.0);
    let mut com = cpu(&f, Behavior::Stand);
    let mut off = player_at(5000.0);
    off.pos.y = -2000.0;
    let opponents = [off, player_at(-800.0), player_at(1500.0)];
    let w = world(&opponents);
    assert!(com.find_target(&f, &w));
    assert_eq!(com.target_user, Some(1));
    assert_eq!(com.target_dist, 800.0);
    assert_eq!(com.target_line, Some(0));
}

/// `ftComputerCheckFindTarget` walks every fighter with another `team`:
/// a nearer teammate is not a target, in a team battle or not.
#[test]
fn the_target_search_skips_a_teammate() {
    let mut f = standing_mario(0.0);
    f.team = 0;
    let mut teammate = standing_mario(300.0);
    teammate.port = 2;
    teammate.team = 0;
    let mut enemy = standing_mario(900.0);
    enemy.port = 3;
    enemy.team = 1;
    assert!(!is_opponent(&f, &f));
    let opponents: std::vec::Vec<_> = [&f, &teammate, &enemy]
        .into_iter()
        .filter(|o| is_opponent(&f, o))
        .map(opponent)
        .collect();
    assert_eq!(opponents.len(), 1);
    let w = world(&opponents);
    let mut com = cpu(&f, Behavior::Stand);
    assert!(com.find_target(&f, &w));
    assert_eq!(com.target_pos.x, 900.0);
}

#[test]
fn metal_mario_only_targets_grounded_opponents() {
    // `ftComputerCheckFindTarget`: `fkind != nFTKindMMario || other ga ==
    // Ground`.
    let mut airborne = player_at(500.0);
    airborne.pos.y = 300.0;
    airborne.grounded = false;
    airborne.floor_line = None;
    airborne.status = AnyStatus::Common(Status::Fall);
    let opponents = [airborne];
    let w = world(&opponents);
    let f = standing_mario(0.0);
    let mut com = cpu(&f, Behavior::Stand);
    assert!(com.find_target(&f, &w));
    let mut metal = standing_mario(0.0);
    metal.kind = FighterKind::MetalMario;
    let mut com = cpu(&metal, Behavior::Stand);
    assert!(!com.find_target(&metal, &w));
    let opponents = [player_at(500.0)];
    let w = world(&opponents);
    assert!(com.find_target(&metal, &w));
}

#[test]
fn a_hurt_team_cpu_draws_to_leave_the_objective_to_its_behaviour() {
    // `ftComputerGetObjectiveStatus`: a damaged Kirby Team CPU at level 3
    // keeps (level - 3) * 0.03 = 0 <= any draw, so it always returns -1
    // after one draw; the Yoshi Team's own draw ((level - 4) * 0.01 < 0)
    // returns first.
    let opponents = [player_at(600.0)];
    let w = world(&opponents);
    for (behavior, draws) in [
        (Behavior::KirbyTeam, 1),
        (Behavior::YoshiTeam, 1),
        (Behavior::PolyTeam, 1),
    ] {
        let mut f = standing_mario(0.0);
        f.damage = 10;
        let mut com = cpu(&f, behavior);
        crate::rng::set_seed(11);
        let status = com.objective_status(&f, &w);
        let mut want = 11;
        for _ in 0..draws {
            crate::rng::set_seed(want);
            crate::rng::rand_float();
            want = crate::rng::seed();
        }
        crate::rng::set_seed(11);
        com = cpu(&f, behavior);
        let _ = com.objective_status(&f, &w);
        assert_eq!(crate::rng::seed(), want, "{behavior:?}");
        if behavior != Behavior::PolyTeam {
            assert_eq!(status, -1, "{behavior:?}");
        }
    }
    // Unhurt, or another behaviour: no draw.
    for (behavior, damage) in [(Behavior::KirbyTeam, 0), (Behavior::Default, 10)] {
        let mut f = standing_mario(0.0);
        f.damage = damage;
        let mut com = cpu(&f, behavior);
        crate::rng::set_seed(11);
        let _ = com.objective_status(&f, &w);
        assert_eq!(crate::rng::seed(), 11, "{behavior:?} {damage}");
    }
}

#[test]
fn a_strong_hit_makes_a_far_standing_cpu_taunt() {
    // ftcomputer.c:6222-6268: a new `attack_count` with more than 160
    // knockback opens 60 frames in which a far target lets it taunt.
    let w = world(&[]);
    let mut f = standing_mario(0.0);
    f.status.status = AnyStatus::Common(Status::Wait);
    let mut com = cpu(&f, Behavior::Default);
    com.target_dist = 3000.0;
    f.attack_count = 1;
    f.attack_knockback = 161.0;
    assert_eq!(com.objective_status(&f, &w), 0);
    assert_eq!(com.command.map(|c| c.0), Some(input::STICK_N_BUTTON_L));
    assert_eq!((com.attack_count, com.appeal_attempt_frames), (1, 0));

    // A near target: the window counts down instead.
    let mut com = cpu(&f, Behavior::Default);
    com.target_dist = 2500.0;
    assert_eq!(com.objective_status(&f, &w), -1);
    assert_eq!(com.appeal_attempt_frames, 59);
    // The same count again opens no new window.
    assert_eq!(com.objective_status(&f, &w), -1);
    assert_eq!(com.appeal_attempt_frames, 58);

    // 160 knockback or less opens none.
    let mut com = cpu(&f, Behavior::Default);
    com.target_dist = 3000.0;
    f.attack_knockback = 160.0;
    assert_eq!(com.objective_status(&f, &w), -1);
    assert_eq!((com.attack_count, com.appeal_attempt_frames), (1, 0));
}

#[test]
fn a_starred_opponent_is_seen_as_star_invincible() {
    // ftcomputer.c:3821, 5695 read `star_hitstatus == nGMHitStatusInvincible`.
    let mut f = standing_mario(0.0);
    assert!(!opponent(&f).star_invincible);
    f.star_invincible_frames = 1;
    assert!(opponent(&f).star_invincible);
}

#[test]
fn a_cpu_fires_the_barrel_cannon_when_it_points_up_over_the_stage() {
    // ftcomputer.c:6008-6023.
    let w = world(&[]);
    let mut f = standing_mario(0.0);
    f.situation = Situation::Air;
    f.floor = None;
    f.status.status = AnyStatus::Common(Status::TaruCann);
    f.hazard.anchor = Vec3::new(500.0, -400.0, 0.0);
    f.hazard.barrel_rotate = -0.04;
    let mut com = cpu(&f, Behavior::Default);
    crate::rng::set_seed(3);
    assert_eq!(com.objective_status(&f, &w), 0);
    assert_eq!(
        com.command.map(|c| c.0),
        Some(input::STICK_N_BUTTON_B_Z_RELEASE_A_PRESS)
    );
    // Turned 0.05 rad or more, or off the stage: it waits.
    for (x, rotate) in [(500.0, 0.05), (500.0, -0.3), (2500.0, 0.0)] {
        f.hazard.anchor.x = x;
        f.hazard.barrel_rotate = rotate;
        let mut com = cpu(&f, Behavior::Default);
        crate::rng::set_seed(3);
        let _ = com.objective_status(&f, &w);
        assert_ne!(
            com.command.map(|c| c.0),
            Some(input::STICK_N_BUTTON_B_Z_RELEASE_A_PRESS),
            "{x} {rotate}"
        );
    }
}
