# Changelog

All notable changes in Barricade are tracked here against `main` commits. Target game build: **Project Zomboid Build 42.23.0** (`bda9fe80f6`, `WorldVersion 253`).

## Unreleased (`main`)

### TZ-27B: Build `42.23.0` `VehicleCatalog` parser, `1e58857` docs sync, and Issue `#9` update
- Added `barricade_formats::VehicleCatalog` (`crates/barricade-formats/src/vehicles.rs`) with ordered script parsing, `template` / `template!` / sub-part / sub-passenger inheritance, wildcard `part *` resolution, and vanilla `TruckBed`/`GasTank` capacities; parses all `241` Build `42.23.0` vanilla vehicles cleanly (`3` synthetic unit tests + `1` local `PZ_GAME_DIR` smoke test, `0` new `korsai` or `deslop-please` findings, `crates/barricade-formats/src/` kept at `15` entries).
- Synced `README.md`, `README_RU.md`, `CHANGELOG.md`, `docs/KNOWN_ISSUES.md`, `docs/ROADMAP.md`, and `docs/ARCHITECTURE.md` with `1e58857` (`100 / 306` top-level opcodes + `2` RakVoice, `26` typed timed actions, `420` offline unit/E2E tests + `19` local `#[ignore]` checks, Wave 1 & Wave 2 tagged `[E2E-VERIFIED]` / `[UNIT-VERIFIED]`, `OutfitCatalog`, `CraftRecipeCatalog`, `VehicleCatalog`, `chunk/` split, and `#9` static overlay parity) and posted a progress update on Issue `#9`.

### TZ-26B / B2 (`4e0c2e9`, `6fe6d07`, merged in `1e58857`): `OutfitCatalog`, `CraftRecipeCatalog`, `chunk/` split (`#12`), and road overlay fix (`#9`)
- Added `barricade_formats::OutfitCatalog` (`409` vanilla outfits: `170` female + `239` male, `1,495` matched clothing GUIDs), `CraftRecipeCatalog` (`965` Build `42.23.0` `craftRecipe` definitions), and Wave 3/4 defense/medical/literature/firearm fields in `ItemTypedStats` (`4e0c2e9`).
- Split monolithic `crates/barricade-formats/src/chunk.rs` into `chunk/{mod,loader,synth,verify,tests}.rs` (`#12`), cleared all remaining `panic-reachable-from-pub` hotspots in `barricade-formats` (`0` left in `barricade-formats`), and refined `find_wall_overlay_parent` (garage doors, windows, first-wall priority) plus `f_bushes_1_` erosion triggers (`6fe6d07`), reaching `0` static `.lotpack` overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares, `#9`).

### TZ-26A / Wave 2 (`78fb93f`): House survival loop, clothing/backpacks, and `100 / 306` opcodes
- Expanded `PacketRegistry` to `100 / 306` top-level opcodes + `2` RakVoice frames and `NetTimedAction` to `26` typed actions (`[E2E-VERIFIED]` / `[UNIT-VERIFIED]`, headless — awaiting live GUI sign-off): door sheets, class-8 window curtains, two-storey sheet ropes, 4-plank barricades, native Muldraugh class-28 tree felling (`ISChopTreeAction`), timed reading, painkillers, bottle/sink water, resting, full starter + worn clothing sync, persistent backpack (`0x08`) transfers, and optional `WV21` v5 persistence tail.

### TZ-25A / Wave 1 (`70c9218`): Corpse pose fix, hotbar attach, first aid, and zombie door destruction
- Fixed dead zombie corpse coordinates to use the final validated `Fall` pose (`[E2E-VERIFIED]`), added hotbar Back/Belt attach (`ISAttachItemHotbar` + `0x0019`), added first-aid treatment (`ISApplyBandage`, `ISDisinfect`, `ISRemoveGlass`, `ISStitch`), and wired zombie door thump damage and removal (`0x00A3` / `0x0038` / `0x0084`, `[E2E-VERIFIED]` / `[UNIT-VERIFIED]`, headless — awaiting live GUI sign-off; dead corpse clothing sync remains `[OPEN]`).

### TZ-25B (`44c672f`, merged in `eabf76c`): Public showcase docs sync and `-SandboxPreset` dev launcher flag
- Synced `README.md`, `README_RU.md`, `docs/KNOWN_ISSUES.md`, `docs/ROADMAP.md`, and `CHANGELOG.md` with `07bbe0e` (`93 / 306` top-level opcodes, `352` offline unit/E2E tests + `11` local `#[ignore]` checks, `0` remaining crate module cycles, and measured `2 / 32 / 100`-player `--release` benchmarks).
- Promoted live-verified `112d0f7` / `f0dfea1` / `07bbe0e` playtest milestones (clothed living zombies `Generic01..05`, stomp kills, visible corpses, non-one-shot per-body-part bites/scratches/lacerations/bleeding, and player/zombie window breaking) and documented three fresh live gaps (dead corpses strip naked and shift slightly on kill, hotbar Back/Belt attach not wired yet, first-aid bandaging/bleeding treatment and zombie door destruction in progress).
- Added optional `-SandboxPreset <String>` parameter to `tools/dev/play-barricade.ps1` and `tools/dev/start-barricade.ps1` (defaulting to server `Apocalypse` and passing `--sandbox-preset <name>`), documented in `tools/dev/README.md`.

### TZ-24 (`b99e945`, merged in `07bbe0e`): Zero crate module cycles, 2/32/100-player `--release` bench, 16-channel RakNet stress, and `-Zombies` launcher
- Broke the last crate-internal module cycle (`barricade-proxy` `audit <-> inspect` via `decode.rs`), bringing active module cycles across all 6 workspace crates to `0`.
- Added the headless `barricade-proxy bench` load driver and recorded `--release` multi-player benchmarks in [docs/BENCHMARKS.md](docs/BENCHMARKS.md): `2` players (`59.19 MiB` private, `3.02 / 3.19 ms` join, `0.81%` CPU), `32` players (`60.73 MiB` private, `29.62 / 34.44 ms` join, `14.63%` CPU), and `100` players (`63.96 MiB` private / `~50 KiB/player`, `110.25 / 155.70 ms` join, `16,900/16,900` chunks, `84,943` S->C pkt/s, `110.61%` of 1 core due to co-located `O(N^2)` movement fan-out, `0` disconnects/errors).
- Added 16-channel mixed-reliability loopback stress coverage in `barricade-raknet` and a `-Zombies` switch to `tools/dev/play-barricade.ps1` and `tools/dev/start-barricade.ps1`.

### TZ-23 (`f0dfea1`): All `269 / 269` Build `42.23.0` `SandboxOptions`, 5 vanilla presets, and per-part zombie wounds
- Implemented data-driven parsing of all `269 / 269` Build `42.23.0` `SandboxOptions` (matching M1 `SAND` key order) and all 5 stock presets (`Apocalypse`, `Extinction`, `Outbreak`, `Rising`, `SixMonthsLater`) with `--sandbox-preset`, `SandboxVars.lua`, `sandbox.toml`, and `[sandbox]` overrides (`[UNIT-VERIFIED]` / `[E2E-VERIFIED]`).
- Registered `0x00A9 PlayerHealth` and `0x012A BodyPartSync` (`93 / 306` top-level opcodes) and replaced uniform 17-part damage with single-part wound rolls (bites, scratches, lacerations, bleeding) and a `1,100 ms` per-zombie cooldown, fixing single-bite player one-shots (`[LIVE-VERIFIED]` on `07bbe0e`).

### TZ-21 (`112d0f7`): Clothed living zombies (`Generic01..05`), stomp kills, and visible corpses
- Assigned valid `PersistentOutfits` IDs (`Generic01..05`) to living outdoor zombies and fixed hit/death sync so zombies no longer vanish on melee hit (`[LIVE-VERIFIED]`: clothed zombies, stomp kills, and visible corpses on the ground).

### TZ-22 (`e9cc6bc`): Live M3 screenshots, verification checkpoint log, and status sync
- Added 3 cropped, metadata-stripped live Build `42.23.0` playtest screenshots (`assets/screenshots/04-muldraugh-trees-zombies.png`, `05-highway-streaming-zombies.png`, `06-first-kill-death-screen.png`) and [assets/screenshots/README.md](assets/screenshots/README.md), wired into `README.md` and `README_RU.md`.
- Added a permanent reverse-chronological `## Checkpoint & Playtest Log` table and verification-promotion rule to [docs/STATUS.md](docs/STATUS.md), and mirrored the 1-line verification rule in [CONTRIBUTING.md](CONTRIBUTING.md).
- Recorded the `093585d` live `--zombies` playtest across `README.md`, `README_RU.md`, `docs/STATUS.md`, `docs/KNOWN_ISSUES.md`, and `docs/ROADMAP.md`: promoted seasonal trees and bushes, expanded Muldraugh highway streaming past `x=10640`, outdoor zombie spawns, first zombie kill, and `0x0016 PlayerDeath` to `[LIVE-VERIFIED]`, kept unconfirmed items (`0x00C6` stove dial, `0x009A` axe-vs-window, vanilla eat durations, `#3` reconnect) at `[E2E-VERIFIED]`, and logged two open live bugs for `TZ-21` (naked `PSTZ`/`outfit_id` zombies and vanish-on-hit `0x009C`/`0x0035`/`0x0032`).

### TZ-20 (`093585d`): Issue `#3` returning-player gaps, vanilla `ISEatFoodAction` duration, and documentation sync
- Emitted `0x0027 ServerMap` and `0x006E MetaData` unconditionally on `0x0006 PlayerConnect` so returning players who skip `0x0005 CreatePlayer` initialize their map grid and metadata (`[E2E-VERIFIED]`).
- Stopped emitting partial `0x0011 SyncClothing` on `0x0006 PlayerConnect` so returning players do not have starter clothing stripped on Build `42.23.0`.
- Accepted valid vanilla `chunk_grid_width` values `12..=20` in `PlayerConnectRequest`, `ServerMapPacket`, `RequestZipList`, `CancelZipList`, `ChunkObjectStateRequest`, and `barricade-server` chunk queues.
- Made `WorldState::profile`, `spawn_player`, and `0x0004 LoadPlayerProfile` account lookup ASCII case-insensitive to match `0x0001 Login`, and sent initial returning-player `0x00A8 PlayerStats` on `ReliableOrdered` channel `0` so it cannot race ahead of `0x0007 ConnectedPlayer`.
- Matched Build `42.23.0` `ISEatFoodAction:getDuration()` × `20 ms/tick` (`4,640 / 9,280 / 13,920 ms` food; `3,420 / 6,840 / 10,260 ms` drinks; `3,200 ms` `popcan`; `9,200 ms` 0-hunger items; explicit `EatTime > 0` override) (`[UNIT-VERIFIED]` `[E2E-VERIFIED]`).
- Synced `README.md`, `README_RU.md`, `docs/KNOWN_ISSUES.md`, `docs/ROADMAP.md`, `docs/ARCHITECTURE.md`, `docs/STATUS.md`, `CONTRIBUTING.md`, and `CHANGELOG.md` with `6ee1249` + `83e5355` (`91 / 306` opcodes, `335` offline tests + `9` local checks, `korsai` `404` / `deslop-please` `45`) and linked [docs/protocol/README.md](docs/protocol/README.md).

### TZ-DOCS-PROTO (`83e5355`, `38d194a`): Clean-room Build 42.23.0 protocol reference
- Published the sanitized 7-document clean-room wire reference under [docs/protocol/README.md](docs/protocol/README.md) covering all `306` Build `42.23.0` game opcodes, non-`0x86` RakNet/RakVoice frames, v253 chunks, player state, inventory codecs, zombies/combat, vehicles, utilities, farming, animals, and `GameEntity` components.

### TZ-19-ASTRA (`6ee1249`): Five live-playtest bug fixes, M3 zombies/combat/corpses, and `#5`/`#6`/`#7`
- **5 live-playtest bug fixes (`[UNIT-VERIFIED]` / `[E2E-VERIFIED]`):** wrote separate seasonal `IsoTree` trunk + foliage + species/erosion records; wired `0x00C6` `stove.setOvenParamsAndToggle` oven settings command; wired `0x0098`/`0x009A` axe-vs-window shatter + `0x0089` glass; implemented passive hunger metabolism + `healthFromFoodTimer` ("Well Fed") across all four moodle thresholds in `160 B` `0x00A8`; added moving chunk-grid streaming, `0x0027` recentering, per-peer chunk queues, `SameOnServer` CRC checks, and a 512-entry compressed terrain LRU cache.
- **Multi-channel delivery (`#5`), windowed `0x002B` (`#6`), and batch `0x0078` (`#7`) (`[E2E-VERIFIED]`):** routed outbound packets across Build `42.23.0` channels `0..14` and reliability modes (verified against 6,775 server packets in the stock M1 capture); added 200-part `0x002B` windows gated by `PartDataACK (type = 4)` up to `50 MiB`; expanded `0x0078` to atomic batches of up to 64 items across nested bags (`0x08`, 8 levels), corpses (`0x01`), and existing vehicle parts (`0x06`/`0x05`) with recursive `extra_data` dictionary remapping.
- **Opt-in M3 zombies, combat, and lootable corpses (`--zombies`, default off) (`[E2E-VERIFIED]`):** added deterministic outdoor placement from `.lotheader` `zombie_intensity` (`512` cap), hit/ammo/PvP/safety validation (`0x0098` + nested `0x0099..=0x009E`, `0x009F..=0x00A2`, `0x00AD`), and lootable corpses (`0x0083` / `0x0085`). Registered opcodes rose to `91 / 306` top-level + `2` RakVoice.
- **Persistence breaking note (`world.barricadedb` v5 `CMB1`):** extended v5 snapshots with an optional `CMB1` combat block (corpses, player health, weapon ammo, door damage) and new body/bag/vehicle item location tags. Extended saves cannot be read by older pre-TZ-19 builds; back up saves or use a separate `--save-dir` when testing.

### PR `#16` (`2e712f9`, `23af3c5`): Structural `0x007D`/`0x007E` audit parser (`#10`)
- Thanks to **@SuNeK9** for replacing the raw 4-byte window scan in `barricade-proxy/src/audit.rs` with bounded structural parsers for `0x007D` compressed item groups and `0x007E` removals, completing `ContainerId` wire lengths (`0x02`, `0x03`, `0x05`, `0x06`, `0x08`, `0x09`) and validating packets before mutating pending transfers.

### TZ-17A & TZ-17B (`e871b76`, `e49b537`, `f3e748e`): v5 persistence, `0x0004` resume, RakNet/verifier hardening, and handler split
- Split `protocol_handler.rs` into subsystem modules under `handler/`, moved server boot and snapshot I/O to the blocking thread pool, added `world.barricadedb` v5 persistence (appliances, windows, food fractions, character snapshots), implemented `0x0004 LoadPlayerProfile` character resume (`#3`), `0x0074`/`0x0066`/`0x0073`/`0x000E` handling, and M3 zombie ownership authority.
- Fixed `barricade-raknet` mixed-reliability channel ordering and exhausted-retry eviction, expanded `verify_iso_chunk_42_23` for v253 blood splats/generators/erosion, exported `.lotpack` `zombie_intensity`, and linked GitHub Discussions (`#15`).

## Pre-Alpha v0.1.0-prealpha (`c67f154`, 2026-12-30)

### Tooling, OSS launch, and Barricade rebrand (`6b98305`, `b6bc7d8`, `c67f154`)
- Completed the Barricade rebrand across crates, binaries, formats, scripts, and docs; added `CONTRIBUTING.md`, `SECURITY.md`, PR/issue templates, `deny.toml`, `docs/KNOWN_ISSUES.md`, and initial `korsai` / `deslop-please` baselines.

### TZ-SHIP-01: Pre-release polish, 5 surgical fixes, path sanitization, and live screenshots
- Replaced raw `.lotheader` `jumbo_tree_01_0` (`0x001C1800`) placeholders inside `IsoTree` (`class_id = 0x1C`) with deterministic Build `42.23.0` seasonal vanilla jumbo tree sprites.
- Handled inbound `C->S 0x00C5 SyncIsoObject` for `IsoStove` (`16`, clamping `maxTemperature` to `0.0..=500.0` and `secondsTimer >= 0`), `IsoLightSwitch` (`29`), and `IsoWindow` (`26`) with reach validation, `WorldState` updates, and chunk subscriber rebroadcasts.
- Registered `0x0059 SmashWindow` (`13 B`, `NetObject + action`) and `0x0089 AddBrokenGlass` (`9 B`, `Tile`) in `barricade-protocol` (`66 / 306` opcodes at the time), wired authoritative window `destroyed` / `glass_removed` transitions and broadcasts in `barricade-server`.
- Wired `healthFromFoodTimer` into `PlayerStatsPacket` (`0x00A8`, exact `160 B`) and `ISEatFoodAction`.
- Disabled ANSI color escapes by default on legacy Windows PowerShell 5.1 consoles in `barricade-server/src/main.rs` (`WT_SESSION` / VT env / `NO_COLOR` / TTY detection).
- Removed all hardcoded local drive paths from local smoke tests and all 7 `tools/dev/*.ps1` scripts, updated public GitHub links to `xhthc/Barricade`, and attached 3 cropped live multiplayer PNG screenshots to `README.md` and `README_RU.md`.

### TZ-14B (`c884cab`): Appliances, timed actions, chat, multi-part doors, and ground items
- Blocked generic `other` loot fallback on 15 specialized appliance and storage container types and applied authentic `ItemPickerJava` roll modifiers (`VANILLA_LOOT_MODIFIER = 0.6`). Stoves spawn empty and fridges/freezers spawn food only.
- Serialized interactive `IsoStove` (`class_id = 16`), `IsoLightSwitch` (`class_id = 29`), and multi-part `DoubleDoor` / `GarageDoor` segment indices (`+2/+4/+8` open offsets). `verify_iso_chunk_42_23` passed `169 / 169` Muldraugh chunks and `1,122` real `server-ref` chunks at 100% sprite match.
- Replaced instant `0x0078` transfers with a tick-driven timed queue and mid-timer `reserved_items` lock.
- Added a `0x007A` / `0x0079` timed action scheduler covering `ISOpenCloseDoor` (single, 4-part double, N-part garage), `ISOpenCloseWindow`, `ISToggleStoveAction`, `ISToggleLightAction`, `ISEquipWeaponAction`, `ISUnequipAction`, `ISWearClothing`, and `ISEatFoodAction`.
- Fixed `0x00C5 SyncIsoObject` door offsets (`19`, `20`, `25..27`), added `hasParts` garage lists (`65 B` / `77 B`), and added typed `Stove`, `Window`, and `LightSwitch` sync payloads.
- Added `0x0010`..`0x0013` and `0x0057` climb/vault relays, `0x0080` / `0x0088` / `0x00A8` item and player stats sync, live chat (`0x0110` / `0x0111` / `0x0112` / `0x0116` + `0x010E` / `0x010F` PM lifecycle), and 3D ground WorldItems (`0x0081` / `0x0084` + `ContainerId` `0x01` / `0x02` / `0x09`).

### TZ-14A (`8077a59`): Item codec audit hotfixes, lifecycle packets, `world.barricadedb` v4, exact room loot
- Resolved all TZ-SPEC-02 P0/P1 `InventoryItem` wire codec defects across Build `42.23.0` (`ItemVisual` omit/RGB-tint fix removing the 114-item `AllowRandomTint` NPE, `Map` header order, `KeyRing` 0 B tail, `Base.Animal` exclusion and typed `Err` guard, `i8::MAX` condition clamp, and subclass fields).
- Matched stock Java `HashMap` bucket order in `ItemCatalog::stock_42_23_order` (`Base.Axe = 4360`, `Base.Bandage = 2689`) and persisted `WorldDictionary` with tombstones in `world.barricadedb` v4 (backward-compatible with v1/v2/v3).
- Added `0x0069 PlayerTimeout`, `0x006C ServerQuit`, `0x010F PlayerLeaveChat`, FIFO `OnlineId` recycling with `session_generation` fencing, and a 2-second idle `0x000D` heartbeat.
- Fixed `spawn.rs::player_trailer` 3-byte shift, emitted `MuscleStrainFactor = "1.0"`, and switched loot lookup to exact per-square `room_name_for_square`.

### TZ-13 (`6287121`): Universal item codec and persistent Muldraugh loot
- Implemented `WireItemClass` and `encode_inventory_item` across all 16 Build `42.23.0` item classes with 1:1 `WorldDictionary` short-ID parity (`0x002B/0` <-> `0x007D`).
- Wired deterministic room-based Muldraugh loot spawning and persisted `world_seed` + `seeded_loot_chunks` in `world.barricadedb` v3.

### TZ-12 / TZ-12B (`0502f7f`): `play-barricade.ps1` launcher, 5,093-item schema, Lua loot tables
- Added isolated Windows sandbox launcher `tools/dev/play-barricade.ps1` and proxy Milestone 1 auditor.
- Parsed all `5,093` Build `42.23.0` item scripts (`ItemCatalog`), `1,420` procedural loot tables, `1,715` room mappings (`LootTables`), and `.lotheader` room geometry.

### TZ-11 (`30f30bd`): Native Muldraugh integration and two-client live sign-off
- Connected two unmodified Build `42.23.0` clients directly to `barricade-server` in native Muldraugh with clothed spawn, mutual movement, shared door state, item transfers, and restart persistence (`38.78 MiB` private / `42.80 MiB` working set in debug build).

### TZ-09 / TZ-09B & TZ-10 (`4976746`, `1efe4ff`): Native v253 chunk engine and flat-terrain multiplayer
- Added `.tiles` loader (`516` tilesets, `60,779` sprites), `WorldVersion 253` `IsoChunk` synthesizer and verifier, RakNet burst hardening, 13x13 chunk streaming, clothed spawn, movement relay, single doors, and anti-dupe item transfers.

### TZ-07 & TZ-08 (`2b2bc35`, `06a8f24`): Build 42.23.0 protocol spec and Phase 1 login
- Fixed 33-byte `UnconnectedPong`, documented Build `42.23.0` wire protocol (`docs/PROTOCOL.md`), and implemented RakVoice negotiation, Login, SpawnRegion, RequestData, queue admission, radio, fishing, and clock sync.

### TZ-01 through TZ-06 (`cd1e439`..`d14f25a`): v2 workspace bootstrap
- Replaced the Build `42.22.2` prototype with the 6-crate Build `42.23.0` workspace (`barricade-core`, `barricade-raknet`, `barricade-protocol`, `barricade-formats`, `barricade-proxy`, `barricade-server`), bounded wire codec, packet registry, RakNet 4 UDP transport, capture proxy, isolated clean sandbox scripts, authoritative doors/items, and atomic `world.barricadedb` snapshots.

## Archived Prototype (2026-12-13)

### `archive/b42.22-proto` (`9304ff5`, tag `legacy-42.22-proto`)
- Initial single-player Rust prototype targeting Project Zomboid Build `42.22.2` (`pz-*` crates). Archived when Build `42.23.0` changed wire framing and world serialization to `WorldVersion 253`.
