# Known Issues and Open Engineering Debt

Baseline: `v0.1.0-prealpha` (`main` at `1e58857` + `VehicleCatalog`, Project Zomboid Build `42.23.0 bda9fe80f6`, `WorldVersion 253`, `100 / 306` top-level opcodes + `2` RakVoice frames + nested `0x0099..=0x009E`, `26` typed timed actions, `420` offline tests + `19` local `#[ignore]` checks).

See also: [Build 42.23.0 Protocol Reference (306 opcodes)](protocol/README.md) · [Status log](STATUS.md) · [Roadmap](ROADMAP.md).

Status tags: `[LIVE-VERIFIED]`, `[E2E-VERIFIED]`, `[UNIT-VERIFIED]`, `[OPEN]`, and `[PENDING]`.

## P0 — Security and public-release blockers

Do not expose `barricade-server` to the public internet until every item below is closed.

| Area | Current behavior on `main` | Impact |
| --- | --- | --- |
| Steamworks authentication | Loopback `-nosteam` mode only; no `SteamGameServer` ticket verification. | Any client can claim any identity; hard blocker for any public release. |
| Account passwords | `LoginRequest` (`0x0001`) checks build version and active case-insensitive username collision only; passwords are ignored and no account store exists. | Disconnected profiles have no authenticated owner; another player can reclaim a saved username. |
| Lua checksum (`0x0000`) | `ConnectionDetails` sends `DoLuaChecksum = "false"`; `0x0000 Checksum` is unimplemented. | Modified client Lua scripts pass unchecked. |
| RBAC and admin packets | `PlayerRolePacket` (`0x0130`) sends a hardcoded non-admin role; admin and moderation opcodes (`0x00E3`..`0x00F1`, kicks, bans, whitelists) are absent. | No server administration, role capabilities, or moderation enforcement. |
| Movement and action authority | `0x000D` / `0x000E` accept finite coordinates without collision or speed bounds; visual/climb relays (`0x0010`..`0x0013`, `0x0057`) lack full line-of-sight and obstruction checks. | Clients can teleport or clip through walls. |

## P1 — Open protocol, format, and live-verification items

Closed since `v0.1.0-prealpha`:
- `[LIVE-VERIFIED]` clothed living zombies (`Generic01..05`), stomp kills, and visible corpses (`112d0f7`); non-one-shot per-body-part zombie bites, scratches, lacerations, and bleeding (`0x00A9` + `0x012A`, `f0dfea1`); player and zombie window breaking (`0x0059`/`0x009A`/`0x0089`, `07bbe0e`).
- `[E2E-VERIFIED]` / `[UNIT-VERIFIED]` (awaiting live GUI sign-off): `#3` `0x0004` returning-player resume + v5 persistence + TZ-20 join fixes, `#5` multi-channel delivery (`0..14`) + 16-channel RakNet stress (`b99e945`), `#6` windowed `0x002B` with `PartDataACK`, `#7` batch `0x0078` + nested containers/remapping, `#10` (PR `#16` by `@SuNeK9`) structural `barricade-proxy` audit parser, `269 / 269` data-driven `SandboxOptions` + 5 vanilla Build `42.23.0` presets (`f0dfea1`), vanilla `ISEatFoodAction` durations, Wave 1 (`70c9218`: corpse `Fall` pose fix, hotbar Back/Belt attach, first aid/bleeding treatment, zombie door destruction), Wave 2 (`78fb93f`: curtains/sheets/ropes, barricades, tree chopping, reading, pills, water, rest, full starter + worn clothing & backpacks `0x08`), and `barricade-formats` Build `42.23.0` catalogs (`OutfitCatalog` `409` outfits / `1,495` GUIDs, `CraftRecipeCatalog` `965` recipes, `VehicleCatalog` `241` vehicles).

| Component / Item | Open state on `main` | Reference |
| --- | --- | --- |
| Dead zombie corpse clothing (`#14`) | `[OPEN]` Corpse death-pose shift is fixed headless (`70c9218`, `[E2E-VERIFIED]`) and `barricade_formats::OutfitCatalog` (`4e0c2e9`, `[UNIT-VERIFIED]`) parses all `409` vanilla outfits (`1,495` GUIDs), but wiring resolved per-zombie worn items into `DeadZombiePacket` on kill remains open. | [docs/STATUS.md](STATUS.md), `crates/barricade-formats/src/outfits.rs`, [#14](https://github.com/xhthc/Barricade/issues/14) |
| Wave 1 & Wave 2 live GUI confirmation (`#14`) | `[E2E-VERIFIED]` / `[UNIT-VERIFIED]` Wave 1 (`70c9218`: corpse death pose, hotbar Back/Belt attach, first aid `ISApplyBandage`/`ISDisinfect`/`ISRemoveGlass`/`ISStitch`, zombie door destruction) and Wave 2 (`78fb93f`: curtains/sheets/ropes, barricades, native tree chopping, reading, pills, water, rest, full clothing & backpacks) are headless-verified and await live GUI sign-off. Fluid-bottle disinfection (`FluidContainer`), unknown water mixtures, doors with attached sheets during lethal thumps, and arbitrary `IsoThumpable` destruction remain open. | [docs/STATUS.md](STATUS.md), [#14](https://github.com/xhthc/Barricade/issues/14) |
| Earlier M2/M3 live GUI confirmation | Seasonal `IsoTree` trunks and canopies, expanded Muldraugh highway streaming past `x=10640`, clothed living zombies, stomp kills, visible corpses, per-part bites/bleeding, player/zombie window breaking, and `0x0016 PlayerDeath` are `[LIVE-VERIFIED]`. Remaining items still `[E2E-VERIFIED]` / `[UNIT-VERIFIED]` awaiting live check: stove Settings dial (`0x00C6`), passive hunger + Well Fed + vanilla eat durations (`4.6–13.9 s`), `269/269` sandbox preset switching, `#3` returning-player reconnect, `#5`/`#6`/`#7`, corpse looting, `0x09` 3D ground items, and PowerShell 5.1 ANSI log output. | [docs/STATUS.md](STATUS.md) |
| Road shadow seam (`#9`) | `[OPEN]` Hard black `x=10640` road cutoff wall is fixed live on `093585d`. Commit `6fe6d07` fixed `find_wall_overlay_parent` (garage doors, windows, first-wall priority) and `f_bushes_1_` erosion triggers, achieving `0` static `.lotpack` overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares); the remaining `157` diffs across `20` road chunks (`1,280` squares, `0` floor/roof mismatches) are purely runtime erosion/overlays. `#9` stays open pending visual confirmation in a live GUI pass. | `crates/barricade-formats/src/chunk/synth.rs`, [docs/STATUS.md](STATUS.md), [#9](https://github.com/xhthc/Barricade/issues/9) |
| `world.barricadedb` v5 `CMB1` / `WV21` compatibility | `[OPEN]` Snapshots written with the optional `CMB1` combat block (`6ee1249`) or `WV21` house/survival tail (`78fb93f`) cannot be read by older pre-TZ-19 builds. Use a separate `--save-dir` or back up saves before testing `--zombies` or Wave 2. | `crates/barricade-server/src/world/snapshot.rs`, `crates/barricade-server/src/world/house_snapshot.rs` |
| v253 `server-ref` chunk verifier | `222 / 1,344` real `server-ref` chunks fail strict `verify_iso_chunk_42_23` (rare object prefixes/trailers beyond blood splats, generators, and erosion). | `crates/barricade-formats/src/chunk/verify.rs`, `tests/muldraugh_smoke.rs` |
| Build 42 entities and `Base.Animal` | `Base.Animal` (`>= 259 B` payload) is excluded from loot and rejected on wire; Build 42 `0x012D GameEntity`, `0x012E SyncEntityResource`, `FluidContainer`, and `Durability` components are unimplemented. | `crates/barricade-formats/src/item_schema.rs`, `crates/barricade-protocol/src/packets/item_codec.rs` |

## P2 — Architecture and 100-player scale hotspots (`#13`)

Static baseline captured with `korsai 0.24.0` (`.korsai-baseline.json`, `385` stored entries / `376` active findings, `0` new) and `deslop-please` (`.deslop-please.allow`, `44` stored entries / `43` active, `0` new). All 5 `blocking-in-async` sites, all crate `module-cycle`s (`b99e945`), `log-and-swallow`, `inert-config-field`, `protocol_handler.rs`, `crates/barricade-formats/src/chunk.rs` (`6fe6d07` split into `chunk/`), and all `panic-reachable-from-pub` hotspots in `barricade-formats` (`0` remaining) are closed.

| Area / Rule | Location | Why it matters |
| --- | --- | --- |
| Co-located `O(N^2)` fan-out & serialized forwarder (`#13`) | `crates/barricade-server/src/transport.rs` (`mpsc::channel(4096)`), `handler/player_sync.rs` | `2 / 32 / 100`-player headless `--release` load is `[MEASURED]` (`59.19 / 60.73 / 63.96 MiB` private RAM, `0` errors), but 100 co-located bots hit `110.61%` of 1 core from `O(N^2)` movement relays (~79,200 S->C frames/s) and share one outbound forwarder task. |
| Extended load benchmarks (`#13`) `[PENDING]` | [docs/BENCHMARKS.md](BENCHMARKS.md) | 32-player 1-hour soak, 100-player `--zombies` + simulated WAN loss, and active-player vanilla Java comparisons remain `[PENDING]`. |
| `panic-reachable-from-pub` (`korsai`: 5) | `barricade-protocol` (`codec.rs`, `items.rs`, `player_sync.rs`) | Down from `22` -> `12` -> `5` (`0` remaining in `barricade-formats` after `6fe6d07`); remaining indexing/slice helpers live in `barricade-protocol`. |
| `silent-error` (1) & baseline pruning (`#12`) | `barricade-formats/src/item_schema.rs` (`parse_i32_prop`), `.korsai-baseline.json`, `.deslop-please.allow` | `0` active crate module cycles remain after `b99e945`; one silent parse fallback and baseline pruning (`9` cleared `korsai` entries + `1` cleared `deslop-please` `long-file` entry for `chunk.rs`) remain. |
| `field-leak` (11), `long-file` (1), `wide-directory` (1) | `barricade-raknet/src/server.rs`, `barricade-server/tests/udp_e2e.rs`, `crates/barricade-server/src/` | Remaining active structural debt tracked by `deslop-please` (`chunk.rs` `long-file` cleared in `6fe6d07`; `crates/barricade-formats/src/` stays within the 15-entry limit). |

## P3 — Remaining M3 depth and M4-M5 subsystems

| Milestone | Subsystem | Current state |
| --- | --- | --- |
| **M3** | Infection progression, armor, reloading, and skill XP | Clothed living zombies, stomp kills, visible corpses (`112d0f7`), per-part bites/scratches/lacerations/bleeding (`0x00A9` + `0x012A`, `f0dfea1`), window breaking (`07bbe0e`), and `0x0016 PlayerDeath` are `[LIVE-VERIFIED]`; Wave 1 first aid/hotbar/door destruction (`70c9218`) and Wave 2 house survival (`78fb93f`) are `[E2E-VERIFIED]`. Dead corpse clothing sync, infection progression, clothing protection/armor, firearm reloading, skill XP, and endurance remain open. |
| **M3** | Zombie migration and living-population persistence | Deterministic outdoor spawning (`[LIVE-VERIFIED]` on `093585d`), ownership handoff, and corpse persistence (`[E2E-VERIFIED]`) are in place; cell migration, horde meta-simulation, and saving living zombies across restarts remain open. |
| **M4** | Vehicles | `barricade_formats::VehicleCatalog` parses all `241` vanilla Build `42.23.0` vehicles (`[UNIT-VERIFIED]`) and stationary part storage (`0x06`/`0x05`) is wired in inventory tests; live vehicle spawning, physics authority, seats, fuel, driving, towing, keys, and collision damage are unimplemented. |
| **M4** | Construction and utilities | Window/door barricades (`4` planks), curtains/sheets/ropes, and native tree felling are `[E2E-VERIFIED]` (`78fb93f`); carpentry/metalworking builds, generators, electricity/water shutoff, and stove cooking heat simulation remain open. |
| **M4** | Crafting, farming, animals, and fluids | `barricade_formats::CraftRecipeCatalog` parses all `965` Build `42.23.0` `craftRecipe` definitions (`4e0c2e9`, `[UNIT-VERIFIED]`); server-side `ISHandcraftAction` execution, `0x012D`/`0x012E` workstations, farming/foraging/trapping, livestock, and `FluidContainer` mixing remain open. |
| **M5** | Factions, safehouses, trading, and admin | No Steam auth, password store, factions, safehouse claims, player-to-player trading, RCON, or moderation tools. |
| **M5** | Modding and `mlua` plugins | No Workshop Lua mod loading, `0x0000` checksum verification, or sandboxed `mlua` server plugin API. |
