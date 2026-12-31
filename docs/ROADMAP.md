# Barricade Roadmap (M0-M5)

[Build 42.23.0 Protocol Reference (306 opcodes)](protocol/README.md) · [Steam Auth Contract](STEAM_AUTH.md) · [Status log](STATUS.md) · [Known issues](KNOWN_ISSUES.md) · [Architecture](ARCHITECTURE.md)

Status tags used across this matrix:
- `[LIVE-VERIFIED]`: verified with unmodified Project Zomboid Build `42.23.0 bda9fe80f6` clients.
- `[E2E-VERIFIED]`: verified by headless localhost UDP integration tests (`cargo nextest run --workspace --locked`).
- `[UNIT-VERIFIED]`: verified by unit tests and offline format/codec checks.
- `[IN-PROGRESS]`: partially implemented with open items listed in [docs/KNOWN_ISSUES.md](KNOWN_ISSUES.md).
- `[PLANNED]`: not implemented yet.

## Milestone summary

| Milestone | Goal | Status |
| --- | --- | --- |
| **M0** | 6-crate Rust workspace, RakNet 4 UDP transport, capture proxy, Build `42.23.0` login handshake | `[LIVE-VERIFIED]` |
| **M1** | Native Muldraugh v253 chunk synthesis, 2-client movement, shared doors, anti-dupe transfers, `world.barricadedb` | `[LIVE-VERIFIED]` |
| **M2** | Universal 5,092-item codec, vanilla loot, appliances, timed actions, chat, ground items, `0x0004` resume (`#3`), v5 save, `269/269` `SandboxOptions` + 5 presets, channels (`#5`), windowed `0x002B` (`#6`), batch `0x0078` (`#7`) | `[LIVE-VERIFIED]` (core, trees, highway streaming, window breaking) / `[E2E-VERIFIED]` (`#3` resume, `#5`/`#6`/`#7`, `SandboxOptions`, stove dial, eat durations) |
| **M3** | Opt-in zombies, combat, and lootable corpses (`--zombies`), multi-part wounds/bleeding, Wave 1 first aid/hotbar/door destruction, Wave 2 house survival (curtains, barricades, trees, reading, pills, water, rest, backpacks), accounts/checksum/RBAC (`#2`), Steam auth (`#1`) | `[LIVE-VERIFIED]` (clothed zombies & corpses, corpse loot, stomp kills, Fire Axe on Back/hotbar `1`, bandaging & `Перевязано`, per-part bites/bleeding, `0x0016` death screen) / `[E2E-VERIFIED]` (accounts/PBKDF2/checksum/RBAC `#2`, 14-item armor, `0x00B4`, Wave 2) / `[IN-PROGRESS]` (50/50 corpses, watches, forest trail, moodles, Steam adapter `#1`) / `[PLANNED]` (infection progression, migration) |
| **M4** | Vehicles, carpentry/metalworking, crafting (`0x012D`), utilities, erosion, farming, animals, fluids | `[IN-PROGRESS]` (`CraftRecipeCatalog` `965`, `VehicleCatalog` `241`, `CharacterCatalog` `25`/`97`/`24`/`35`, `MapZoneCatalog` `9,686` stalls + `55` tables, `EntityBuildCatalog` `219` `[UNIT-VERIFIED]`) / `[PLANNED]` (server gameplay & `0x012D`) |
| **M5** | Workshop Lua mods, `mlua` server plugins, 32-player and 100-player load verification | `[IN-PROGRESS]` (direct per-peer FIFO + slow-peer isolation; 100p headless `0` errors at `132%–154%` CPU) / `[PLANNED]` (RakNet MTU coalescing `< 1` core, 32p 1 h soak, WAN/`--zombies`, mods, `mlua`) |

## Detailed subsystem matrix

### 1. Transport and RakNet 4 (`barricade-raknet`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| RakNet 4 handshake, 33-byte `UnconnectedPong`, MTU negotiation | M0 | `[LIVE-VERIFIED]` | Stock `42.23.0` client connects at MTU 1400 |
| Reliable/ordered/split packet framing, ACK/NACK, burst send window | M0-M1 | `[LIVE-VERIFIED]` | Tested beyond 512-packet window (676 delayed-ACK parts) |
| Multi-channel delivery (`0..14`), separated ordered/sequenced tracking, retry eviction (`#5`), 16-channel stress | M2 | `[E2E-VERIFIED]` | Verified against 6,775 server packets in stock M1 capture plus 16-channel mixed-reliability loopback stress (`b99e945`) |
| Windowed `0x002B RequestData` with `PartDataACK (type = 4)` up to `50 MiB` (`#6`) | M2 | `[E2E-VERIFIED]` | Shared encoded frames, 200 parts per window |
| Per-peer packet rate limits, split caps, admission cap, clean shutdown | M0-M1 | `[E2E-VERIFIED]` | Enforced before gameplay dispatch |
| RakVoice (`0x2C` / `0x2D`) negotiation | M0 | `[LIVE-VERIFIED]` | Handshake complete; voice relay `[PLANNED]` |
| Direct per-peer FIFO transport, slow-peer isolation, and 32-100 player burst load (`#13`) | M5 | `[IN-PROGRESS]` | Direct per-peer FIFO and real-UDP slow-peer isolation landed (`ae438f3`, `100/100` admitted, `16,900/16,900` chunks, `0` errors); co-located CPU (`132%–154%` of 1 core) awaits RakNet MTU coalescing (`TZ-26C`), plus 32p 1 h soak |

### 2. Auth, Steam, and administration

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Build version check (`42.23.0`), pre-login `0x0074` ping, `0x0066`/`0x0073` denials, case-insensitive duplicate check | M0-M2 | `[LIVE-VERIFIED]` / `[E2E-VERIFIED]` | Local `-nosteam` with fail-closed non-loopback bind guard (`ae438f3`) |
| Session lifecycle (`0x0069 PlayerTimeout`, `0x006C ServerQuit`, FIFO `OnlineId` + `session_generation`) | M2 | `[E2E-VERIFIED]` | Eliminates stale-ID reuse races |
| Steam ticket verification (`SteamGameServer` auth, `#1`) | M3 | `[IN-PROGRESS]` | Fail-closed guard + `AuthProvider`/`SteamTicketVerifier` contract landed ([STEAM_AUTH.md](STEAM_AUTH.md)); live Valve SDK adapter is a **hard blocker before any public release** |
| Account password hashing (`100k` PBKDF2 `accounts.barricadedb`), offline CLI, `0x0000` checksum, whitelist/bans (`#2` closed) | M3 | `[E2E-VERIFIED]` | Verified across restarts over localhost UDP (`ae438f3`); stock wire has no channel encryption |
| Admin roles (`0x0130 PlayerRole`) and RBAC commands (`0x0071`/`0x00E7..=0x00EA`/`0x00DF`, `#2` closed) | M3 | `[E2E-VERIFIED]` | Typed `User`/`Moderator`/`Admin` roles, promotion, kick/ban/unban/teleport (`ae438f3`); extended admin UI commands & RCON `[PLANNED]` |

### 3. World, map, and chunks (`barricade-formats`, `barricade-server`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| `.lotheader` / `.lotpack` / `.tiles` parsing (`516` tilesets, `60,779` sprites, `zombie_intensity`) | M1-M3 | `[LIVE-VERIFIED]` / `[UNIT-VERIFIED]` | `100%` sprite parity against `1,122` `server-ref` chunks |
| `WorldVersion 253` `IsoChunk` synthesis, `12..=20` grid widths, moving-grid streaming (`0x0027`), 512-chunk LRU cache, `SameOnServer` CRC | M1-M2 | `[LIVE-VERIFIED]` (13x13 & highway streaming past `x=10640` on `093585d`) / `[E2E-VERIFIED]` (`12..=20`, LRU CRC) | `14.08 ms` for 169 Muldraugh chunks in `--release` |
| Exact per-square `.lotheader` room lookup | M2 | `[UNIT-VERIFIED]` | Verified across `243` Muldraugh spawn-grid containers |
| Data-driven `269 / 269` `SandboxOptions` and all 5 Build `42.23.0` presets (`Apocalypse`, `Extinction`, `Outbreak`, `Rising`, `SixMonthsLater`) | M2 | `[UNIT-VERIFIED]` / `[E2E-VERIFIED]` | Exact M1 `SAND` key parity (`f0dfea1`); `--sandbox-preset`, `SandboxVars.lua`, `sandbox.toml`, and `[sandbox]` overrides |
| Multi-region spawn selection (West Point, Rosewood, Riverside) | M2 | `[UNIT-VERIFIED]` | All 4 regions parsed and verified in ignored local test; Muldraugh verified live |
| Seasonal `IsoTree` trunk + foliage + species/erosion serialization | M2 | `[LIVE-VERIFIED]` | Live-verified on `093585d`: lush trunks and canopies, no green blobs |
| Chunk blend/shadow seam (`#9`, cone road western edge) | M2 | `[IN-PROGRESS]` | Hard black `x=10640` cutoff fixed live on `093585d`; `6fe6d07` achieved `0` static `.lotpack` overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares; `157` diffs on 20 road chunks are runtime erosion/overlays); awaiting live visual confirmation |
| Full `IsoRegion`, roofs/lighting, and dynamic `ClimateManager` weather | M4 | `[PLANNED]` | Currently static morning climate snapshot |

### 4. Items, loot, and persistence (`barricade-protocol`, `barricade-formats`, `barricade-server`)

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| 16-class recursive `InventoryItem` wire codec (`5,092 / 5,092` non-`Animal` items) + `extra_data` remap | M2 | `[UNIT-VERIFIED]` / `[E2E-VERIFIED]` | Zero `ItemVisual` NPE traps; remaps nested bags, ingredients, and weapon parts |
| `WorldDictionary` stock order (`Base.Axe = 4360`, `Base.Bandage = 2689`) | M2 | `[UNIT-VERIFIED]` | Persisted with tombstones in `world.barricadedb` v5 |
| Authentic `ItemPickerJava` room/container loot rolling (`1,420` procedural / `1,715` rooms) | M2 | `[LIVE-VERIFIED]` | Empty stoves; food-only fridges/freezers; no re-seed on reload |
| Atomic batch `0x0078` anti-dupe transfers (up to 64 items) + nested bags (`0x08`, 8 levels), corpses (`0x01`), vehicle parts (`0x06`/`0x05`) (`#7`) | M2 | `[LIVE-VERIFIED]` (single) / `[E2E-VERIFIED]` (batch, nested) | Vanilla progress bar; competing pickups get `Reject` |
| 3D ground WorldItems (`0x0081 AddItemToMap`, `0x0084 RemoveItemFromSquare`, `ContainerId 0x09`) | M2 | `[E2E-VERIFIED]` | Pending live stock UI drop/pickup sign-off |
| `world.barricadedb` v5 atomic snapshot (doors, appliances, windows, food fractions, character snapshots, optional `CMB1` combat and `WV21` house/survival blocks) | M1-M3 | `[LIVE-VERIFIED]` (v4 core) / `[E2E-VERIFIED]` (v5 + `CMB1` + `WV21`) | Reads v1–v4 and upgrades to v5; `CMB1`/`WV21` saves are not backward-readable by pre-TZ-19 builds |
| `Base.Animal` 259+ B payload and `FluidContainer` item components | M4 | `[PLANNED]` | `Base.Animal` excluded from loot minting |

### 5. Doors, appliances, windows, and building

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Single `IsoDoor` open/close (`0x007A` -> `0x00C5`), zombie door destruction (`0x00A3` / `0x0038` / `0x0084`), and persistence | M1-M3 | `[LIVE-VERIFIED]` (toggle) / `[E2E-VERIFIED]` (zombie door destruction, `70c9218`) | Open/close live-verified; zombie door destruction and reload persistence pass UDP E2E, pending live check |
| 4-part `DoubleDoor` and N-part `GarageDoor` (`65 B` / `77 B` `hasParts`) | M2 | `[E2E-VERIFIED]` | Verified in `verify_iso_chunk_42_23` and UDP E2E |
| `IsoStove` inventory toggle (`0x007A`), Settings dial (`0x00C5`), and Settings button (`0x00C6` `stove.setOvenParamsAndToggle`) | M2 | `[LIVE-VERIFIED]` (toggle) / `[E2E-VERIFIED]` (dial + `0x00C6`) | Persisted in `world.barricadedb` v5 |
| `IsoLightSwitch` and `IsoWindow` open/close (`0x007A` and `C->S 0x00C5`) | M2 | `[E2E-VERIFIED]` | Persisted in `world.barricadedb` v5 |
| Window smashing by players and zombies (`0x0059`, `0x0098`/`0x009A`, `0x0089`) | M2-M3 | `[LIVE-VERIFIED]` | Broadcasts `0x00C5` + `0x0089` on smash/axe hit (`07bbe0e`) and `0x00C5` on glass removal |
| Curtains, door sheets, 2-storey sheet ropes, 4-plank barricades, and native tree chopping (`ISChopTreeAction`) | M3 | `[E2E-VERIFIED]` | Wave 2 (`78fb93f`); persisted in `WV21` v5 tail, awaiting live GUI check |
| Carpentry/metalworking construction, Build 42 recipes (`CraftRecipeCatalog`, `965` recipes; `EntityBuildCatalog`, `219` entities), and world crafting (`0x012D GameEntity`) | M4 | `[IN-PROGRESS]` (`CraftRecipeCatalog` & `EntityBuildCatalog` `[UNIT-VERIFIED]`) / `[PLANNED]` (server crafting & `0x012D`) | Recipe and BuildRecipe entity parsers ready; server craft actions not wired yet |

### 6. Player state, health, and chat

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Clothed character spawn, mutual movement (`0x000D` / `0x000E`), 2 s idle heartbeat, spatial relevance | M1-M2 | `[LIVE-VERIFIED]` / `[E2E-VERIFIED]` | `0` exceptions in 9-minute 2-player live test |
| Weapon equip/unequip (`ISEquipWeaponAction`, `0x0013`), hotbar Back/Belt attach (`ISAttachItemHotbar`, `0x0019`), full clothing & backpacks (`0x08`) | M2-M3 | `[LIVE-VERIFIED]` (hand equip & Fire Axe on `Back`/hotbar `1`) / `[E2E-VERIFIED]` (belt, full clothing & bags `78fb93f`) | Fire Axe on `Back` confirmed live on `966aaea`; unwearable watches remain open |
| Climb/vault state relays (`0x0010`..`0x0013`, `0x0057`) | M2 | `[E2E-VERIFIED]` | Wall climb exercised in live playtest |
| Live chat (`General`, `Say` with floating overhead text) | M2 | `[LIVE-VERIFIED]` | `Shout` and `Whisper` PM (`0x010E`..`0x0116`) `[E2E-VERIFIED]` |
| Eating food (`ISEatFoodAction`), vanilla eat/drink durations, passive hunger decay, Well Fed (`0x0080` / `0x0088` / `0x00A8`), reading, pills, water, and rest | M2-M3 | `[E2E-VERIFIED]` | Wave 2 (`78fb93f`) adds `ISReadABook`, `ISTakePillAction`, `ISTakeWaterAction`, `ISDrinkFromBottle`, and `ISRestAction` (`26` total typed actions) |
| Returning-player resume (`0x0004 LoadPlayerProfile`, `#3`) | M2 | `[E2E-VERIFIED]` | Case-insensitive lookup, `0x0027`+`0x006E` on `0x0006`, ch-0 initial `0x00A8`, full starter + worn sync |
| `BodyDamage` per-part wounds/bleeding (`0x00A9`, `0x012A`), first-aid treatment (`ISApplyBandage`/`ISDisinfect`/`ISRemoveGlass`/`ISStitch`), clothing armor (`0x009F`/`0x0095`), character catalogs (`25`/`97`/`24`/`35`), infection progression, and XP | M3 | `[LIVE-VERIFIED]` (per-part bites/bleeding, bandaging progress bar & `Перевязано`) / `[E2E-VERIFIED]` (14-item armor `ae438f3`, disinfect/glass/stitch) / `[UNIT-VERIFIED]` (`CharacterCatalog` `TZ-30B`) / `[PLANNED]` (pain/regen/dirty bandages/trip damage, infection progression, runtime XP) | Live playtest confirmed bandaging; pain, regen, dirty bandages, and trip damage remain open |

### 7. Zombies and combat

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Deterministic outdoor zombie spawning (`--zombies`, default off), clothed outfits (`Generic01..05`), `OutfitCatalog` (`409` outfits / `1,495` GUIDs), single-owner authority, `3 s` stationary keepalive, `0x00B4 WorldSound` (`#14`) | M3 | `[LIVE-VERIFIED]` (living spawns & outfits) / `[E2E-VERIFIED]` (`OutfitCatalog` server wiring, `3 s` keepalive, `0x00B4` hearing, `ae438f3`) | Uses `.lotheader` `zombie_intensity` (`512` cap) and valid `PersistentOutfits` IDs |
| Melee and firearm hit validation (`0x0098` + nested `0x0099..=0x009E`), stomp kills, ammo, PvP/safety, death (`0x0035`/`0x0016`), clothed corpse & loot (`0x0083`/`0x0085`), 14-item clothing armor | M3 | `[LIVE-VERIFIED]` (stomp kills, clothed corpses, corpse loot, per-part bites/bleeding, `0x0016` death screen) / `[E2E-VERIFIED]` (14-item armor, zombie door destruction, firearms) / `[IN-PROGRESS]` (intermittent 50/50 corpse clothing/positions) | Clothed corpses and looting confirmed live; 50/50 corpse edge cases in flight |
| Infection progression, firearm reloading, endurance, zombie migration, persistent living population | M3 | `[PLANNED]` | Open M3 depth items |

### 8. Vehicles

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Build `42.23.0` `VehicleCatalog` (`241` vehicles + 11 physics fields), `MapZoneCatalog` (`9,686` Muldraugh `ParkingStall`), and `VehicleZoneDistributions` (`55` tables) | M4 | `[UNIT-VERIFIED]` | Implemented in `barricade-formats/src/{vehicles.rs, lua/zones.rs}` (`0` panics across all vanilla files) |
| Existing stationary vehicle part storage (`0x06`/`0x05` containers) | M2-M4 | `[E2E-VERIFIED]` | Inventory transactions only; no vehicle entities yet |
| Vehicle spawning, physics ownership handoff, fuel, seats, towing, keys, and collision damage | M4 | `[PLANNED]` | Unblocked by `VehicleCatalog`, `MapZoneCatalog`, and `VehicleZoneDistributions`; server wiring planned for Wave 4 |

### 9. Utilities, farming, animals, and fluids

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Electricity and water shutoff timers, generators, stove heat/cooking | M4 | `[PLANNED]` | Stoves toggle and save settings; cooking simulation pending |
| Farming, foraging, trapping, fishing simulation | M4 | `[PLANNED]` | `FishingData` currently sends static bootstrap reply |
| Build 42 livestock/animals, fluid containers, liquid mixing | M4 | `[PLANNED]` | Excluded from M2-M3 scope |

### 10. Roleplay, `mlua` plugins, and security

| Capability | Milestone | Status | Notes |
| --- | --- | --- | --- |
| Clean-room bounded parser, `#![forbid(unsafe_code)]`, `#12` closed (`0` blocking-in-async, `0` crate cycles, `0` `long-file`, `0` `wide-directory`, `korsai` `375` / `deslop-please` `41`), structural M1 proxy auditor (PR `#16`) | M0-M3 | `[UNIT-VERIFIED]` | Enforced via workspace lints, `clippy -D warnings`, `korsai`, and `deslop-please` |
| Windows PowerShell 5.1 ANSI log compatibility (`NO_COLOR` / `WT_SESSION` / TTY) | M2 | `[UNIT-VERIFIED]` | Disables ANSI escapes on legacy Windows conhost/PowerShell 5.1 (`main.rs`) |
| `0x0000` checksum pins (`#2` closed) and Workshop Lua mod loading | M3-M5 | `[E2E-VERIFIED]` (`0x0000` pins) / `[PLANNED]` (Workshop mods) | Vanilla `-nosteam` only today; checksum compares client totals against configured server pins |
| Server-side `mlua` plugin API and RP hooks (economy, logging, anti-cheat) | M5 | `[PLANNED]` | Target for RP server operators |
| 2/32/100-player headless `--release` load, 32-player 1 h soak, and WAN/`--zombies` benchmarks (`#13`) | M5 | `[IN-PROGRESS]` | Direct per-peer FIFO landed (`100/100`, `16,900/16,900`, `0` errors, `132%–154%` CPU); RakNet MTU coalescing (`< 1` core), 32p 1 h soak, and WAN/`--zombies` remain `[PENDING]` in [docs/BENCHMARKS.md](BENCHMARKS.md) |
