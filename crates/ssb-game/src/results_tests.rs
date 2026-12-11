use super::*;
use crate::battle::Player;

fn battle(rule: Rule, scores: [(u16, u16, u8); 2]) -> Battle {
    let mut players = [Player::default(); 4];
    for (i, (score, falls, place)) in scores.into_iter().enumerate() {
        players[i] = Player {
            present: true,
            is_human: i == 0,
            team: i as u8,
            score,
            falls,
            place,
            ..Player::default()
        };
    }
    let mut b = Battle::new(rule, 3, 2, players);
    // `Battle::new` resets the scores; put the finished battle's back.
    for (i, (score, falls, place)) in scores.into_iter().enumerate() {
        b.players[i].score = score;
        b.players[i].falls = falls;
        b.players[i].place = place;
    }
    b
}

#[test]
fn a_time_battle_ranks_by_kos_less_falls() {
    let r = Results::new(&battle(Rule::Time, [(1, 3, 0), (3, 1, 0)]));
    assert_eq!(r.kind, Kind::TimeRoyal);
    assert_eq!(r.points[..2], [-2, 2]);
    assert_eq!(r.places[..2], [1, 0]);
    assert_eq!(r.winner, Some(1));
    assert_eq!(r.allow_exit_wait, 410);
}

#[test]
fn equal_points_share_first_place_outside_sudden_death() {
    let r = Results::new(&battle(Rule::Time, [(2, 1, 1), (2, 1, 0)]));
    assert_eq!(r.places[..2], [0, 0]);
    // The lower port wins a shared first.
    assert_eq!(r.winner, Some(0));
    // Sudden death breaks the tie by the battle's place.
    let mut b = battle(Rule::Time, [(2, 1, 1), (2, 1, 0)]);
    b.is_sudden_death = true;
    let r = Results::new(&b);
    assert_eq!(r.places[..2], [1, 0]);
    assert_eq!(r.winner, Some(1));
}

#[test]
fn a_stock_battle_takes_the_battle_places() {
    let r = Results::new(&battle(Rule::Stock, [(0, 3, 1), (2, 1, 0)]));
    assert_eq!(r.kind, Kind::StockRoyal);
    assert_eq!(r.places[..2], [1, 0]);
    assert_eq!(r.winner, Some(1));
    assert_eq!(r.allow_exit_wait, 370);
}

#[test]
fn a_reset_is_no_contest() {
    let mut b = battle(Rule::Time, [(1, 0, 0), (0, 1, 0)]);
    b.is_reset = true;
    let mut r = Results::new(&b);
    assert_eq!(r.kind, Kind::NoContest);
    assert_eq!(r.places, [0; 4]);
    assert_eq!(r.winner, None);
    // START leaves only from tick 200.
    for _ in 0..199 {
        assert!(!r.tick(true));
    }
    assert!(r.tick(true));
}

#[test]
#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
fn the_winner_is_announced_then_the_fanfare_then_the_results_bgm() {
    use crate::sound::{id, testing::*};
    let rec = Recorder::install();
    let kinds = [Some(FighterKind::Fox), Some(FighterKind::Kirby), None, None];
    let mut r = Results::start(&battle(Rule::Time, [(1, 3, 0), (3, 1, 0)]), kinds);
    assert_eq!(rec.take(), [Call::PlayFgm(id::nSYAudioVoicePublicWin)]);
    let mut at = alloc::vec::Vec::new();
    for _ in 0..300 {
        r.tick(false);
        for c in rec.take() {
            at.push((r.total_tics, c));
        }
    }
    // Kirby, on port 2, won: "This game's winner is... Kirby!", the crowd,
    // and Kirby's fanfare at 120. The fanfare still plays.
    assert_eq!(
        at,
        [
            (81, Call::PlayFgm(id::nSYAudioVoiceAnnounceWinnerIs)),
            (120, Call::PlayBgm(0, id::nSYAudioBGMWinKirby)),
            (210, Call::PlayFgm(id::nSYAudioVoiceAnnounceKirby)),
            (270, Call::PlayFgm(id::nSYAudioVoicePublicExcited)),
        ]
    );
    // The fanfare ends: the thread starts the results BGM, once.
    crate::sound::stop_bgm(0);
    rec.take();
    r.tick(false);
    assert_eq!(rec.take(), [Call::PlayBgm(0, id::nSYAudioBGMResults)]);
    r.tick(false);
    assert_eq!(rec.take(), []);
    // START leaves with the sounds and the music stopped.
    while !r.tick(true) {}
    assert_eq!(rec.take(), [Call::StopAllFgm, Call::StopBgmAll]);
    crate::sound::uninstall();
}

#[test]
fn no_contest_is_announced_without_any_music() {
    use crate::sound::{id, testing::*};
    let rec = Recorder::install();
    let mut b = battle(Rule::Time, [(1, 0, 0), (0, 1, 0)]);
    b.is_reset = true;
    let mut r = Results::start(&b, [Some(FighterKind::Mario); 4]);
    for _ in 0..300 {
        r.tick(false);
    }
    assert_eq!(
        rec.take(),
        [
            Call::PlayFgm(id::nSYAudioVoiceAnnounceNoContest),
            Call::PlayFgm(id::nSYAudioVoicePublicNoContest),
        ]
    );
    crate::sound::uninstall();
}

/// `mnVSResultsUpdateAutoHandicap` on `points`, with humans at the given
/// handicaps (`None`: a CPU at 9).
fn auto_handicap(points: [i32; 4], handicaps: [Option<u8>; 4]) -> [u8; 4] {
    use crate::players_vs::{BattleState, Handicap, PlayerKind};
    let mut r = Results::new(&battle(Rule::Time, [(0, 0, 0), (0, 0, 0)]));
    r.points = points;
    let mut state = BattleState {
        handicap: Handicap::Auto,
        ..BattleState::default()
    };
    for (p, h) in state.players.iter_mut().zip(handicaps) {
        p.pkind = if h.is_some() {
            PlayerKind::Man
        } else {
            PlayerKind::Com
        };
        p.handicap = h.unwrap_or(9);
    }
    update_auto_handicap(&r, &mut state);
    state.players.map(|p| p.handicap)
}

/// mnvsresults.c:2935-3156: the best human steps down, the worst up; CPUs
/// never count.
#[test]
fn auto_handicap_moves_the_best_and_worst_humans_toward_each_other() {
    let s = Some;
    assert_eq!(
        auto_handicap([5, 1, 3, 9], [s(5), s(5), s(5), None]),
        [4, 6, 5, 9]
    );
    // Equal points: the best is the higher handicap, the worst the lower.
    assert_eq!(
        auto_handicap([3, 3, 0, 0], [s(5), s(6), s(5), None]),
        [5, 5, 6, 9]
    );
    assert_eq!(
        auto_handicap([3, 0, 0, 0], [s(5), s(6), s(4), None]),
        [4, 6, 5, 9]
    );
    // Equal points and handicaps: the lower port.
    assert_eq!(
        auto_handicap([2, 2, 0, 0], [s(5), s(5), s(5), None]),
        [4, 5, 6, 9]
    );
}

/// mnvsresults.c:3108-3146: at a bound the other side moves by two, and
/// against both bounds the next best human takes the step.
#[test]
fn auto_handicap_respects_its_bounds() {
    let s = Some;
    assert_eq!(
        auto_handicap([3, 0, 0, 0], [s(1), s(5), None, None]),
        [1, 7, 9, 9]
    );
    assert_eq!(
        auto_handicap([3, 0, 0, 0], [s(5), s(9), None, None]),
        [3, 9, 9, 9]
    );
    assert_eq!(
        auto_handicap([3, 0, 0, 0], [s(1), s(9), None, None]),
        [1, 9, 9, 9]
    );
    // Best at 1, worst at 8: `mnVSResultsGetBestManExcept` returns a stray
    // index (RE-592), so only the worst steps up. The N64 measured 8 -> 9
    // with the best at 1 (P0 losing a 1-stock battle to P1).
    assert_eq!(
        auto_handicap([3, 0, 0, 0], [s(1), s(8), None, None]),
        [1, 9, 9, 9]
    );
    assert_eq!(
        auto_handicap([5, 3, 0, 1], [s(1), s(4), s(8), s(4)]),
        [1, 4, 9, 4]
    );
    // Best at 2, worst at 9: only the best steps down.
    assert_eq!(
        auto_handicap([5, 0, 5, 0], [s(2), s(9), s(2), None]),
        [1, 9, 2, 9]
    );
}

#[cfg_attr(ssb64_stub_tables, ignore = "needs the ROM-generated tables")]
#[test]
fn auto_handicap_needs_two_humans_a_contest_and_the_auto_setting() {
    use crate::players_vs::{BattleState, Handicap, PlayerKind};
    let s = Some;
    assert_eq!(
        auto_handicap([5, 0, 0, 0], [s(5), None, None, None]),
        [5, 9, 9, 9]
    );
    let mut r = Results::new(&battle(Rule::Time, [(0, 0, 0), (0, 0, 0)]));
    r.points = [5, 0, 0, 0];
    let mut state = BattleState::default();
    for p in &mut state.players[..2] {
        p.pkind = PlayerKind::Man;
        p.handicap = 5;
    }
    update_auto_handicap(&r, &mut state);
    assert_eq!(state.players[0].handicap, 5);
    state.handicap = Handicap::Auto;
    r.kind = Kind::NoContest;
    update_auto_handicap(&r, &mut state);
    assert_eq!(state.players[0].handicap, 5);
    r.kind = Kind::TimeRoyal;
    update_auto_handicap(&r, &mut state);
    assert_eq!(
        (state.players[0].handicap, state.players[1].handicap),
        (4, 6)
    );
}
