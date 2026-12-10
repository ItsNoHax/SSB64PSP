# Status

- Scope: current state only. Tasks: [`PLAN.md`](PLAN.md#remaining-work). History: git.

## Current figures

| Item | Value | Refs |
|---|---|---|
| Pack | v150 | `crates/ssb-rom/src/pack.rs` |
| Goldens | 286 of 286 goldens match by pixel hash | `tests/golden/hashes.tsv` |
| Toolchains | Host Rust 1.98.0; PSP crates pinned nightly | [D-026](docs/decisions/D-026.md) |
| PPSSPP | 60 FPS | RE-469–RE-471 |
| PSP-2000 opening (busy, ms0) | opening 1-39 7.58 ms (Room 12.80, Run 13.35, Yoster 11.69-11.73, Clash 10.98-11.00 at batch 82) | RE-578, RE-579, RE-585 |
| PSP-2000 `vs4@2400` | 14.84 ms busy, Zebes 10.52 (batch 197) | RE-519, RE-585 |
| PSP-2000 1P intro | 14.01 ms (timer build); 1P battle 12.68 ms; `vs4@2170` electric no-hit r18 15.78, shock r12 16.65 (batch 187) | RE-479, RE-585, RE-589 |
| PSP-2000 boot | `psp_main` to frame 1 about 417 ms | RE-582 |
| PSP-2000 free at `psp_main` | 51.4 MB under PSPLink | RE-574 |
| PSP-1000 (PSPLink) | pack build 8.28 min, identical; vs4 14.99 ms, opening 8.94, 1P battle 6.70; Polygon Team intro 28.01 ms; lowest free 1.96 MB | RE-590 |

## Current work

- Landed (batch 200): sleep/wake on PSP Slim: audio thread parks across a suspend (`power`), reopens its SRC channel, ME restarts; was damaged output (ME on) or an audio-thread fault (ME off). Owner: audio fine after wake (RE-591).
- Landed (batch 199): PSP-1000 run under PSPLink: on-PSP pack build, 38-scene scripted playthrough, ME audio up in every report; owner XMB install, audio and hand input good. Fix: frozen-model vertex overflow (`gu::vertex_overflow`): Polygon Team intro 35.28 to 28.01 ms on PSP-1000, all 30 models replay; goldens unchanged (RE-590).
- Landed (batch 198): 1P read-ahead: intro → battle, stage clear → next intro, Bonus Practice select → bonus battle. PSP-2000 battle loads 26-75 to 0.9-2.5 ms, next intro 31 to 0.7 ms (RE-501). PLAN MS8 pruned to owner-gated rows; clip_polygon lever rejected (RE-519).
- Landed (batch 197): clip path diet, bit-exact: branch-free corner encode, format resolved once per primitive. PSP-2000 busy vs4 14.90 to 14.84 ms, Zebes 10.70 to 10.52; Zebes clip walk 0.86 to 0.66 ms (RE-519).
- Landed (batch 194): all scene draws clip at the viewport (`FRUSTRATIO_1`); flat triangles crossing only x/y draw whole. PSP-2000 busy vs4 15.11 to 15.84 ms, Zebes 10.81 to 11.29, opening 9.60 to 9.46; 172 goldens rebaselined with hardware proof (RE-519).
- Measured (batch 157): Media Engine probe: ssb-engine DSP bit-exact on the ME at SC speed, SC slowdown < 2% (RE-479).
- Gaps in `PLAN.md`.

## Next

1. Owner hand checks: HOME mid-build, NoSpace screen, boot time from the XMB.
2. MS8: 1P intro recorded command replay (RE-590 item 8).

## Blockers

- Campaign past Race to the Finish: needs a person at the PSP.

## Verification

Baseline (audit batches A-D and audit-2 fixes merged, unvalidated by owner): batch 199 (hardware: RE-575, RE-585, RE-590); batch 200 audio-only: PSP builds, 5 goldens, smoke, Slim sleep/wake (RE-591); deepest game stack 127,752 B (golden 95,896 B) of 524288; peak golden memory 13,434,880 B.

| Check | Result |
|---|---|
| `cargo test --workspace` with `SSB64_ROM` | pass |
| `cargo test --workspace`, `SSB64_STUB_TABLES=1`, no ROM | pass |
| `cargo +1.98.0 clippy -D warnings`, `cargo fmt --all --check` | pass |
| Three PSP release builds (game, installer, viewer) | compile |
| Goldens | 286 of 286 after audit-2 fixes: none moved (earlier A-D: 5 rebaselined) |
| PPSSPP smoke: `tools/run-ppsspp.sh --crate psp-game --seconds 20` | exit 0, screenshot |
| Physical PSP | PSP-2000 and PSP-1000, 6.61 ARK, PSPLink v3.2.1; opening A/B RE-530, RE-532; `stack_poison` RE-531 |
| ROMs | `rom/Super Smash Bros. (USA).z64`, `refs/ssb-decomp-re/baserom.us.z64`; SHA-1 `e2929e10...` |
