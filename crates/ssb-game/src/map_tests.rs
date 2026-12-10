use super::*;
use crate::fighter::{FighterKind, Situation};
use crate::status::StatusTiming;

const BODY: BodyColl = BodyColl {
    top: 20.0,
    center: 10.0,
    bottom: 0.0,
    width: 10.0,
};

fn surface(kind: Kind, line: u16, a: (i16, i16), b: (i16, i16), flags: u16) -> MapSurface {
    MapSurface {
        motion: None,
        kind,
        segment: Segment {
            x1: a.0,
            y1: a.1,
            x2: b.0,
            y2: b.1,
            flags,
        },
        topology: Some(SurfaceTopology {
            line,
            point: 0,
            segments: 1,
            vertex1: line * 2,
            vertex2: line * 2 + 1,
        }),
    }
}

fn air(s: &[MapSurface], from: Vec3, to: Vec3) -> AirMoved {
    move_air(&BODY, from, to, AirOptions::default(), || s.iter().copied())
}

#[test]
fn both_wall_sides_stop_at_the_waist_and_keep_vertical_motion() {
    let left = surface(Kind::LeftWall, 8, (100, -100), (100, 100), 3);
    let moved = air(
        &[left],
        Vec3::new(50.0, 0.0, 0.0),
        Vec3::new(120.0, 30.0, 0.0),
    );
    assert_eq!(moved.moved.pos, Vec3::new(90.0, 30.0, 0.0));
    assert_eq!(
        moved.contacts.left_wall.unwrap(),
        Contact {
            line: 8,
            flags: 3,
            normal: Vec2::new(-1.0, 0.0)
        }
    );
    let right = surface(Kind::RightWall, 9, (-100, -100), (-100, 100), 0);
    let moved = air(
        &[right],
        Vec3::new(-50.0, 0.0, 0.0),
        Vec3::new(-120.0, -30.0, 0.0),
    );
    assert_eq!(moved.moved.pos, Vec3::new(-90.0, -30.0, 0.0));
    assert_eq!(
        moved.contacts.right_wall.unwrap().normal,
        Vec2::new(1.0, 0.0)
    );
}

#[test]
fn walls_are_one_sided_and_independent_of_vertex_winding() {
    let wall = surface(Kind::LeftWall, 1, (100, -100), (100, 100), 0);
    assert!(air(
        &[wall],
        Vec3::new(130.0, 0.0, 0.0),
        Vec3::new(50.0, 0.0, 0.0)
    )
    .contacts
    .left_wall
    .is_none());
    let reversed = surface(Kind::LeftWall, 1, (100, 100), (100, -100), 0);
    let from = Vec3::new(50.0, 0.0, 0.0);
    let to = Vec3::new(120.0, 0.0, 0.0);
    assert_eq!(air(&[wall], from, to), air(&[reversed], from, to));
}

#[test]
fn wall_vertices_inside_the_diamond_constrain_the_origin() {
    // Waist is above this wall: its upper vertex meets the lower diamond edge.
    let wall = surface(Kind::LeftWall, 1, (100, -30), (100, 5), 0);
    let moved = air(
        &[wall],
        Vec3::new(70.0, 0.0, 0.0),
        Vec3::new(110.0, 0.0, 0.0),
    );
    assert_eq!(moved.moved.pos.x, 95.0);
    assert!(moved.contacts.left_wall.is_some());
}

#[test]
fn tilted_wall_samples_all_three_diamond_points() {
    let wall = surface(Kind::LeftWall, 1, (100, -10), (70, 20), 0);
    let moved = air(
        &[wall],
        Vec3::new(40.0, 0.0, 0.0),
        Vec3::new(120.0, 0.0, 0.0),
    );
    assert_eq!(moved.moved.pos.x, 70.0);
    let n = moved.contacts.left_wall.unwrap().normal;
    assert!((n.x + 0.70710677).abs() < 0.001);
    assert!((n.y + 0.70710677).abs() < 0.001);
}

#[test]
fn ceiling_uses_the_top_tip_and_preserves_destination_x() {
    let ceil = surface(Kind::Ceiling, 2, (-500, 100), (500, 100), 0);
    let moved = air(
        &[ceil],
        Vec3::new(0.0, 50.0, 0.0),
        Vec3::new(25.0, 120.0, 0.0),
    );
    assert_eq!(moved.moved.pos, Vec3::new(25.0, 80.0, 0.0));
    assert_eq!(moved.contacts.ceiling.unwrap().normal, Vec2::new(0.0, -1.0));
    assert!(air(
        &[ceil],
        Vec3::new(0.0, 120.0, 0.0),
        Vec3::new(0.0, 50.0, 0.0)
    )
    .contacts
    .ceiling
    .is_none());
}

#[test]
fn substeps_retain_wall_contact_and_land_after_sliding() {
    let wall = surface(Kind::LeftWall, 1, (100, -1000), (100, 1000), 0);
    let floor = surface(Kind::Floor, 2, (-1000, 0), (1000, 0), 0);
    let moved = air(
        &[wall, floor],
        Vec3::new(0.0, 500.0, 0.0),
        Vec3::new(500.0, -500.0, 0.0),
    );
    assert_eq!(moved.moved.pos, Vec3::new(90.0, 0.0, 0.0));
    assert_eq!(moved.moved.floor.unwrap().line, 2);
    assert!(moved.contacts.left_wall.is_some());
}

/// `MAP_PROC_TYPE_PROJECT` (mpcommon.c:520-533): a floor met is collided
/// with (`mpProcessSetCollideFloor`), not landed on, and the substeps go on
/// along it to the full move.
#[test]
fn a_project_sweep_rides_the_floor_through_its_remaining_substeps() {
    let floor = surface(Kind::Floor, 2, (-1000, 0), (1000, 0), 0);
    let (from, to) = (Vec3::new(0.0, 500.0, 0.0), Vec3::new(500.0, -500.0, 0.0));
    let landed = air(&[floor], from, to);
    assert!(landed.moved.floor.is_some());
    assert!(landed.moved.pos.x < 500.0);
    let projected = move_air_pushed(
        &BODY,
        from,
        to,
        Vec3::ZERO,
        AirOptions {
            project: true,
            ..Default::default()
        },
        || [floor].into_iter(),
    );
    assert_eq!(projected.moved.pos, Vec3::new(500.0, 0.0, 0.0));
    assert_eq!(projected.moved.floor, None);
    assert!(projected.contacts.floor);
}

/// `mpProcessCheckTestFloorCollisionAdjNew` (mpprocess.c:2029-2079): when
/// the sweep's floor is a pass-through line being dropped through
/// (`ignore_line_id`), the floor under the wall met this substep is still
/// tried.
#[test]
fn a_rejected_floor_hit_still_tries_the_floor_beside_the_wall() {
    let linked = |mut s: MapSurface, v1: u16, v2: u16| {
        let t = s.topology.as_mut().unwrap();
        (t.vertex1, t.vertex2) = (v1, v2);
        s
    };
    // A pit corner: the floor's right end is the wall's foot (vertex 5).
    let floor = linked(surface(Kind::Floor, 2, (-1000, 0), (100, 0), 0), 4, 5);
    let wall = linked(surface(Kind::LeftWall, 1, (100, 0), (100, 1000), 0), 5, 6);
    let pass = surface(
        Kind::Floor,
        3,
        (-1000, 1),
        (1000, 1),
        collision::flags::PASS,
    );
    let options = AirOptions {
        ignore_line: Some(3),
        ..AirOptions::default()
    };
    let moved = move_air(
        &BODY,
        Vec3::new(85.0, 3.0, 0.0),
        Vec3::new(95.0, -3.0, 0.0),
        options,
        || [wall, floor, pass],
    );
    assert!(moved.contacts.left_wall.is_some());
    assert_eq!(moved.moved.floor.map(|f| f.line), Some(2));
    assert_eq!(moved.moved.pos, Vec3::new(90.0, 0.0, 0.0));
}

#[test]
fn source_pass_callback_rejects_nearest_floor_without_retrying_the_probe() {
    let soft = surface(
        Kind::Floor,
        1,
        (-100, 10),
        (100, 10),
        collision::flags::PASS,
    );
    let solid = surface(Kind::Floor, 2, (-100, 0), (100, 0), 0);
    let options = AirOptions {
        skip_pass: true,
        ..AirOptions::default()
    };
    let moved = move_air(
        &BODY,
        Vec3::new(0.0, 20.0, 0.0),
        Vec3::new(0.0, -10.0, 0.0),
        options,
        || [soft, solid],
    );
    assert!(moved.moved.floor.is_none());
    let moved = move_air(
        &BODY,
        Vec3::new(0.0, 20.0, 0.0),
        Vec3::new(0.0, -10.0, 0.0),
        AirOptions::default(),
        || [soft, solid],
    );
    assert_eq!(moved.moved.floor.unwrap().line, 1);
}

#[test]
fn cliff_uses_hand_reach_and_whole_polyline_edge() {
    let mut a = surface(Kind::Floor, 3, (-200, 0), (0, 0), collision::flags::CLIFF);
    let mut b = surface(Kind::Floor, 3, (0, 0), (200, 0), collision::flags::CLIFF);
    a.topology.as_mut().unwrap().segments = 2;
    b.topology.as_mut().unwrap().point = 1;
    b.topology.as_mut().unwrap().segments = 2;
    let caught = cliff(
        || [a, b],
        -1.0,
        0,
        Vec2::new(100.0, 50.0),
        Vec3::new(250.0, -40.0, 0.0),
        Vec3::new(250.0, -60.0, 0.0),
    );
    assert_eq!(caught, Some((3, Vec2::new(200.0, 0.0))));
    assert!(cliff(
        || [a, b],
        -1.0,
        0,
        Vec2::ZERO,
        Vec3::new(250.0, -40.0, 0.0),
        Vec3::new(250.0, -60.0, 0.0)
    )
    .is_none());
}

#[test]
fn cliff_material_four_exclusion_is_left_only_and_cooldown_applies() {
    let floor = surface(
        Kind::Floor,
        3,
        (-100, 0),
        (100, 0),
        collision::flags::CLIFF | 4,
    );
    let from = Vec3::new(0.0, 10.0, 0.0);
    let to = Vec3::new(0.0, -10.0, 0.0);
    assert!(cliff(|| [floor], 1.0, 0, Vec2::ZERO, from, to).is_none());
    assert!(cliff(|| [floor], -1.0, 0, Vec2::ZERO, from, to).is_some());
    assert!(cliff(|| [floor], -1.0, 1, Vec2::ZERO, from, to).is_none());
}

#[test]
fn cliff_is_tested_per_substep_and_an_occupied_corner_is_skipped() {
    let floor = surface(Kind::Floor, 3, (-100, 0), (100, 0), collision::flags::CLIFF);
    let query = CliffQuery {
        enabled: true,
        facing: crate::fighter::Facing::Right,
        wait: 0,
        reach: Vec2::new(100.0, 100.0),
        occupied: [None; 3],
    };
    let from = Vec3::new(-150.0, 100.0, 0.0);
    let to = Vec3::new(-150.0, -600.0, 0.0);
    let moved = move_air(
        &BODY,
        from,
        to,
        AirOptions {
            cliff: query,
            ..AirOptions::default()
        },
        || [floor],
    );
    assert_eq!(moved.cliff, Some((3, Vec2::new(-100.0, 0.0))));
    assert!(moved.moved.pos.y > to.y);
    let moved = move_air(
        &BODY,
        from,
        to,
        AirOptions {
            cliff: CliffQuery {
                occupied: [None, Some((3, crate::fighter::Facing::Right)), None],
                ..query
            },
            ..AirOptions::default()
        },
        || [floor],
    );
    assert!(moved.cliff.is_none());
    assert_eq!(moved.moved.pos, to);
}

#[test]
fn neighbor_identity_uses_original_vertex_ids_and_highest_line_id() {
    let floor = surface(Kind::Floor, 1, (-100, 0), (100, 0), 0);
    let mut wall = surface(Kind::RightWall, 2, (-100, -100), (-100, 0), 0);
    assert_eq!(neighbor(&|| [floor, wall], Kind::Floor, 1, false), None);
    wall.topology.as_mut().unwrap().vertex2 = floor.topology.unwrap().vertex1;
    let mut higher = wall;
    higher.topology.as_mut().unwrap().line = 7;
    assert_eq!(
        neighbor(&|| [higher, floor, wall], Kind::Floor, 1, false),
        Some((Kind::RightWall, 7))
    );
}

#[test]
fn edge_stops_are_selected_by_status_and_do_not_affect_walk_offs() {
    let floor = surface(Kind::Floor, 1, (-100, 0), (100, 0), 0);
    let from = Vec3::new(90.0, 0.0, 0.0);
    let to = Vec3::new(120.0, 0.0, 0.0);
    let (m, _) = move_ground(&BODY, from, to, 1, true, || [floor]);
    assert_eq!(m.pos.x, 100.0);
    assert!(m.floor.is_some());
    assert!(move_ground(&BODY, from, to, 1, false, || [floor])
        .0
        .floor
        .is_none());
    assert!(stops_at_edge(AnyStatus::Purin(PurinStatus::SpecialHi)));
    assert!(!stops_at_edge(AnyStatus::Common(Status::WalkFast)));
}

/// `ftKirbyThrowFLandingProcMap` runs `ftCommonCatchProcMap`
/// (`mpCommonCheckFighterOnEdge`, STOPEDGE) while grounded: like the common
/// catch statuses it stops at the floor's end. `SpecialAirLwLanding` uses
/// `ftKirbySpecialLwHoldProcMap` (`mpCommonCheckFighterOnFloor`): it walks off.
#[test]
fn kirby_throwf_landing_stops_at_edge() {
    use crate::status::KirbyStatus;
    assert!(stops_at_edge(AnyStatus::Common(Status::CatchWait)));
    assert!(stops_at_edge(AnyStatus::Kirby(KirbyStatus::ThrowFLanding)));
    assert!(!stops_at_edge(AnyStatus::Kirby(
        KirbyStatus::SpecialAirLwLanding
    )));
}

/// A `None` `Option<CliffEdge>` leaves its payload unwritten, and LLVM
/// hoisted the old `facing: f32` compares above the tag test: on a PSP a
/// signalling NaN in that stack garbage raised an FPU Invalid trap in
/// the opening's Jungle fight. The payload must hold no float.
#[test]
fn cliff_edge_payload_has_no_float() {
    let c = CliffEdge {
        facing: crate::fighter::Facing::Left,
        stick_x: 0,
    };
    assert_eq!(c.facing, crate::fighter::Facing::Left);
    assert!(core::mem::size_of::<CliffEdge>() <= 2);
    assert!(core::mem::size_of::<Option<CliffEdge>>() <= 3);
}

/// `mpCommonCheckSetFighterCliffEdge`: past the floor's left end the
/// fighter teeters only facing left (`lr == -1`) with the stick above
/// -60; past its right end only facing right (`lr == +1`) with the
/// stick below 60. It then stands 40 units in from that end.
#[test]
fn cliff_edge_teeters_only_facing_the_end_with_the_stick_short_of_60() {
    use crate::fighter::Facing::{Left, Right};
    let floor = surface(Kind::Floor, 1, (-100, 0), (100, 0), 0);
    let walk = |from: f32, to: f32, facing, stick_x| {
        move_ground_pushed(
            &BODY,
            Vec3::new(from, 0.0, 0.0),
            Vec3::new(to, 0.0, 0.0),
            Vec3::ZERO,
            1,
            false,
            Some(CliffEdge { facing, stick_x }),
            || [floor],
        )
    };
    let cases = [
        // (from, to, facing, stick_x, teeters)
        (90.0, 120.0, Right, 59, true),
        (90.0, 120.0, Right, -60, true),
        (90.0, 120.0, Right, 60, false),
        (90.0, 120.0, Left, 0, false),
        (90.0, 120.0, Left, -59, false),
        (-90.0, -120.0, Left, -59, true),
        (-90.0, -120.0, Left, 60, true),
        (-90.0, -120.0, Left, -60, false),
        (-90.0, -120.0, Right, 0, false),
        (-90.0, -120.0, Right, 59, false),
    ];
    for (from, to, facing, stick_x, teeters) in cases {
        let (m, c) = walk(from, to, facing, stick_x);
        let case = (from, to, facing, stick_x);
        assert_eq!(c.floor_edge, teeters, "{case:?}");
        assert_eq!(m.floor.is_some(), teeters, "{case:?}");
        if teeters {
            assert_eq!(m.pos.x, from.signum() * 60.0, "{case:?}");
        }
    }
    // No query: a walk off the end just falls.
    let (m, c) = move_ground_pushed(
        &BODY,
        Vec3::new(90.0, 0.0, 0.0),
        Vec3::new(120.0, 0.0, 0.0),
        Vec3::ZERO,
        1,
        false,
        None,
        || [floor],
    );
    assert!(!c.floor_edge);
    assert!(m.floor.is_none());
}

fn fighter(kind: FighterKind, s: AnyStatus, velocity: Vec3) -> Fighter {
    let mut f = Fighter::new(kind, 0, 3);
    f.coll = BODY;
    status::set_any_status(&mut f, s, 0.0, StatusTiming::unknown());
    f.physics.vel_air = velocity;
    f
}

#[test]
fn quick_attack_wall_and_ceiling_cancel_only_above_135_degrees() {
    let mut f = fighter(
        FighterKind::Pikachu,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi),
        Vec3::new(100.0, 0.0, 0.0),
    );
    f.map_contacts.left_wall = Some(Contact {
        line: 1,
        flags: 0,
        normal: Vec2::new(-1.0, 0.0),
    });
    air_callback(&mut f);
    assert_eq!(
        f.status.status,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHiEnd)
    );
    assert_eq!(f.physics.vel_air.x, 20.0);
    let mut middle = fighter(
        FighterKind::Pikachu,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi),
        Vec3::new(60.0, 80.0, 0.0),
    );
    middle.map_contacts = f.map_contacts;
    air_callback(&mut middle);
    assert_eq!(
        middle.status.status,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi)
    );
    let mut shallow = fighter(
        FighterKind::Pikachu,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi),
        Vec3::new(20.0, 100.0, 0.0),
    );
    shallow.map_contacts = f.map_contacts;
    air_callback(&mut shallow);
    assert_eq!(
        shallow.status.status,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi)
    );
    shallow.map_contacts.ceiling = Some(Contact {
        line: 2,
        flags: 0,
        normal: Vec2::new(0.0, -1.0),
    });
    air_callback(&mut shallow);
    assert_eq!(
        shallow.status.status,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHiEnd)
    );
}

#[test]
fn fire_fox_redirects_shallow_new_contacts_and_keeps_speed() {
    let mut f = fighter(
        FighterKind::Fox,
        AnyStatus::Fox(FoxStatus::SpecialAirHi),
        Vec3::new(10.0, 100.0, 0.0),
    );
    f.map_contacts.left_wall = Some(Contact {
        line: 1,
        flags: 0,
        normal: Vec2::new(-1.0, 0.0),
    });
    let speed = f.physics.vel_air.length();
    air_callback(&mut f);
    assert_eq!(f.physics.vel_air.x, 0.0);
    assert!((f.physics.vel_air.y - speed).abs() < 0.001);
    f.map_contacts_prev = f.map_contacts;
    f.physics.vel_air.x = 10.0;
    air_callback(&mut f);
    assert_eq!(f.physics.vel_air.x, 10.0);

    let floor = surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0);
    f.status.status = AnyStatus::Fox(FoxStatus::SpecialHi);
    f.fox_special_hi.travel_frames = 30;
    f.situation = crate::fighter::Situation::Ground;
    f.floor = Some(Standing {
        line: 3,
        flags: 0,
        normal: Vec2::new(0.0, 1.0),
    });
    f.pos = Vec3::ZERO;
    f.tick_map(|| [floor]);
    assert_eq!(f.fox_special_hi.pass_timer, 1);
}

/// `ftFoxSpecialAirHiBoundProcMap` (`ftfoxspecialhi.c:440`): the airborne
/// bound lands in place (`mpCommonSetFighterGround`, no status change) and
/// the grounded one falls off an edge (`mpCommonSetFighterFallOnGroundBreak`),
/// as `SpecialHiEnd` does (`ftfoxstatus.h:286`).
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn fire_fox_bound_lands_in_place_and_end_statuses_fall_off_edges() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0);
    let mut f = fighter(
        FighterKind::Fox,
        AnyStatus::Fox(FoxStatus::SpecialAirHiBound),
        Vec3::new(5.0, 0.0, 0.0),
    );
    f.situation = Situation::Air;
    f.pos = Vec3::new(0.0, 4.0, 0.0);
    f.set_root_motion(crate::physics::RootMotion {
        delta: Vec3::new(0.0, -10.0, 0.0),
        rotate_z: 0.0,
        translate: Vec3::ZERO,
    });
    f.tick_physics_map(&|| [floor]);
    assert_eq!(
        f.status.status,
        AnyStatus::Fox(FoxStatus::SpecialAirHiBound)
    );
    assert_eq!(f.situation, Situation::Ground);
    assert_eq!(f.pos.y, 0.0);

    for status in [FoxStatus::SpecialAirHiBound, FoxStatus::SpecialHiEnd] {
        let mut f = fighter(FighterKind::Fox, AnyStatus::Fox(status), Vec3::ZERO);
        f.situation = Situation::Ground;
        f.floor = Some(Standing {
            line: 3,
            flags: 0,
            normal: Vec2::new(0.0, 1.0),
        });
        f.pos = Vec3::new(995.0, 0.0, 0.0);
        f.physics.vel_ground.x = 40.0;
        f.tick_physics_map(&|| [floor]);
        assert_eq!(f.situation, Situation::Air, "{status:?}");
        assert_eq!(f.status.status, Status::Fall, "{status:?}");
    }
}

/// `ftPikachuSpecialHiEndProcPhysics` (`ftpikachuspecialhi.c:449`): before
/// motion flag 1 the grounded end has no physics, so the `vel_air`
/// `ftPikachuSpecialHiEndBackupVel` zeroed holds Pikachu in place; from the
/// flag the 0.2 ground speed slides under friction.
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn quick_attack_ground_end_holds_still_until_flag1() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0);
    let mut f = fighter(
        FighterKind::Pikachu,
        AnyStatus::Pikachu(PikachuStatus::SpecialHiEnd),
        Vec3::ZERO,
    );
    f.situation = Situation::Ground;
    f.floor = Some(Standing {
        line: 3,
        flags: 0,
        normal: Vec2::new(0.0, 1.0),
    });
    f.physics.vel_ground.x = 20.0;
    f.pikachu.zip_flag1 = 0;
    f.tick_physics_map(&|| [floor]);
    assert_eq!(f.pos.x, 0.0);
    assert_eq!(f.physics.vel_air, Vec3::ZERO);
    assert_eq!(f.physics.vel_ground.x, 20.0);

    f.pikachu.zip_flag1 = 2;
    f.tick_physics_map(&|| [floor]);
    assert!(f.pos.x > 0.0 && f.pos.x < 20.0, "{}", f.pos.x);
}

#[test]
fn ness_blast_rebounds_steep_contacts_and_slides_shallow_walls() {
    let mut f = fighter(
        FighterKind::Ness,
        AnyStatus::Ness(NessStatus::SpecialAirHiJibaku),
        Vec3::new(0.0, 200.0, 0.0),
    );
    f.map_contacts.ceiling = Some(Contact {
        line: 1,
        flags: 0,
        normal: Vec2::new(0.0, -1.0),
    });
    air_callback(&mut f);
    assert_eq!(
        f.status.status,
        AnyStatus::Ness(NessStatus::SpecialAirHiBound)
    );
    assert_eq!(f.physics.vel_air.y, -100.0);
    assert_eq!(f.facing, Facing::Left);
    let mut f = fighter(
        FighterKind::Ness,
        AnyStatus::Ness(NessStatus::SpecialAirHiJibaku),
        Vec3::new(20.0, 100.0, 0.0),
    );
    f.ness.blast_angle = ssb_engine::math::sy_arc_tan2(100.0, 20.0);
    f.map_contacts.left_wall = Some(Contact {
        line: 2,
        flags: 0,
        normal: Vec2::new(-1.0, 0.0),
    });
    let speed = f.physics.vel_air.length();
    air_callback(&mut f);
    assert_eq!(
        f.status.status,
        AnyStatus::Ness(NessStatus::SpecialAirHiJibaku)
    );
    assert!(f.physics.vel_air.x.abs() < 0.01);
    assert!((f.physics.vel_air.y - speed).abs() < 0.01);
}

/// `ftCaptainSpecialLwBoundCheckGoto` (`ftcaptainspeciallw.c:128`): a
/// wall rebounds the kick only while the script's flag 1 is 1 (motion
/// frames 12 to 31), on the ground or in the air.
#[test]
fn falcon_kick_wall_rebound_obeys_the_source_flag_window() {
    for (flag1, air, rebound) in [
        (0, false, false),
        (1, false, true),
        (1, true, true),
        (2, false, false),
    ] {
        let mut f = fighter(
            FighterKind::Captain,
            AnyStatus::Captain(CaptainStatus::SpecialLw),
            Vec3::ZERO,
        );
        if air {
            f.become_airborne();
        }
        f.motion_script.flags[1] = flag1;
        f.map_contacts.left_wall = Some(Contact {
            line: 1,
            flags: 0,
            normal: Vec2::new(-1.0, 0.0),
        });
        let label = format!("flag1 {flag1} air {air}");
        assert_eq!(
            crate::captain::special_lw_proc_map(&mut f),
            rebound,
            "{label}"
        );
        let want = if rebound {
            CaptainStatus::SpecialLwBound
        } else {
            CaptainStatus::SpecialLw
        };
        assert_eq!(f.status.status, AnyStatus::Captain(want), "{label}");
        assert_eq!(f.situation == Situation::Air, air || rebound, "{label}");
        assert_eq!(
            f.motion_script.flags[1],
            if rebound || flag1 == 2 { 0 } else { flag1 }
        );
    }
}

/// `ftCaptainSpecialLwProcMap` (`ftcaptainspeciallw.c:158`): the script's
/// flag 1 = 2 at motion frame 32 is a one-pass pulse. Losing the floor in
/// that same map pass switches to `SpecialLwAir` at frame 0 there (N64
/// trace cpufx-d: status 231 first at el 62, clock 32); grounded in that
/// pass, the flag clears and a later fall keeps `SpecialLw`.
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn falcon_kick_switches_to_air_in_the_pass_that_loses_the_floor() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (0, 0), 0);
    for leave_at in [31.0f32, 32.0, 33.0] {
        let mut f = Fighter::new(FighterKind::Captain, 0, 3);
        f.coll = BODY;
        f.attributes.size = 1.0;
        f.situation = Situation::Ground;
        f.floor = Some(Standing {
            line: 3,
            flags: 0,
            normal: Vec2::new(0.0, 1.0),
        });
        f.pos = Vec3::new(-5.0, 0.0, 0.0);
        crate::captain::set_special_lw(&mut f);
        while f.status.clock < leave_at - 1.0 {
            f.tick_map(|| [floor]);
            assert_eq!(f.situation, Situation::Ground, "leave {leave_at}");
        }
        f.root_motion.delta.z = 20.0;
        f.tick_map(|| [floor]);
        assert_eq!(f.situation, Situation::Air, "leave {leave_at}");
        assert_eq!(f.physics.jumps_used, 1, "leave {leave_at}");
        let want = if leave_at == 32.0 {
            assert_eq!(f.status.anim_frame, 0.0);
            CaptainStatus::SpecialLwAir
        } else {
            CaptainStatus::SpecialLw
        };
        assert_eq!(
            f.status.status,
            AnyStatus::Captain(want),
            "leave {leave_at}"
        );
        // Walked off before the pulse: the pulse's own air pass switches.
        if leave_at == 31.0 {
            f.tick_map(|| [floor]);
            assert_eq!(
                f.status.status,
                AnyStatus::Captain(CaptainStatus::SpecialLwAir)
            );
            assert_eq!(f.status.anim_frame, 0.0);
        }
        // Grounded through the pulse: the kick stays `SpecialLw` in the air.
        if leave_at == 33.0 {
            assert_eq!(f.motion_script.flags[1], 0);
            f.tick_map(|| [floor]);
            assert_eq!(
                f.status.status,
                AnyStatus::Captain(CaptainStatus::SpecialLw)
            );
        }
    }
}

/// A grounded pass raises `MAP_FLAG_FLOOR` only on a new floor line
/// (`mpProcessCheckTestFloorCollision`): a Kirby standing from its first
/// tick makes no `ftParamKirbyTryMakeMapStarEffect` star, as on the N64
/// (RE-554: the boss stage's first tick draws no star particles).
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_standing_kirby_makes_no_floor_star() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0);
    let mut f = Fighter::new(FighterKind::Kirby, 0, 3);
    f.coll = BODY;
    f.situation = Situation::Ground;
    f.floor = Some(Standing {
        line: 3,
        flags: 0,
        normal: Vec2::new(0.0, 1.0),
    });
    for tick in 0..3 {
        f.tick_map(|| [floor]);
        assert_eq!(f.situation, Situation::Ground);
        assert!(!f.map_contacts.floor, "tick {tick}");
        assert!(
            !f.effects
                .iter()
                .any(|e| matches!(e, crate::fteffect::FighterEffect::KirbyStar(_))),
            "tick {tick}"
        );
    }
}

/// `ftCaptainSpecialLwDecideMapCollide`: once the script's flag 3 is set
/// (motion frame 36) the grounded kick stops at the floor's edge.
#[test]
fn falcon_kick_stops_at_the_edge_after_flag3() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (0, 0), 0);
    for flag3 in [0, 1] {
        let mut f = fighter(
            FighterKind::Captain,
            AnyStatus::Captain(CaptainStatus::SpecialLw),
            Vec3::ZERO,
        );
        f.attributes.size = 1.0;
        f.situation = Situation::Ground;
        f.floor = Some(Standing {
            line: 3,
            flags: 0,
            normal: Vec2::new(0.0, 1.0),
        });
        f.pos = Vec3::new(-5.0, 0.0, 0.0);
        f.motion_script.flags[3] = flag3;
        f.root_motion.delta.z = 20.0;
        f.tick_physics_map(&|| [floor]);
        let grounded = f.situation == Situation::Ground;
        assert_eq!(grounded, flag3 != 0, "flag3 {flag3}");
    }
}

#[test]
fn a_live_fighter_tick_reaches_the_wall_callback() {
    let wall = surface(Kind::LeftWall, 1, (100, -100), (100, 100), 0);
    let mut f = fighter(
        FighterKind::Pikachu,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHi),
        Vec3::new(200.0, 0.0, 0.0),
    );
    f.pikachu.zip_frames = 5;
    f.tick_map(|| [wall]);
    assert_eq!(f.pos.x, 90.0);
    assert_eq!(
        f.status.status,
        AnyStatus::Pikachu(PikachuStatus::SpecialAirHiEnd)
    );
    assert!(f.map_contacts.left_wall.is_some());
}

#[test]
fn a_held_cliff_uses_its_authored_pose_without_air_gravity() {
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::CliffWait),
        Vec3::ZERO,
    );
    // Expectations below are in unit size.
    f.attributes.size = 1.0;
    f.cliff.fall_wait = 100;
    f.cliff.line = 3;
    f.transn = Vec3::new(0.0, -180.0, -100.0);
    let floor = surface(Kind::Floor, 3, (100, 0), (1000, 0), 0);
    f.tick_map(|| [floor]);
    assert_eq!(f.pos, Vec3::new(0.0, -180.0, 0.0));
    assert_eq!(f.physics.vel_air, Vec3::ZERO);
}

fn moving(mut s: MapSurface, offset: Vec2, speed: Vec3) -> MapSurface {
    s.motion = Some(crate::weapon::SurfaceMotion { offset, speed });
    s
}

#[test]
fn a_spawn_over_a_moved_group_stands_where_the_group_is() {
    // `ftManagerInitFighter`'s `mpCollisionCheckProjectFloor` tests a
    // moving group's lines where the group stands. The vs-yoshi N64 trace
    // puts Mario's Entry at y -299.635 on the sunk island floor, not on
    // the floor's file position (-239), where the static projection put
    // him.
    let line = surface(Kind::Floor, 3, (-1000, -239), (1000, -239), 0);
    let floor = moving(line, Vec2::new(0.0, -60.635), Vec3::ZERO);
    let spawn = Vec3::new(629.0, -239.0, 0.0);
    let mut f = Fighter::new(FighterKind::Mario, 0, 3);
    f.pos = spawn;
    assert!(f.init_floor_map(&|| [floor]));
    assert_eq!(f.situation, Situation::Ground);
    assert_eq!(f.pos.y, -299.635);
    assert_eq!(f.floor.map(|s| s.line), Some(3));
    // The file position, as the static projection read it.
    let mut g = Fighter::new(FighterKind::Mario, 0, 3);
    g.pos = spawn;
    assert!(g.init_floor(floors([line])));
    assert_eq!(g.pos.y, -239.0);
}

#[test]
fn rising_fractional_floor_lands_a_stationary_body() {
    let floor = moving(
        surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0),
        Vec2::new(0.25, 100.5),
        Vec3::new(0.25, 100.5, 0.0),
    );
    let pos = Vec3::new(0.0, 50.0, 0.0);
    let out = move_air(&BodyColl::mario(), pos, pos, AirOptions::default(), || {
        [floor]
    });
    assert_eq!(out.moved.floor.unwrap().line, 3);
    assert_eq!(out.moved.pos.y, 100.5);
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn moving_wall_and_ceiling_use_relative_sweeps_and_world_correction() {
    let wall = moving(
        surface(Kind::LeftWall, 1, (500, -1000), (500, 1000), 0),
        Vec2::new(-200.5, 0.0),
        Vec3::new(-200.5, 0.0, 0.0),
    );
    let from = Vec3::new(200.0, 0.0, 0.0);
    let out = move_air(
        &BodyColl::mario(),
        from,
        from,
        AirOptions::default(),
        || [wall],
    );
    assert_eq!(out.contacts.left_wall.unwrap().line, 1);
    assert_eq!(out.moved.pos.x, 149.5);
    let ceil = moving(
        surface(Kind::Ceiling, 2, (-1000, 500), (1000, 500), 0),
        Vec2::new(0.0, -200.25),
        Vec3::new(0.0, -200.25, 0.0),
    );
    let out = move_air(
        &BodyColl::mario(),
        Vec3::ZERO,
        Vec3::ZERO,
        AirOptions::default(),
        || [ceil],
    );
    assert_eq!(out.moved.pos.y, -20.25);
    assert_eq!(out.contacts.ceiling.unwrap().line, 2);
}

#[test]
fn group_carry_is_added_on_the_first_substep() {
    let floor = moving(
        surface(Kind::Floor, 3, (-2000, 0), (2000, 0), 0),
        Vec2::new(300.0, 0.0),
        Vec3::new(300.0, 0.0, 20.0),
    );
    let wall = surface(Kind::LeftWall, 4, (400, -1000), (400, 1000), 0);
    let body = BodyColl {
        top: 100.0,
        center: 50.0,
        bottom: 0.0,
        width: 20.0,
    };
    let (out, contact) = move_ground(
        &body,
        Vec3::ZERO,
        Vec3::new(1000.0, 0.0, 60.0),
        3,
        false,
        || [floor, wall],
    );
    assert_eq!(out.pos, Vec3::new(380.0, 0.0, 30.0));
    assert!(contact.left_wall.is_some());
}

#[test]
fn copied_diamond_sweeps_previous_bottom_to_current_bottom() {
    let floor = surface(Kind::Floor, 3, (-1000, -50), (1000, -50), 0);
    let previous = BodyColl::mario();
    let current = BodyColl {
        bottom: -100.0,
        ..previous
    };
    let out = move_air_from_shape(
        &current,
        &previous,
        Vec3::ZERO,
        Vec3::ZERO,
        AirOptions::default(),
        || [floor],
    );
    assert_eq!(out.moved.pos.y, 50.0);
    assert!(out.moved.floor.is_some());
    assert!(move_air(
        &current,
        Vec3::ZERO,
        Vec3::ZERO,
        AirOptions::default(),
        || [floor]
    )
    .moved
    .floor
    .is_none());
}

#[test]
fn group_states_gate_translation_and_collision() {
    let mut group = MapGroup {
        translate: Vec3::new(25.5, 100.25, 0.0),
        ..MapGroup::default()
    };
    assert!(group.exists());
    assert!(group.motion().is_none());
    group.status = GroupStatus::On;
    assert_eq!(group.motion().unwrap().offset, Vec2::new(25.5, 100.25));
    group.set_position(Vec3::new(30.0, 99.75, 2.0));
    assert_eq!(group.speed, Vec3::new(4.5, -0.5, 2.0));
    for status in [GroupStatus::Off, GroupStatus::Hidden] {
        group.status = status;
        assert!(!group.exists());
    }
    group.status = GroupStatus::Show;
    assert!(group.exists());
}

#[test]
fn hitlag_keeps_fighter_attached_to_moving_floor() {
    let floor = moving(
        surface(Kind::Floor, 3, (-2000, 0), (2000, 0), 0),
        Vec2::new(12.5, 20.25),
        Vec3::new(12.5, 20.25, 0.0),
    );
    let mut f = fighter(FighterKind::Mario, Status::Wait.into(), Vec3::ZERO);
    f.place_on_stage([(3, floor.segment)]);
    f.hitlag = 10;
    f.tick_map(|| [floor]);
    assert_eq!(f.pos, Vec3::new(12.5, 20.25, 0.0));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn hanging_pose_follows_group_and_releases_when_group_is_disabled() {
    let floor = moving(
        surface(Kind::Floor, 3, (100, 0), (1000, 0), 0),
        Vec2::new(10.5, 25.25),
        Vec3::new(10.5, 25.25, 0.0),
    );
    let mut f = fighter(FighterKind::Mario, Status::CliffWait.into(), Vec3::ZERO);
    f.cliff.line = 3;
    f.cliff.fall_wait = 100;
    f.attributes.size = 2.0;
    f.transn = Vec3::new(0.0, -100.0, -50.0);
    f.tick_map(|| [floor]);
    assert_eq!(f.pos, Vec3::new(10.5, -174.75, 0.0));
    f.tick_map(core::iter::empty);
    assert_eq!(f.status.status, Status::Fall);
    assert!(f.floor.is_none());
}

#[test]
fn cliff_phase_two_places_on_the_current_corner_and_follows_transn() {
    let floor = moving(
        surface(Kind::Floor, 3, (100, 0), (1000, 0), 0),
        Vec2::new(10.5, 25.25),
        Vec3::ZERO,
    );
    let mut f = fighter(
        FighterKind::Fox,
        Status::CliffClimbQuick2.into(),
        Vec3::new(-400.0, -100.0, 0.0),
    );
    // Expectations below are in unit size.
    f.attributes.size = 1.0;
    f.cliff.line = 3;
    f.cliff.place_phase2 = true;
    f.set_root_motion(crate::physics::RootMotion {
        delta: Vec3::new(0.0, 0.0, 12.0),
        rotate_z: 0.0,
        ..Default::default()
    });
    f.tick_map(|| [floor]);
    assert_eq!(f.pos, Vec3::new(127.5, 25.25, 0.0));
    assert!(f.is_grounded());
    assert_eq!(f.floor.unwrap().line, 3);
}

#[test]
fn full_signed_vertex_range_survives_axis_reflection_and_widening() {
    let ceil = surface(
        Kind::Ceiling,
        1,
        (i16::MIN, i16::MIN),
        (i16::MAX, i16::MIN),
        0,
    );
    let moved = air(
        &[ceil],
        Vec3::new(0.0, -32800.0, 0.0),
        Vec3::new(0.0, -32760.0, 0.0),
    );
    assert_eq!(moved.moved.pos.y, -32788.0);
    assert_eq!(moved.contacts.ceiling.unwrap().normal, Vec2::new(0.0, -1.0));
    let floor = surface(Kind::Floor, 2, (i16::MIN, 0), (i16::MAX, 0), 0);
    let moved = air(
        &[floor],
        Vec3::new(0.0, 20.0, 0.0),
        Vec3::new(0.0, -20.0, 0.0),
    );
    assert_eq!(moved.moved.floor.unwrap().line, 2);
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_live_fighter_catches_with_hand_reach_and_respects_ledge_hog() {
    let floor = surface(Kind::Floor, 3, (-100, 0), (100, 0), collision::flags::CLIFF);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::Fall),
        Vec3::new(0.0, -20.0, 0.0),
    );
    f.pos = Vec3::new(-150.0, -40.0, 0.0);
    f.cliff_reach = Vec2::new(100.0, 50.0);
    let mut occupied = f.clone();
    occupied.occupied_cliffs[0] = Some((3, Facing::Right));
    f.tick_map(|| [floor]);
    assert_eq!(f.status.status, AnyStatus::Common(Status::CliffCatch));
    assert_eq!(f.pos, Vec3::new(-100.0, 0.0, 0.0));
    assert!(f.floor.is_none());
    occupied.tick_map(|| [floor]);
    assert_eq!(occupied.status.status, AnyStatus::Common(Status::Fall));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn helpless_fall_pass_callback_uses_the_exact_down_stick_threshold() {
    let floor = surface(Kind::Floor, 3, (-100, 0), (100, 0), collision::flags::PASS);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::FallSpecial),
        Vec3::new(0.0, -20.0, 0.0),
    );
    f.pos.y = 10.0;
    f.fall_special.is_allow_pass = true;
    f.input.stick_y = -45;
    let mut lands = f.clone();
    lands.input.stick_y = -44;
    f.tick_map(|| [floor]);
    assert!(f.floor.is_none());
    assert!(f.pos.y < 0.0);
    lands.tick_map(|| [floor]);
    assert!(lands.floor.is_some());
    assert_eq!(lands.pos.y, 0.0);
}

#[test]
fn swallowed_star_reflects_from_the_ceiling_with_source_flag_updates() {
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::ThrownKirbyStar),
        Vec3::new(0.0, 100.0, 0.0),
    );
    f.kirby_capture.flag1 = 20;
    f.map_contacts.ceiling = Some(Contact {
        line: 1,
        flags: 0,
        normal: Vec2::new(0.0, -1.0),
    });
    air_callback(&mut f);
    assert_eq!(f.physics.vel_air.y, -100.0);
    assert_eq!(f.kirby_capture.flag1, 0);
    assert_eq!(f.kirby_capture.lr, 1.0);
}

#[test]
fn aerial_jump_and_recovery_cliff_gates_follow_their_source_callbacks() {
    let mut f = fighter(
        FighterKind::Captain,
        AnyStatus::Captain(CaptainStatus::SpecialAirHi),
        Vec3::new(0.0, -1.0, 0.0),
    );
    f.captain.dive_cliff_wait = 1;
    assert!(!allows_cliff(&f));
    f.physics.vel_air.y = 1.0;
    assert!(allows_cliff(&f));
    f.captain.dive_cliff_wait = 0;
    f.physics.vel_air.y = -1.0;
    assert!(allows_cliff(&f));
    f.status.status = AnyStatus::Kirby(KirbyStatus::JumpAerialF5);
    assert!(allows_cliff(&f));
    f.status.status = AnyStatus::Purin(PurinStatus::JumpAerialF3);
    assert!(allows_cliff(&f));
    // `ftPikachuSpecialAirHiStartProcMap` is `mpCommonProcFighterCliff`.
    f.status.status = AnyStatus::Pikachu(PikachuStatus::SpecialAirHiStart);
    assert!(allows_cliff(&f));
    // `ftYoshiSpecialLwStartProcMap`: the ledge once flag 1 is up and Yoshi
    // is not rising.
    f.status.status = AnyStatus::Yoshi(status::YoshiStatus::SpecialAirLwStart);
    f.motion_script.flags[1] = 0;
    assert!(!allows_cliff(&f));
    f.motion_script.flags[1] = 1;
    assert!(allows_cliff(&f));
    f.physics.vel_air.y = 1.0;
    assert!(!allows_cliff(&f));
}

// ---------------------------------------------------------------------------
// Damage sweep (`mpCommonProcFighterDamage`) and the surface reactions
// ---------------------------------------------------------------------------

fn damage(s: &[MapSurface], from: Vec3, to: Vec3, prev: u16, hitlag: bool) -> DamageMoved {
    move_damage(&BODY, from, to, prev, hitlag, None, || s.iter().copied())
}

#[test]
fn a_head_on_wall_is_struck_only_above_30_units_and_once() {
    let wall = surface(Kind::LeftWall, 1, (100, -100), (100, 100), 0);
    let fast = damage(
        &[wall],
        Vec3::new(50.0, 0.0, 0.0),
        Vec3::new(131.0, 0.0, 0.0),
        0,
        false,
    );
    assert!(fast.collide);
    assert_eq!(fast.mask_curr, MASK_LWALL);
    assert_eq!(fast.moved.pos.x, 90.0);
    assert_eq!(fast.lwall_normal, Vec2::new(-1.0, 0.0));
    // `lbCommonMag2D(&pos_diff) > 30.0F`: 30 exactly only stops.
    let slow = damage(
        &[wall],
        Vec3::new(70.0, 0.0, 0.0),
        Vec3::new(100.0, 0.0, 0.0),
        0,
        false,
    );
    assert!(!slow.collide);
    assert_eq!(slow.moved.pos.x, 90.0);
    // Already struck last frame (`coll_mask_prev`): no second bounce.
    let again = damage(
        &[wall],
        Vec3::new(50.0, 0.0, 0.0),
        Vec3::new(131.0, 0.0, 0.0),
        MASK_LWALL,
        false,
    );
    assert!(!again.collide);
}

#[test]
fn a_wall_is_struck_only_beyond_110_degrees_from_its_normal() {
    let wall = surface(Kind::LeftWall, 1, (100, -500), (100, 500), 0);
    // 100 across, 250 up: 111.8 degrees from (-1, 0).
    let steep = damage(
        &[wall],
        Vec3::new(50.0, 0.0, 0.0),
        Vec3::new(150.0, 250.0, 0.0),
        0,
        false,
    );
    assert_eq!(steep.mask_curr, MASK_LWALL);
    // 100 across, 300 up: 108.4 degrees, a graze.
    let graze = damage(
        &[wall],
        Vec3::new(50.0, 0.0, 0.0),
        Vec3::new(150.0, 300.0, 0.0),
        0,
        false,
    );
    assert_eq!(graze.mask_curr, 0);
    assert_eq!(graze.moved.pos.x, 90.0);
}

#[test]
fn a_damage_floor_lands_steep_falls_and_carries_grazes_and_hitlag() {
    let floor = surface(Kind::Floor, 2, (-1000, 0), (1000, 0), 0);
    let steep = damage(
        &[floor],
        Vec3::new(0.0, 40.0, 0.0),
        Vec3::new(20.0, -40.0, 0.0),
        0,
        false,
    );
    assert!(steep.collide);
    assert_eq!(steep.mask_curr, MASK_FLOOR);
    assert_eq!(steep.moved.floor.unwrap().line, 2);
    assert_eq!(steep.moved.pos.y, 0.0);
    // 200 across, 40 down is 11 degrees below the floor: carried along it,
    // still airborne (`mpProcessSetCollideFloor`).
    let graze = damage(
        &[floor],
        Vec3::new(0.0, 20.0, 0.0),
        Vec3::new(200.0, -20.0, 0.0),
        0,
        false,
    );
    assert!(!graze.collide);
    assert!(graze.moved.floor.is_none());
    assert!(graze.contacts.floor);
    assert_eq!(graze.moved.pos, Vec3::new(200.0, 0.0, 0.0));
    let lag = damage(
        &[floor],
        Vec3::new(0.0, 40.0, 0.0),
        Vec3::new(0.0, -40.0, 0.0),
        0,
        true,
    );
    assert!(lag.moved.floor.is_none());
    assert_eq!(lag.moved.pos.y, 0.0);
}

#[test]
fn a_struck_wall_bounces_a_tumble_into_wall_damage() {
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::DamageFlyN),
        Vec3::new(10.0, 0.0, 0.0),
    );
    f.physics.vel_knockback = Vec3::new(90.0, -20.0, 0.0);
    crate::reaction::set_wall_damage(&mut f, Vec2::new(-1.0, 0.0), Vec3::ZERO);
    assert_eq!(f.status.status, AnyStatus::Common(Status::WallDamage));
    // `lbCommonReflect2D` of (100, -20) off (-1, 0), scaled by 0.8.
    assert_eq!(f.physics.vel_knockback, Vec3::new(-80.0, -16.0, 0.0));
    assert_eq!(f.physics.vel_air, Vec3::ZERO);
    assert_eq!(f.facing, Facing::Right);
    let kb = ssb_engine::math::sqrt(80.0 * 80.0 + 16.0 * 16.0);
    assert_eq!(f.hitstun, (kb / 1.875) as u16);
    assert_eq!(f.damage_knockback_stack, kb);
    assert_eq!(f.intangible_frames, 15);
    assert_eq!(f.status.timing.anim_speed, 2.0);
}

#[test]
fn a_live_tumble_into_a_wall_bounces_and_falls_when_hitstun_ends() {
    let wall = surface(Kind::LeftWall, 1, (100, -500), (100, 500), 0);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::DamageFlyN),
        Vec3::ZERO,
    );
    f.physics.vel_knockback = Vec3::new(120.0, 0.0, 0.0);
    f.hitstun = 60;
    f.tick_map(|| [wall]);
    assert_eq!(f.status.status, AnyStatus::Common(Status::WallDamage));
    assert!(f.physics.vel_knockback.x < 0.0);
    assert_eq!(f.reaction.coll_mask_curr, MASK_LWALL);
    let hitstun = f.hitstun;
    for _ in 0..hitstun {
        f.tick_map(|| [wall]);
    }
    assert_eq!(f.status.status, AnyStatus::Common(Status::DamageFall));
}

#[test]
fn a_steep_tumble_landing_knocks_down_or_techs() {
    let floor = surface(Kind::Floor, 2, (-1000, 0), (1000, 0), 0);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::DamageFlyN),
        Vec3::ZERO,
    );
    f.pos.y = 30.0;
    f.physics.vel_knockback = Vec3::new(10.0, -60.0, 0.0);
    f.hitstun = 30;
    f.mario_special_lw.rise_exhausted = true;
    // No Z tap yet (`ftManagerInitFighter` starts the count at 0).
    f.tics_since_last_z = crate::status::ZTRIGLAST_TICS_MAX;
    let mut tech = f.clone();
    f.tick_map(|| [floor]);
    assert_eq!(f.status.status, AnyStatus::Common(Status::DownBounceU));
    // `mpCommonProcFighterDamage`'s landing (`mpcommon.c:802`).
    assert!(!f.mario_special_lw.rise_exhausted);
    assert!(f.is_grounded());
    assert_eq!(f.pos.y, 0.0);
    tech.tics_since_last_z = 5;
    tech.tick_map(|| [floor]);
    assert_eq!(tech.status.status, AnyStatus::Common(Status::Passive));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn a_fast_rise_into_a_ceiling_stops_ceil_then_falls() {
    let ceil = surface(Kind::Ceiling, 4, (-1000, 100), (1000, 100), 0);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::JumpF),
        Vec3::new(5.0, 45.0, 0.0),
    );
    f.pos.y = 60.0;
    let mut slow = f.clone();
    f.tick_map(|| [ceil]);
    assert_eq!(f.status.status, AnyStatus::Common(Status::StopCeil));
    assert!(!f.is_grounded());
    assert_eq!(f.physics.vel_air.y, 0.0);
    // No `proc_physics`: the bonk neither falls nor slows.
    let (x, vx) = (f.pos.x, f.physics.vel_air.x);
    assert!(vx > 0.0);
    f.tick_map(|| [ceil]);
    assert_eq!(f.physics.vel_air, Vec3::new(vx, 0.0, 0.0));
    assert_eq!(f.pos.x, x + vx);
    let len = crate::motion::anim_length(FighterKind::Mario, Status::StopCeil.into()).unwrap();
    for _ in 0..len as usize {
        f.tick_map(|| [ceil]);
    }
    assert_eq!(f.status.status, AnyStatus::Common(Status::Fall));
    // After gravity the rise is below `CEILHEAVY_VEL_Y_MIN`.
    slow.physics.vel_air.y = 31.0;
    slow.tick_map(|| [ceil]);
    assert_eq!(slow.status.status, AnyStatus::Common(Status::JumpF));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn damage_fall_catches_a_ledge() {
    let floor = surface(Kind::Floor, 3, (-100, 0), (100, 0), collision::flags::CLIFF);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::DamageFall),
        Vec3::new(0.0, -20.0, 0.0),
    );
    f.pos = Vec3::new(-150.0, -40.0, 0.0);
    f.cliff_reach = Vec2::new(100.0, 50.0);
    f.mario_special_lw.rise_exhausted = true;
    f.tick_map(|| [floor]);
    assert_eq!(f.status.status, AnyStatus::Common(Status::CliffCatch));
    // `mpcommon.c:570`: the catch runs `mpCommonSetFighterLandingParams`.
    assert!(!f.mario_special_lw.rise_exhausted);
}

#[test]
fn ness_jibaku_bounces_through_the_shared_down_bounce() {
    let mut f = fighter(
        FighterKind::Ness,
        AnyStatus::Ness(NessStatus::SpecialHiJibaku),
        Vec3::ZERO,
    );
    f.situation = Situation::Ground;
    crate::ness::map_down_bounce(&mut f);
    assert_eq!(f.status.status, AnyStatus::Common(Status::DownBounceU));
    assert_eq!(f.damage_mul, 0.5);
    let len = crate::motion::anim_length(FighterKind::Ness, Status::DownBounceU.into());
    assert_eq!(f.status.timing.anim_length, len);
}

#[test]
fn cliff_release_sweeps_from_the_outside_corner_into_the_live_pose() {
    let wall = surface(Kind::LeftWall, 1, (0, -100), (0, 100), 0);
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::CliffWait),
        Vec3::new(0.0, -10.0, 0.0),
    );
    f.cliff.corner = Vec2::ZERO;
    f.cliff.line = 3;
    status::cliff_release_position(&mut f);
    assert_eq!(f.pos.x, 0.0, "the source changes pos_prev, not TopN");
    status::set_fall(&mut f);
    f.hitlag = 4;
    f.tick_map(|| [wall]);
    assert_eq!(f.pos.x, -BODY.width);
    assert!(f.cliff.release_previous.is_none());
}

/// `mpCommonRunFighterCollisionDefault` as a throw's release runs it
/// (RE-472): one pass from the catcher to a TopN dropped below the floor
/// lands it on the floor where it is, however far the sweep.
#[test]
fn a_released_fighter_dropped_below_the_floor_is_put_back_on_it() {
    let floor = surface(Kind::Floor, 0, (-1000, -6), (1000, -6), 0);
    let pos = run_default_collision(
        &BodyColl::mario(),
        &BodyColl::mario(),
        Vec3::new(104.91, -6.0, 0.0),
        Vec3::new(483.53, -16.81, 23.19),
        || [floor],
    );
    assert!((pos.x - 483.53).abs() < 0.01 && pos.y == -6.0, "{pos:?}");
    // Above the floor nothing moves it.
    let above = Vec3::new(483.53, 40.0, 0.0);
    assert_eq!(
        run_default_collision(
            &BodyColl::mario(),
            &BodyColl::mario(),
            Vec3::new(104.91, -6.0, 0.0),
            above,
            || [floor]
        ),
        above
    );
}

/// The map queries never compute on an unwritten stack slot. LLVM may run
/// a float compare or division before the branch that guards it (an
/// `Option` payload, a loop accumulator that starts as `None`), and a PSP
/// traps when that stack garbage is a signalling NaN (D-050). Each query
/// below runs on a stack filled with one, with the PSP's traps armed: a
/// speculated operation on garbage ends the process with SIGFPE. Only an
/// optimised build speculates (`cargo test --release`); a debug build
/// still runs the queries. `stack_poison` is the PSP-side detector.
#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
#[test]
fn map_queries_compute_nothing_on_unwritten_stack() {
    extern "C" {
        fn feenableexcept(excepts: i32) -> i32;
        fn fedisableexcept(excepts: i32) -> i32;
    }
    /// `FE_INVALID | FE_DIVBYZERO | FE_OVERFLOW`: what a PSP thread traps.
    const TRAPS: i32 = 0x01 | 0x04 | 0x08;
    /// Fills the stack the next call's frames reuse, and every SSE
    /// register, with a signalling NaN: an unwritten payload may live in
    /// either.
    #[inline(never)]
    fn poison() {
        let mut a = [0x7FA0_0000u32; 4096];
        core::hint::black_box(&mut a);
        // SAFETY: writes only the registers it declares clobbered.
        unsafe {
            core::arch::asm!(
                "movd xmm0, {snan:e}",
                "pshufd xmm0, xmm0, 0",
                "movaps xmm1, xmm0",
                "movaps xmm2, xmm0",
                "movaps xmm3, xmm0",
                "movaps xmm4, xmm0",
                "movaps xmm5, xmm0",
                "movaps xmm6, xmm0",
                "movaps xmm7, xmm0",
                "movaps xmm8, xmm0",
                "movaps xmm9, xmm0",
                "movaps xmm10, xmm0",
                "movaps xmm11, xmm0",
                "movaps xmm12, xmm0",
                "movaps xmm13, xmm0",
                "movaps xmm14, xmm0",
                "movaps xmm15, xmm0",
                snan = in(reg) 0x7FA0_0000u32,
                out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
                out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
                out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            );
        }
    }
    #[inline(never)]
    fn ground(s: &[MapSurface], from: Vec3, to: Vec3, c: Option<CliffEdge>) -> (Moved, Contacts) {
        move_ground_pushed(&BODY, from, to, Vec3::ZERO, 1, false, c, || {
            s.iter().copied()
        })
    }
    #[inline(never)]
    fn fall(s: &[MapSurface], from: Vec3, to: Vec3) -> AirMoved {
        move_air(&BODY, from, to, AirOptions::default(), || s.iter().copied())
    }
    #[inline(never)]
    fn weapon(s: &[MapSurface], from: Vec3, to: Vec3) -> bool {
        let mut pos = to;
        crate::wpmap::check_coll_end(&BODY, from, &mut pos, &|| s.iter().copied())
    }
    let s = [
        surface(Kind::Floor, 1, (-100, 0), (100, 0), collision::flags::CLIFF),
        surface(Kind::LeftWall, 2, (150, 100), (150, -200), 0),
        surface(Kind::RightWall, 3, (-150, -200), (-150, 100), 0),
        surface(Kind::Ceiling, 4, (-50, 300), (50, 300), 0),
    ];
    let teeter = Some(CliffEdge {
        facing: crate::fighter::Facing::Right,
        stick_x: 0,
    });
    // SAFETY: glibc's own functions; they change only this thread's FPU
    // control words.
    unsafe { feenableexcept(TRAPS) };
    poison();
    let off = ground(
        &s,
        Vec3::new(90.0, 0.0, 0.0),
        Vec3::new(120.0, 0.0, 0.0),
        None,
    );
    poison();
    let walk = ground(&s, Vec3::ZERO, Vec3::new(30.0, 0.0, 0.0), None);
    poison();
    let edge = ground(
        &s,
        Vec3::new(90.0, 0.0, 0.0),
        Vec3::new(120.0, 0.0, 0.0),
        teeter,
    );
    poison();
    let rise = fall(&s, Vec3::new(0.0, 100.0, 0.0), Vec3::new(10.0, 350.0, 0.0));
    poison();
    let past = fall(
        &s,
        Vec3::new(-150.0, 100.0, 0.0),
        Vec3::new(-150.0, -300.0, 0.0),
    );
    poison();
    let land = fall(&s, Vec3::new(50.0, 10.0, 0.0), Vec3::new(60.0, -10.0, 0.0));
    poison();
    let shot = weapon(&s, Vec3::new(0.0, 10.0, 0.0), Vec3::new(0.0, -10.0, 0.0));
    unsafe { fedisableexcept(TRAPS) };
    assert!(off.0.floor.is_none() && walk.0.floor.is_some() && edge.1.floor_edge);
    assert!(rise.contacts.ceiling.is_some() && past.contacts.right_wall.is_some());
    assert!(land.moved.floor.is_some() && shot);
}

/// The fighter's queued surface-strike effects (RE-503).
fn impacts(f: &Fighter) -> std::vec::Vec<crate::fteffect::FighterEffect> {
    use crate::fteffect::FighterEffect as E;
    f.effects
        .iter()
        .copied()
        .filter(|e| matches!(e, E::ImpactWave { .. } | E::Quake(_)))
        .collect()
}

fn wave(pos: Vec3, normal: Vec2) -> crate::fteffect::FighterEffect {
    crate::fteffect::FighterEffect::ImpactWave {
        pos,
        rotate: ssb_engine::math::sy_arc_tan2(-normal.x, normal.y),
    }
}

/// `ftCommonWallDamageCheckGoto`: the wave on the struck side of the
/// diamond at TopN's `x, y` (z 0), then a magnitude-2 quake.
#[test]
fn wall_damage_makes_an_impact_wave_then_a_quake() {
    use crate::fteffect::FighterEffect as E;
    for (mask, offset) in [
        (MASK_LWALL, Vec2::new(10.0, 10.0)),
        (MASK_RWALL, Vec2::new(-10.0, 10.0)),
        (MASK_CEIL, Vec2::new(0.0, 20.0)),
    ] {
        let mut f = fighter(
            FighterKind::Mario,
            AnyStatus::Common(Status::DamageFlyN),
            Vec3::new(10.0, 0.0, 0.0),
        );
        f.pos = Vec3::new(100.0, 50.0, 7.0);
        f.physics.vel_knockback = Vec3::new(90.0, 40.0, 0.0);
        let normal = Vec2::new(-0.6, 0.8);
        let sweep = DamageMoved {
            moved: Moved {
                pos: f.pos,
                floor: None,
            },
            contacts: Contacts::default(),
            mask_curr: mask,
            collide: true,
            lwall_normal: normal,
            rwall_normal: normal,
            ceil_normal: normal,
        };
        crate::reaction::damage_air_proc_map(&mut f, &sweep);
        assert_eq!(f.status.status, AnyStatus::Common(Status::WallDamage));
        let pos = Vec3::new(100.0 + offset.x, 50.0 + offset.y, 0.0);
        assert_eq!(impacts(&f), [wave(pos, normal), E::Quake(2)], "{mask:#x}");
    }
}

/// `ftNessSpecialAirHiJibakuBoundSetStatus`: a bound off the ceiling makes
/// the wave at the diamond's top, then the quake.
#[test]
fn pk_thunder_bound_makes_an_impact_wave_then_a_quake() {
    use crate::fteffect::FighterEffect as E;
    let mut f = fighter(
        FighterKind::Ness,
        AnyStatus::Ness(NessStatus::SpecialAirHiJibaku),
        Vec3::new(0.0, 80.0, 0.0),
    );
    f.pos = Vec3::new(-30.0, 200.0, 0.0);
    let normal = Vec2::new(0.0, -1.0);
    f.map_contacts.ceiling = Some(Contact {
        line: 1,
        flags: 0,
        normal,
    });
    air_callback(&mut f);
    assert_eq!(
        f.status.status,
        AnyStatus::Ness(NessStatus::SpecialAirHiBound)
    );
    assert_eq!(
        impacts(&f),
        [wave(Vec3::new(-30.0, 220.0, 0.0), normal), E::Quake(2)]
    );
}

/// `ftCommonThrownCommonStarProcMap`: the star's quake comes first, then
/// the wave at TopN's translation from before the collision moved it, on
/// the struck side of the diamond.
#[test]
fn a_kirby_star_bounce_makes_a_quake_then_an_impact_wave() {
    use crate::fteffect::FighterEffect as E;
    let mut f = fighter(
        FighterKind::Mario,
        AnyStatus::Common(Status::ThrownKirbyStar),
        Vec3::new(-50.0, 0.0, 0.0),
    );
    f.pos = Vec3::new(40.0, 60.0, 0.0);
    let normal = Vec2::new(1.0, 0.0);
    f.map_contacts.right_wall = Some(Contact {
        line: 1,
        flags: 0,
        normal,
    });
    let before = Vec3::new(35.0, 60.0, 0.0);
    air_callback_at(&mut f, before);
    assert_eq!(
        impacts(&f),
        [E::Quake(2), wave(Vec3::new(25.0, 70.0, 0.0), normal)]
    );
}

/// The playtest's "occasional Fox ledge freeze" sweep: every fighter,
/// caught from every status [`allows_cliff`] lets catch, under hitlag on
/// the catch frame and while hanging, a hogged corner, a moving line,
/// `is_ignore_dead`, high damage and each ledge input, leaves every cliff
/// status within its clip (CliffWait: its fall wait), counting only the
/// frames out of hitlag. Fox's looping CliffCatch ends at its 4-frame wrap
/// (`ftAnimEndCheckSetStatus`, RE-553).
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn every_ledge_catch_leaves_its_cliff_statuses_in_time() {
    use crate::status::{DonkeyStatus, LinkStatus, MarioStatus, YoshiStatus};
    use ssb_engine::input::{ControllerState, N64Buttons};

    #[derive(Clone, Copy, Debug)]
    enum Mod {
        None,
        HitlagAtCatch(u16),
        HitlagInWait(u16),
        IgnoreDead,
        Hogged,
        Moving(i16, i16),
        HighDamage,
    }
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Input {
        Neutral,
        Up,
        A,
        Z,
        Drop,
    }
    fn entries(kind: FighterKind) -> Vec<AnyStatus> {
        let mut v: Vec<AnyStatus> = [
            Status::JumpF,
            Status::JumpB,
            Status::JumpAerialF,
            Status::JumpAerialB,
            Status::Fall,
            Status::FallAerial,
            Status::Pass,
            Status::FallSpecial,
            Status::DamageFall,
        ]
        .into_iter()
        .map(AnyStatus::Common)
        .collect();
        v.extend(match kind {
            FighterKind::Mario | FighterKind::Luigi => {
                vec![AnyStatus::Mario(MarioStatus::SpecialAirHi)]
            }
            FighterKind::Fox => vec![
                AnyStatus::Fox(FoxStatus::SpecialAirHiEnd),
                AnyStatus::Fox(FoxStatus::SpecialAirHiBound),
            ],
            FighterKind::Donkey => vec![AnyStatus::Donkey(DonkeyStatus::SpecialAirHi)],
            FighterKind::Link => vec![AnyStatus::Link(LinkStatus::SpecialAirHi)],
            FighterKind::Yoshi => vec![
                AnyStatus::Yoshi(YoshiStatus::SpecialAirHi),
                AnyStatus::Yoshi(YoshiStatus::SpecialAirLwLoop),
            ],
            FighterKind::Captain => vec![AnyStatus::Captain(CaptainStatus::SpecialAirHi)],
            FighterKind::Kirby => [
                KirbyStatus::SpecialAirHi,
                KirbyStatus::SpecialAirHiFall,
                KirbyStatus::JumpAerialF1,
                KirbyStatus::JumpAerialF2,
                KirbyStatus::JumpAerialF3,
                KirbyStatus::JumpAerialF4,
                KirbyStatus::JumpAerialF5,
            ]
            .into_iter()
            .map(AnyStatus::Kirby)
            .collect(),
            FighterKind::Pikachu => [
                PikachuStatus::SpecialAirHiStart,
                PikachuStatus::SpecialAirHi,
                PikachuStatus::SpecialAirHiEnd,
            ]
            .into_iter()
            .map(AnyStatus::Pikachu)
            .collect(),
            FighterKind::Purin => [
                PurinStatus::JumpAerialF1,
                PurinStatus::JumpAerialF2,
                PurinStatus::JumpAerialF3,
                PurinStatus::JumpAerialF4,
                PurinStatus::JumpAerialF5,
            ]
            .into_iter()
            .map(AnyStatus::Purin)
            .collect(),
            FighterKind::Ness => [
                NessStatus::SpecialAirHiStart,
                NessStatus::SpecialAirHiHold,
                NessStatus::SpecialAirHiEnd,
                NessStatus::SpecialAirHiJibaku,
                NessStatus::SpecialAirHiBound,
            ]
            .into_iter()
            .map(AnyStatus::Ness)
            .collect(),
            _ => vec![],
        });
        v
    }
    fn is_cliff(s: AnyStatus) -> Option<Status> {
        match s {
            AnyStatus::Common(c)
                if (Status::CliffCatch as u32..=Status::CliffEscapeSlow2 as u32)
                    .contains(&(c as u32)) =>
            {
                Some(c)
            }
            _ => None,
        }
    }

    let kinds = [
        FighterKind::Mario,
        FighterKind::Fox,
        FighterKind::Donkey,
        FighterKind::Samus,
        FighterKind::Luigi,
        FighterKind::Link,
        FighterKind::Yoshi,
        FighterKind::Captain,
        FighterKind::Kirby,
        FighterKind::Pikachu,
        FighterKind::Purin,
        FighterKind::Ness,
    ];
    let mut mods = vec![Mod::None, Mod::IgnoreDead, Mod::Hogged, Mod::HighDamage];
    for n in [1, 2, 3, 4, 5, 8, 13, 20] {
        mods.push(Mod::HitlagAtCatch(n));
        mods.push(Mod::HitlagInWait(n));
    }
    for d in [(1, 0), (-1, 0), (0, 1), (0, -1), (3, 2)] {
        mods.push(Mod::Moving(d.0, d.1));
    }
    let inputs = [Input::Neutral, Input::Up, Input::A, Input::Z, Input::Drop];
    let (mut runs, mut caught, mut episodes) = (0u32, 0u32, 0u32);
    for kind in kinds {
        let mut fall_caught = false;
        for entry in entries(kind) {
            for &m in &mods {
                for &input in &inputs {
                    // The fall wait's 1,080 frames: once per modifier
                    // family keeps the sweep's time down.
                    if input == Input::Neutral
                        && !matches!(
                            m,
                            Mod::None | Mod::HighDamage | Mod::HitlagInWait(20) | Mod::Moving(3, 2)
                        )
                    {
                        continue;
                    }
                    runs += 1;
                    let offset = core::cell::Cell::new((0i16, 0i16));
                    let floor = || {
                        let (dx, dy) = offset.get();
                        [surface(
                            Kind::Floor,
                            3,
                            (-100 + dx, dy),
                            (100 + dx, dy),
                            collision::flags::CLIFF,
                        )]
                    };
                    let mut f = fighter(kind, entry, Vec3::new(0.0, -20.0, 0.0));
                    f.pos = Vec3::new(-150.0, -40.0, 0.0);
                    f.cliff_reach = Vec2::new(100.0, 50.0);
                    if let AnyStatus::Mario(_) = entry {
                        f.motion_script.flags[1] = 1;
                    }
                    match m {
                        Mod::IgnoreDead => f.dead.is_ignore_dead = true,
                        Mod::Hogged => f.occupied_cliffs[0] = Some((3, Facing::Right)),
                        Mod::HighDamage => f.damage = status::CLIFF_DAMAGE_HIGH,
                        _ => {}
                    }
                    let label = format!("{kind:?} {entry:?} {m:?} {input:?}");
                    let mut current: Option<(Status, u32)> = None;
                    let mut wait_frames = 0u32;
                    let mut hit_wait = false;
                    let mut got = false;
                    let mut free = 0u32;
                    for tick in 0..1600u32 {
                        if let Mod::Moving(dx, dy) = m {
                            let (x, y) = offset.get();
                            offset.set((x + dx, y + dy));
                        }
                        let in_wait = f.status.status == AnyStatus::Common(Status::CliffWait);
                        if in_wait {
                            wait_frames += 1;
                        }
                        let mut pad = ControllerState::default();
                        if in_wait && wait_frames > 2 {
                            match input {
                                Input::Neutral => {}
                                Input::Up => pad.stick_y = 80,
                                Input::A if wait_frames == 3 => {
                                    pad.buttons = N64Buttons(N64Buttons::A)
                                }
                                Input::Z if wait_frames == 3 => {
                                    pad.buttons = N64Buttons(N64Buttons::Z)
                                }
                                Input::Drop => {
                                    pad.stick_x = -80 * f.facing.sign() as i8;
                                    pad.stick_y = -80;
                                }
                                _ => {}
                            }
                        }
                        f.set_input(pad, false, false);
                        f.tick_map(floor);
                        let now = is_cliff(f.status.status);
                        if now == Some(Status::CliffCatch) && !got {
                            got = true;
                            caught += 1;
                            if let Mod::HitlagAtCatch(n) = m {
                                f.hitlag = n;
                            }
                        }
                        if now == Some(Status::CliffWait) && !hit_wait {
                            if let Mod::HitlagInWait(n) = m {
                                hit_wait = true;
                                f.hitlag = n;
                            }
                        }
                        current = match (now, current) {
                            (Some(s), Some((c, n))) if s == c => {
                                Some((s, n + u32::from(!f.is_in_hitlag())))
                            }
                            (Some(s), _) => {
                                if s == Status::CliffCatch {
                                    episodes += 1;
                                }
                                Some((s, 1))
                            }
                            (None, _) => None,
                        };
                        if let Some((s, n)) = current {
                            let bound = if s == Status::CliffWait {
                                (if f.damage < status::CLIFF_DAMAGE_HIGH {
                                    status::CLIFF_FALL_WAIT_DAMAGE_LOW
                                } else {
                                    status::CLIFF_FALL_WAIT_DAMAGE_HIGH
                                }) as u32
                            } else {
                                crate::motion::anim_length(kind, s.into()).map_or(4, |l| l as u32)
                            };
                            assert!(
                                n <= bound + 2,
                                "{label}: {s:?} for {n} frames (bound {bound}) at tick {tick}: \
                                 clock {} anim_frame {} begin {} hitlag {} fall_wait {}",
                                f.status.clock,
                                f.status.anim_frame,
                                f.status.anim_frame_begin,
                                f.hitlag,
                                f.cliff.fall_wait,
                            );
                        }
                        // Out of reach, or off the ledge for a second.
                        free = if now.is_none() { free + 1 } else { 0 };
                        if (!got && tick > 150) || (got && free > 60) {
                            break;
                        }
                    }
                    if matches!(m, Mod::Hogged) {
                        assert!(!got, "{label}: caught a hogged corner");
                    }
                    if entry == AnyStatus::Common(Status::Fall) && matches!(m, Mod::None) {
                        assert!(got, "{label}: no catch");
                        fall_caught = true;
                    }
                }
            }
        }
        assert!(fall_caught, "{kind:?}");
    }
    eprintln!("ledge sweep: {runs} runs, {caught} catches, {episodes} cliff episodes");
    assert!(caught > runs / 3, "{caught} of {runs}");
}

/// `mpCollisionGetLineDistanceLR` divides before it multiplies (its object
/// code: `sub.s`, `div.s`, `mul.s`, `add.s`): at `y = 1` on `(0,0)-(7,3)`
/// that is `0x40155556`, where multiplying first gives `0x40155555`.
#[test]
fn wall_line_distance_divides_before_multiplying() {
    let s = Segment {
        x1: 0,
        y1: 0,
        x2: 7,
        y2: 3,
        flags: 0,
    };
    assert_eq!(line_distance_lr(&s, 1.0).to_bits(), 0x4015_5556);
}

/// `mpCollisionCheckFloorLineCollisionSame` (the CPU's path checks): a
/// floor only stops a segment that comes down onto it from above; one
/// rising through it from below crosses nothing (N64 1P stage 4, tick
/// 885).
#[test]
fn the_same_line_check_only_sees_a_floor_from_above() {
    let surfaces = [surface(Kind::Floor, 3, (-100, 0), (100, 0), 0)];
    let s = || surfaces.iter().copied();
    let down = line_crossing_same(&s, Kind::Floor, Vec2::new(0.0, 50.0), Vec2::new(0.0, -50.0));
    assert_eq!(down.map(|(c, _)| c.line), Some(3));
    let up = line_crossing_same(&s, Kind::Floor, Vec2::new(0.0, -50.0), Vec2::new(0.0, 50.0));
    assert!(up.is_none());
}

/// `func_ovl2_800F8FFC`, the test the CPU's
/// `over_stage` uses: above a floor within its X span, not past its ends
/// and not below it.
#[test]
fn over_floor_needs_the_point_above_a_floor_within_its_span() {
    let surfaces = [surface(Kind::Floor, 0, (-100, 0), (100, 0), 0)];
    let at = |x: f32, y: f32| over_floor(surfaces.iter().copied(), Vec3::new(x, y, 0.0));
    assert!(at(0.0, 30.0));
    assert!(!at(150.0, 30.0));
    assert!(!at(0.0, -30.0));
}

/// `ftCaptainSpecialHiProcMap` (`ftcaptainspecialhi.c:107-116`): flag 2
/// (15, `:135`) counts down only on falling map frames, after the pass. A
/// rising dive keeps it; the falling frame that takes it from 1 to 0 still
/// projects onto the floor without landing, and the next one lands.
#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn falcon_dive_counts_flag2_on_falling_map_frames_only() {
    let floor = surface(Kind::Floor, 3, (-1000, 0), (1000, 0), 0);
    let mut f = fighter(
        FighterKind::Captain,
        AnyStatus::Captain(CaptainStatus::SpecialAirHi),
        Vec3::ZERO,
    );
    f.situation = Situation::Air;
    f.pos = Vec3::new(0.0, 1000.0, 0.0);
    assert_eq!(f.captain.dive_cliff_wait, 15);
    f.captain.dive_vel = Vec3::new(0.0, 5.0, 0.0);
    for _ in 0..10 {
        f.tick_physics_map(&|| [floor]);
        assert!(f.physics.vel_air.y > 0.0);
    }
    assert_eq!(f.captain.dive_cliff_wait, 15);

    f.captain.dive_vel.y = -5.0;
    for n in 1..=14 {
        f.tick_physics_map(&|| [floor]);
        assert!(f.physics.vel_air.y < 0.0);
        assert_eq!(f.captain.dive_cliff_wait, 15 - n);
    }
    f.pos.y = 3.0;
    f.tick_physics_map(&|| [floor]);
    assert_eq!(f.captain.dive_cliff_wait, 0);
    assert_eq!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialAirHi)
    );
    assert_eq!(f.situation, Situation::Air);

    f.pos.y = 3.0;
    f.tick_physics_map(&|| [floor]);
    assert_eq!(f.situation, Situation::Ground);
    assert_ne!(
        f.status.status,
        AnyStatus::Captain(CaptainStatus::SpecialAirHi)
    );
}

/// `mpCommonRunFighterAllCollisions` (mpcommon.c:205-215): a ground substep
/// that sweeps onto a new floor line sets `is_coll_end = FALSE`, so the
/// remaining substeps of a >250-unit move run on the new line.
#[test]
fn a_ground_move_onto_a_new_floor_line_runs_the_remaining_substeps() {
    let flat = surface(Kind::Floor, 1, (-1000, 0), (1000, 0), 0);
    // Slope 1/4, crossing y = 0 at x = 100.
    let ramp = surface(Kind::Floor, 2, (-100, -50), (2000, 475), 0);
    // 900 units: four substeps of 225; the second lands on the ramp at 150.
    let (m, c) = move_ground(
        &BODY,
        Vec3::new(-300.0, 0.0, 0.0),
        Vec3::new(600.0, 0.0, 0.0),
        1,
        false,
        || [flat, ramp],
    );
    assert_eq!(m.floor.map(|f| f.line), Some(2));
    assert!(c.floor);
    assert!((m.pos.x - 600.0).abs() < 1e-3, "{:?}", m.pos);
    assert!((m.pos.y - 125.0).abs() < 1e-3, "{:?}", m.pos);
}

/// The same landing runs `mpProcessRunFloorEdgeAdjust` (mpcommon.c:209): a
/// wall inside the body's width on the new line, out of reach of the
/// substep's own wall probes, pushes the fighter back along the new floor.
#[test]
fn a_ground_move_onto_a_new_floor_line_runs_the_floor_edge_adjust() {
    let flat = surface(Kind::Floor, 1, (-1000, 0), (1000, 0), 0);
    let ramp = surface(Kind::Floor, 2, (-100, -50), (2000, 475), 0);
    let wall = surface(Kind::LeftWall, 3, (159, 21), (159, 40), 0);
    let (m, c) = move_ground(
        &BODY,
        Vec3::new(-75.0, 0.0, 0.0),
        Vec3::new(150.0, 0.0, 0.0),
        1,
        false,
        || [flat, ramp, wall],
    );
    assert_eq!(m.floor.map(|f| f.line), Some(2));
    assert!(c.floor);
    assert!(c.left_wall.is_none());
    // Without the adjust the landing stands at (150, 12.5).
    assert!((m.pos.x - 149.0).abs() < 1e-3, "{:?}", m.pos);
    assert!((m.pos.y - 12.25).abs() < 1e-3, "{:?}", m.pos);
}
