<div align="center">

<img src="assets/barricade.png" width="144" alt="Pixel art of a watchtower above a lit cabin">

<h1>Barricade</h1>

<p>A native Rust dedicated server for Project Zomboid Build 42.23.0</p>

<p><strong>English</strong> · <a href="README_RU.md">Русский</a></p>

<p>
  <a href="https://github.com/xhthc/Barricade/actions/workflows/ci.yml"><img src="https://github.com/xhthc/Barricade/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="#clean-room-and-license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
  <a href="docs/protocol/README.md"><img src="https://img.shields.io/badge/PZ%20Build-42.23.0-informational" alt="Target: PZ Build 42.23.0"></a>
</p>

<p>
  <a href="#what-works-right-now">Status</a> ·
  <a href="#resource-usage-vs-vanilla-java-42230">Benchmarks</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="docs/protocol/README.md">Protocol Reference (306 opcodes)</a> ·
  <a href="#known-issues-and-missing-features">Known Issues</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="docs/ARCHITECTURE.md">Architecture</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="https://github.com/xhthc/Barricade/issues/new?template=bug_report.yml">Issues</a> ·
  <a href="https://github.com/xhthc/Barricade/discussions">Discussions</a>
</p>

</div>

> [!IMPORTANT]
> **Early Pre-Alpha (`42.23.0 bda9fe80f6`, `WorldVersion 253`).** Barricade is under active development and is not ready for public production servers. `108 / 306` top-level Build 42.23.0 opcodes are registered (plus `2` RakVoice frames and nested combat targets `0x0099..=0x009E`), with `26` typed `NetTimedAction` handlers. See the [Build 42.23.0 Protocol Reference (306 opcodes)](docs/protocol/README.md) for the complete clean-room wire catalog.

> [!WARNING]
> **Local test network only (`127.0.0.1`, `-nosteam`).** Non-loopback `-nosteam` binds now fail closed unless `--allow-insecure-nosteam-bind` is passed on the CLI, and `--steam-auth-required` refuses startup with `SteamAuthNotConfigured` until a live Valve `SteamGameServer` adapter is wired ([docs/STEAM_AUTH.md](docs/STEAM_AUTH.md)). Local password hashing (`accounts.barricadedb`), `0x0000` checksums, and core RBAC commands landed in `ae438f3`, but the stock wire protocol has no transport encryption and Steam ticket verification remains a hard blocker before any public release or The Indie Stone forum announcement.

> [!CAUTION]
> **Clean-room project.** This repository contains zero Project Zomboid Java source code, zero game assets, and zero copyrighted files. Running the server against native Muldraugh requires your own licensed Steam copy of Project Zomboid (`--game-dir`).

## Why Barricade

The stock Project Zomboid Build 42.23.0 Java dedicated server takes roughly 25 seconds to boot and reserves about 788 MB of private memory before a single player joins. On heavily modded roleplay servers, JVM garbage collection pauses, high per-world RAM overhead, and client-trusted state create both hosting costs and item-duplication issues. Barricade rewrites the dedicated server in Rust with bounded wire parsing, zero `unsafe` code, and server-authoritative checks for item ownership, transfers, combat, and world state.

## Resource usage vs vanilla Java (42.23.0)

Measured on Windows 11 Pro (20-core / 28-thread Intel CPU, 32 GiB RAM, `rustc 1.101.0`, PZ `42.23.0 bda9fe80f6`). Full methodology, raw per-run logs, and reproduction commands live in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

| Server build and load | Boot time | Private memory | Working set | Peak working set | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| Barricade (`barricade-server --release`, 0 players idle, `--game-dir`) | **194 ms** (median, 3 runs) | **58.16 MiB** (`60.98 MB`) | 61.32 MiB (`64.30 MB`) | 61.32 MiB (`64.30 MB`) | `[MEASURED]` |
| Barricade (`barricade-server --release`, 2 players, 15 s `--chunk-burst`) | n/a | **59.19 MiB** (`62.06 MB`) | 63.64 MiB (`66.73 MB`) | 63.64 MiB (`66.73 MB`) | `[MEASURED]` |
| Barricade (`barricade-server --release`, 32 players, 15 s `--chunk-burst`) | n/a | **60.73 MiB** (`63.68 MB`) | 64.68 MiB (`67.82 MB`) | 64.92 MiB (`68.08 MB`) | `[MEASURED]` |
| Barricade (`barricade-server --release`, 100 players, 15 s `--chunk-burst`) | n/a | **63.96 MiB** (`67.06 MB`) | 68.02 MiB (`71.33 MB`) | 68.02 MiB (`71.33 MB`) | `[MEASURED]` |
| Barricade (`barricade-server` DEBUG, 2 live stock clients in Muldraugh, TZ-11) | n/a | 38.78 MiB (`40.66 MB`) | 42.80 MiB (`44.88 MB`) | 54.08 MiB | `[HISTORICAL]` |
| Vanilla Java `barricade_ref` (`-nosteam -Xms2g -Xmx4g`, 0 players idle, TZ-05B) | 25.4 s | **787.7 MB** (`~751.2 MiB`) | 4,827.1 MB* | n/a | `[HISTORICAL]` |

*\*On Windows, ZGC maps the same Java heap across multiple virtual address views, which inflates Working Set (`4,827.1 MB`). Compare **Private memory** (`60.98 MB` idle / `67.06 MB` at 100 players vs `787.7 MB` idle) for a fair footprint metric.*

Headless multi-player `--release` load (`barricade-proxy bench`, 15 s on localhost, full Muldraugh `--game-dir`, zombies disabled):

| Clients | Join p50 / p95 | Chunks delivered | S->C pkt/s | Private memory | Server CPU (1 core) | Disconnects / Errors |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **2** | 3.02 / 3.19 ms | 338 / 338 | 134.7 | **59.19 MiB** | 0.81% | 0 / 0 |
| **32** | 29.62 / 34.44 ms | 5,408 / 5,408 | 9,883.9 | **60.73 MiB** | 14.63% | 0 / 0 |
| **100** | 110.25 / 155.70 ms | 16,900 / 16,900 | 84,943.0 | **63.96 MiB** (~50 KiB/player) | 110.61% | 0 / 0 |

**Honest CPU caveat:** All 100 bots orbited the same Muldraugh spawn tile on localhost with zombies disabled. Stacking 100 co-located players at 8 Hz triggers `O(N^2)` movement fan-out (~79,200 neighbor updates/s). Commit `ae438f3` replaced the shared `mpsc(4096)` transport forwarder with direct per-peer bounded FIFO queues and verified slow-peer isolation (`100 / 100` admitted, `16,900 / 16,900` chunks, `0` errors, `80.94 MiB` peak private RAM), but 100 co-located peers still reach `132%–154%` of one logical core (`110.61%` on the earlier `b99e945` baseline above) awaiting RakNet MTU packet coalescing (`#13`).

Post-TZ-12B Barricade builds load all 1,420 procedural loot tables, 1,715 room loot mappings, 516 tilesets (60,779 sprites), and 5,093 typed item definitions once at startup (+20 MiB over pre-loot TZ-11 DEBUG), so 98 extra players add only `4.77 MiB` (`~50 KiB/player`). On the same machine in `--release`, `barricade-formats` loads all 516 tilesets in `53.34 ms` and synthesizes and verifies all 169 Muldraugh spawn-grid chunks in `14.08 ms`.

A 32-player 1-hour soak test, a 100-player run with `--zombies` and simulated WAN loss, and active-player vanilla Java benchmarks remain `[PENDING]`.

## What works right now

Every claim below carries its verification level: `[LIVE-VERIFIED]` (tested with unmodified retail `42.23.0` clients in `-nosteam` mode), `[E2E-VERIFIED]` (headless localhost UDP integration tests), or `[UNIT-VERIFIED]` (crate unit tests and offline format checks). Live playtests through `966aaea` confirmed seasonal trees and bushes, expanded Muldraugh highway streaming past `x=10640`, clothed outdoor zombies (`Generic01..05`), stomping kills, clothed zombie corpses and corpse looting, Fire Axe attachment to `Back` (hotbar `1`), bandaging progress bar and `Bandaged` (`Перевязано`) state, non-one-shot bites/scratches/lacerations/bleeding across individual body parts, player and zombie window breaking, and the `0x0016 PlayerDeath` screen. See the checkpoint log in [docs/STATUS.md](docs/STATUS.md).

- **Two-client native Muldraugh multiplayer `[LIVE-VERIFIED]`:** Two unmodified Build `42.23.0 bda9fe80f6` clients connect directly to `barricade-server` over RakNet 4 UDP, stream a 13x13 grid (169 chunks) synthesized from `.lotheader`/`.lotpack`/`.tiles`, spawn clothed inside the Muldraugh spawn house, and see each other move in real time. Zero Java exceptions or protocol errors appeared across both client logs in the 9-minute two-player playtest.
- **Seasonal trees and expanded highway streaming `[LIVE-VERIFIED]`:** Seasonal `IsoTree` trunk and canopy records render real trees and bushes across Muldraugh (no green placeholder blobs), and moving chunk-grid streaming (`0x0027` recentering + 512-chunk compressed terrain LRU cache) streams the four-lane Muldraugh highway continuously past `x=10640` with no hard black cutoff wall (`093585d`).
- **Shared doors, windows, appliances, loot tables, and weapon equip `[LIVE-VERIFIED]`:** Single doors sync (`0x00C5`) and persist across restarts; players and zombies smash windows (`0x0059`/`0x009A`/`0x0089`, `07bbe0e`). Muldraugh containers roll deterministic vanilla `ItemPickerJava` tables (`194 / 243` spawn-grid containers stocked with `524` items across `300` types; stoves spawn empty; fridges and freezers spawn food only). Stoves toggle from the inventory panel (`0x007A` `ISToggleStoveAction`), timed single-item transfers (`0x0078`) show the vanilla progress bar with anti-dupe reservation locks, and weapons equip into hands (`0x0013 Equip`).
- **Live multiplayer chat `[LIVE-VERIFIED]`:** `General` and `Say` messages (`0x0110` / `0x0111`) relay between players with overhead text, range checks, and server-bound author names. `Shout` (`< 60` tiles) and `Whisper` PM rooms (`0x010E` / `0x010F` / `0x0112` / `0x0116`) are `[E2E-VERIFIED]`.
- **Opt-in M3 zombies, armor defense, corpses, and `0x00B4 WorldSound` (`--zombies`, default off) `[LIVE-VERIFIED]` / `[E2E-VERIFIED]`:** Live playtests confirmed clothed outdoor zombies (`Generic01..05` from `.lotheader` `zombie_intensity`, `512` cap), stomping kills, clothed zombie corpses and corpse looting (`0x0035` + `0x0083`/`0x0085`), per-body-part bites/scratches/lacerations/bleeding (`0x00A9` + `0x012A`), and the `0x0016 PlayerDeath` summary screen. Server-side `OutfitCatalog` corpse resolution, 14-item clothing armor defense (`0x009F` block + `0x0095` garment wear), `3 s` stationary zombie keepalive, `0x00B4 WorldSound` hearing (shout, whisper, window smash), single-peer ownership, melee/firearm validation (`0x0098` + nested `0x0099..=0x009E`), ammo consumption, and PvP/safety flags are `[E2E-VERIFIED]` (`ae438f3`). Intermittent 50/50 corpse clothing/position glitches remain open.
- **Wave 1 survival loop (`70c9218`): hotbar attach, first aid, corpse pose, and zombie door destruction `[LIVE-VERIFIED]` / `[E2E-VERIFIED]`:** Live playtesting confirmed Fire Axe `Back` attachment (hotbar `1`) and bandaging progress bar + `Bandaged` (`Перевязано`) status. Corpse `Fall` pose coordinates, belt attachments, full first aid (`ISApplyBandage`, `ISDisinfect`, `ISRemoveGlass`, `ISStitch`), and persistent zombie door destruction (`0x00A3` / `0x0038` / `0x0084`) are `[E2E-VERIFIED]`. Pain, health regen, dirty bandages, and trip damage remain open.
- **Accounts, `0x0000` checksum, RBAC (`#2` closed), and fail-closed Steam boundary (`ae438f3`) `[E2E-VERIFIED]`:** Pure-Rust `100k`-iteration PBKDF2-HMAC-SHA256 `accounts.barricadedb` with offline `account` CLI (`Open` / `AutoCreate` / `Whitelist`, bans, whitelists), `0x0000 Checksum` validation between `RequestData` sections 4 and 5, typed `0x0130 PlayerRole` (`User` / `Moderator` / `Admin`), and capability-gated `0x0071`/`0x00E7..=0x00EA`/`0x00DF` moderation pass localhost UDP tests (`#2` closed). Non-loopback `-nosteam` binds fail closed, and `AuthProvider` / `SteamTicketVerifier` defines the integration boundary in [docs/STEAM_AUTH.md](docs/STEAM_AUTH.md) while the live Valve SDK backend remains open (`#1`).
- **Wave 2 house survival loop (`78fb93f`): curtains, barricades, trees, reading, pills, water, rest, and backpacks `[E2E-VERIFIED]` / `[UNIT-VERIFIED]`:** `NetTimedAction` covers `26` typed actions, adding door sheets, class-8 window curtains, two-storey sheet ropes, 4-plank window/door barricades, felling native class-28 Muldraugh trees (`ISChopTreeAction`), timed reading, painkillers, bottle/sink water, resting, full starter + worn clothing sync, and persistent backpack (`0x08`) transfers (`WV21` v5 persistence tail). Live GUI sign-off is pending (unwearable watches remain open).
- **Build 42.23.0 format catalogs and overlay parity (`4e0c2e9`, `6fe6d07`, `448f0bd`, `TZ-30B`) `[UNIT-VERIFIED]`:** `barricade-formats` includes `OutfitCatalog` (`409` vanilla outfits / `1,495` clothing GUIDs, wired into `barricade-server`), `CraftRecipeCatalog` (`965` recipes), `VehicleCatalog` (`241` vehicles with templates, parts, capacities, and 11 physics fields), `CharacterCatalog` (`25` occupations, `97` traits, `24` skillbook series, `35`-perk XP curve `75..150,000`), `MapZoneCatalog` (`37,316` Muldraugh zones incl. `9,686` `ParkingStall`) + `VehicleZoneDistributions` (`55` tables), `EntityBuildCatalog` (`219` Build 42 `BuildRecipe` entities), a modular `chunk/` layout (`0` `panic-reachable-from-pub` in `barricade-formats`), and `0` static `.lotpack` overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares, `#9`).
- **Full Build 42.23.0 `SandboxOptions` and all 5 vanilla presets `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** Data-driven loader parses `269 / 269` `SandboxOptions` matching the stock `SAND` wire layout and all 5 vanilla Build `42.23.0` presets (`Apocalypse`, `Extinction`, `Outbreak`, `Rising`, `SixMonthsLater`) via `--sandbox-preset`, `SandboxVars.lua`, `sandbox.toml`, and `[sandbox]` config overrides (`f0dfea1`).
- **Returning-player resume and `world.barricadedb` v5 `[E2E-VERIFIED]`:** `0x0004 LoadPlayerProfile` reloads saved Build `42.23.0` characters (skipping `0x0005 CreatePlayer`) with case-insensitive profile lookup, valid `12..=20` chunk grid widths, `0x0027 ServerMap` + `0x006E MetaData` on `0x0006 PlayerConnect`, channel-0 ordering for initial `0x00A8 PlayerStats` behind `0x0007 ConnectedPlayer`, and full worn-clothing sync. v5 snapshots also persist stove/light/window state, partial food fractions, character stats, equipment, and optional `CMB1` combat and `WV21` house/survival state.
- **Multi-channel RakNet (`#5`), windowed `0x002B` (`#6`), batch `0x0078` (`#7`), and workspace hygiene (`#12` closed) `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** Outgoing packets follow Build `42.23.0` channels `0..14` and reliability modes (verified against 6,775 server packets in the stock M1 capture), `barricade-raknet` passes a 16-channel mixed-reliability loopback stress test (`b99e945`), `0x002B RequestData` streams 200-part windows with `PartDataACK (type = 4)` up to `50 MiB`, and `0x0078` executes atomic batches up to 64 items across player bags (`0x08`, 8 levels), corpses (`0x01`), and existing vehicle parts (`0x06`/`0x05`) with recursive `extra_data` dictionary remapping. Issue `#12` is closed (`0` blocking-in-async, `0` crate module cycles, `0` `long-file`, `0` `wide-directory`, `korsai` `375` baselined / `deslop-please` `41` allow entries), and `464` offline unit/E2E tests pass in CI (`+ 24` local `#[ignore]` checks).
- **Oven settings, hunger metabolism, universal item codec, and 3D ground items `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** Oven settings button (`0x00C6` `stove.setOvenParamsAndToggle`), passive hunger metabolism + `healthFromFoodTimer` ("Well Fed") in `160 B` `0x00A8`, vanilla `ISEatFoodAction` eat/drink durations (`4,640 / 9,280 / 13,920 ms` food; `3,420 / 6,840 / 10,260 ms` drinks; `3,200 ms` `popcan`; `9,200 ms` 0-hunger; `EatTime > 0` override), `5,092 / 5,092` non-`Animal` items through `0x007D` (`5,093 / 5,093` `WorldDictionary` parity: `Base.Axe = 4360`, `Base.Bandage = 2689`), multi-part double/garage doors, climb/vault relays (`0x0010`..`0x0013`, `0x0057`), 3D ground WorldItems (`0x0081` / `0x0084`, `ContainerId 0x09`), disconnect/shutdown broadcasts (`0x0069`, `0x006C`), FIFO `OnlineId` + `session_generation` fencing, 2 s idle heartbeats, and PowerShell 5.1 ANSI log detection all pass automated checks.

## Known issues and missing features

Summary of current blockers and open work. See [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) for the full P0-P3 tracker with file paths and linter counts.

| Priority | Area | Current state |
| --- | --- | --- |
| **P0** | Steam auth (`#1`) & wire security | Local passwords (`100k` PBKDF2 `accounts.barricadedb`), `0x0000` checksums, core RBAC (`#2` closed), and fail-closed non-loopback `-nosteam` guards landed in `ae438f3` ([docs/STEAM_AUTH.md](docs/STEAM_AUTH.md)), but no live Valve `SteamGameServer` backend or wire transport encryption exists yet. |
| **P1** | Live M3 bugs & Wave 2 sign-off (`#14`) | Live playtest confirmed Fire Axe on `Back` (hotbar `1`), clothed zombie corpses, corpse looting, and bandaging progress bar + `Перевязано`. Open live bugs: 1-tile black forest trail, intermittent 50/50 corpse clothing/positions, unwearable watches, and missing pain/health regen/dirty bandages/trip damage. Wave 2 house actions (`78fb93f`) and `0x00B4` / armor (`ae438f3`) still await full live GUI sign-off. |
| **P1** | Remaining live checks and `#9` | `#9` has `0` static `.lotpack` overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares, `6fe6d07`; remaining `157` road-chunk diffs are runtime erosion/overlays) and stays `[OPEN]` pending visual confirmation. Stove Settings dial (`0x00C6`), vanilla eat durations (`4.6–13.9 s`), `#3` reconnect, `#5`/`#6`/`#7`, `269/269` presets, and `0x09` ground items remain `[E2E-VERIFIED]` awaiting live check. |
| **P1** | Format and entity gaps | `222 / 1,344` `server-ref` chunks fail strict verifier; `Base.Animal` (`>= 259 B`), Build 42 `GameEntity` (`0x012D`/`0x012E`), `FluidContainer`, and `Durability` components are unimplemented on the wire (`EntityBuildCatalog` parses all `219` definitions offline). |
| **P2** | 100-player CPU scale (`#13`) | Direct per-peer FIFO and slow-peer isolation landed in `ae438f3` (`100 / 100` admitted, `16,900 / 16,900` chunks, `0` errors), but 100 co-located bots still use `132%–154%` of 1 core awaiting RakNet MTU coalescing (`TZ-26C`). |
| **P3** | M3 depth and M4-M5 gameplay | Disease/infection progression, firearm reload, zombie migration and living-population save, live vehicles (`VehicleCatalog` + `MapZoneCatalog` + `VehicleZoneDistributions` parsed), crafting execution (`CraftRecipeCatalog` + `EntityBuildCatalog` parsed), character creation/XP runtime (`CharacterCatalog` parsed), utilities, farming, animals, factions, and `mlua` plugins are not implemented yet. |

## Screenshots

Captured live with unmodified Project Zomboid Build `42.23.0 bda9fe80f6` clients connected directly to `barricade-server` in native Muldraugh. Full index: [assets/screenshots/README.md](assets/screenshots/README.md).

| Two-client Muldraugh session with open shared door and live `Say` chat overhead |
| :---: |
| ![Two 42.23.0 clients outside the Muldraugh spawn house with open door and live Say chat](assets/screenshots/01-muldraugh-multiplayer.png) |

| Two-client Fire Axe equip sync and live worn inventories |
| :---: |
| ![Two 42.23.0 clients outside the Muldraugh spawn house showing synced Fire Axe equip and inventories](assets/screenshots/03-equip-and-inventories.png) |

| Timed anti-dupe container transfer inside the Muldraugh spawn kitchen |
| :---: |
| ![Timed container loot transfer inside the Muldraugh spawn kitchen with green progress bar](assets/screenshots/02-inventory-timed-transfer.png) |

| Lush seasonal trees and bushes with live opt-in zombies (`--zombies`, `093585d`) |
| :---: |
| ![Seasonal trees, bushes, chain-link fence, and live outdoor zombies approaching dev2 armed with a Fire Axe](assets/screenshots/04-muldraugh-trees-zombies.png) |

| Expanded four-lane Muldraugh highway streaming past `x=10640` with live zombies (`093585d`) |
| :---: |
| ![Expanded four-lane Muldraugh highway streaming past x=10640 with dev1 and live roadside zombies](assets/screenshots/05-highway-streaming-zombies.png) |

| First live zombie kill and `0x0016 PlayerDeath` summary screen (`"Survived 14m 48s, killed 1 zombie"`, `093585d`) |
| :---: |
| ![Project Zomboid 42.23.0 death screen for dev2 showing 14 minutes 48 seconds survived and 1 zombie killed](assets/screenshots/06-first-kill-death-screen.png) |

## Quick start

Requires Rust `1.101` or newer and a local Steam installation of Project Zomboid **Build 42.23.0** (`bda9fe80f6`). All `464` offline unit and localhost UDP E2E tests run without game files (`24` local `#[ignore]` tests validate against game files and the local M1 capture).

```sh
git clone https://github.com/xhthc/Barricade.git
cd Barricade
cargo test --workspace --locked
cargo build --release --locked -p barricade-server
```

Run the native Muldraugh server on loopback (add `--zombies` to enable opt-in outdoor zombies and combat in a separate save directory, or `--sandbox-preset Outbreak` to select one of the 5 vanilla Build `42.23.0` presets):

```sh
./target/release/barricade-server \
  --bind 127.0.0.1:16261 \
  --game-dir "<path-to-ProjectZomboid>" \
  --save-dir "<save-dir>" \
  --log-level info
```

On Windows, the isolated sandbox launcher starts `barricade-server` and two clean `-nosteam` clients without touching `%USERPROFILE%\Zomboid` (pass `-Zombies`, `-SandboxPreset Outbreak`, or `-SandboxDir <sandbox-dir>` as needed):

```powershell
.\tools\dev\play-barricade.ps1 -Players 2 -Release -Zombies -SandboxPreset Outbreak -ResetWorld
```

Connect from a stock `42.23.0` client started with `-nosteam` and a disposable `-cachedir` to `127.0.0.1:16261`. Press `Ctrl+C` to flush `world.barricadedb` and shut down cleanly.

## Roadmap

Full subsystem matrix: [docs/ROADMAP.md](docs/ROADMAP.md).

| Milestone | Scope | Status |
| --- | --- | --- |
| **M0** | Six-crate workspace, RakNet 4 UDP transport, capture proxy, Build `42.23.0` login handshake | `[LIVE-VERIFIED]` |
| **M1** | Native Muldraugh v253 chunks, 2-client movement, shared doors, anti-dupe transfers, `world.barricadedb` | `[LIVE-VERIFIED]` |
| **M2** | Universal 5,092-item codec, vanilla loot, appliances, timed actions, chat, ground items, `0x0004` resume, v5 save, `269/269` `SandboxOptions`, multi-channel `#5`, windowed `#6`, batch `#7` | `[LIVE-VERIFIED]` (core, trees, highway streaming, window breaking) / `[E2E-VERIFIED]` (`#3` resume, `#5`/`#6`/`#7`, `SandboxOptions`, stove dial, eat durations) |
| **M3** | Opt-in zombies/combat/corpses (`--zombies`), multi-part wounds/bleeding, Wave 1 first aid/hotbar/door destruction, Wave 2 house survival (curtains, barricades, trees, reading, pills, water, rest, backpacks), accounts/checksum/RBAC (`#2`), Steam auth (`#1`) | `[LIVE-VERIFIED]` (clothed zombies & corpses, corpse loot, stomp kills, Fire Axe on Back/hotbar `1`, bandaging & `Перевязано`, per-part bites/bleeding, `0x0016` death screen) / `[E2E-VERIFIED]` (accounts/PBKDF2/checksum/RBAC `#2`, 14-item armor, `0x00B4`, Wave 2) / `[IN-PROGRESS]` (50/50 corpses, watches, forest trail, moodles, Steam adapter `#1`) / `[PLANNED]` (infection progression, migration) |
| **M4** | Vehicles, carpentry/metalworking, crafting (`0x012D`), utilities, erosion, farming, animals, fluids | `[IN-PROGRESS]` (`barricade-formats` `CraftRecipeCatalog` `965` recipes, `VehicleCatalog` `241` vehicles, `CharacterCatalog` `25`/`97`/`24`/`35`, `MapZoneCatalog` `9,686` parking stalls + `55` vehicle tables, `EntityBuildCatalog` `219` entities `[UNIT-VERIFIED]`) / `[PLANNED]` (server gameplay & `0x012D`) |
| **M5** | Workshop Lua mod loading, `mlua` server plugin API, 32-player and 100-player load verification | `[IN-PROGRESS]` (direct per-peer FIFO + slow-peer isolation landed; 100p headless `0` errors at `132%–154%` CPU) / `[PLANNED]` (RakNet MTU coalescing `< 1` core, 32p 1 h soak, WAN/`--zombies`, mods, `mlua`) |

## Repository layout and protocol coverage

The workspace is organized into six `barricade-*` crates:

| Crate | Responsibility |
| --- | --- |
| [barricade-core](crates/barricade-core) | Pure domain types: `BuildVersion`, IDs, ticks, coordinates, delivery modes (zero I/O or async) |
| [barricade-raknet](crates/barricade-raknet) | RakNet 4 UDP transport, framing, ACK/NACK, split reassembly, per-peer rate and size limits |
| [barricade-protocol](crates/barricade-protocol) | Bounded Build `42.23.0` wire codecs, 16-class `InventoryItem` encoder, packet registry |
| [barricade-formats](crates/barricade-formats) | `.lotheader`/`.lotpack`/`.tiles` map readers, modular `chunk/` v253 synthesizer, `SandboxOptions`, `OutfitCatalog`, `CraftRecipeCatalog`, `VehicleCatalog`, `CharacterCatalog`, `EntityBuildCatalog`, `MapZoneCatalog`, `VehicleZoneDistributions`, items, and Lua loot |
| [barricade-proxy](crates/barricade-proxy) | Local MITM capture, offline inspector, diffing, structural M1 auditor, and multi-player load benchmark driver (dev only) |
| [barricade-server](crates/barricade-server) | Fixed-tick authoritative game loop, `accounts.barricadedb` PBKDF2/RBAC/Steam boundary, direct per-peer FIFO transport, 26-action timed scheduler, Wave 1/2 survival & combat/armor, `world.barricadedb` v5 |

**Protocol coverage:** `108 / 306` top-level Build `42.23.0` `0x86` opcodes registered in [crates/barricade-protocol/src/registry.rs](crates/barricade-protocol/src/registry.rs), plus `2` RakVoice (`0x2C` / `0x2D`) negotiation frames and nested `0x0099..=0x009E` combat targets inside `0x0098`.

**Build 42.23.0 Protocol Reference (306 opcodes):** [docs/protocol/README.md](docs/protocol/README.md) documents all 306 game opcodes, packet channels, v253 chunks, player state, inventory codecs, combat, vehicles, and `GameEntity` components.

More docs: [Protocol Reference](docs/protocol/README.md) · [Architecture](docs/ARCHITECTURE.md) · [Steam Auth Contract](docs/STEAM_AUTH.md) · [Capture notes](docs/PROTOCOL.md) · [Known issues](docs/KNOWN_ISSUES.md) · [Status log](docs/STATUS.md) · [Benchmarks](docs/BENCHMARKS.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md).

For Q&A, protocol RFCs, and testing notes, join [Welcome Discussion #15](https://github.com/xhthc/Barricade/discussions/15).

## Clean room and license

Barricade is an independent clean-room project with no affiliation with The Indie Stone or Project Zomboid. Project Zomboid is a trademark of The Indie Stone.

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Neither license grants rights to Project Zomboid or its assets.
