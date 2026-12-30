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
> **Early Pre-Alpha (`42.23.0 bda9fe80f6`, `WorldVersion 253`).** Barricade is under active development and is not ready for public production servers. `91 / 306` top-level Build 42.23.0 opcodes are registered (plus `2` RakVoice frames and nested combat targets `0x0099..=0x009E`). See the [Build 42.23.0 Protocol Reference (306 opcodes)](docs/protocol/README.md) for the complete clean-room wire catalog.

> [!WARNING]
> **Local test network only (`127.0.0.1`, `-nosteam`).** Barricade does not implement Steam authentication, password verification, or admin roles and permissions yet. Do not expose this server to the public internet. Steam authentication is a hard blocker before any public release or The Indie Stone forum announcement.

> [!CAUTION]
> **Clean-room project.** This repository contains zero Project Zomboid Java source code, zero game assets, and zero copyrighted files. Running the server against native Muldraugh requires your own licensed Steam copy of Project Zomboid (`--game-dir`).

## Why Barricade

The stock Project Zomboid Build 42.23.0 Java dedicated server takes roughly 25 seconds to boot and reserves about 788 MB of private memory before a single player joins. On heavily modded roleplay servers, JVM garbage collection pauses, high per-world RAM overhead, and client-trusted state create both hosting costs and item-duplication issues. Barricade rewrites the dedicated server in Rust with bounded wire parsing, zero `unsafe` code, and server-authoritative checks for item ownership, transfers, combat, and world state.

## Resource usage vs vanilla Java (42.23.0)

Measured on Windows 11 Pro (20-core / 28-thread Intel CPU, 32 GiB RAM, `rustc 1.101.0`, PZ `42.23.0 bda9fe80f6`). Full methodology, raw per-run logs, and reproduction commands live in [docs/BENCHMARKS.md](docs/BENCHMARKS.md).

| Server build and load | Boot time | Private memory | Working set | Peak working set | Status |
| --- | ---: | ---: | ---: | ---: | --- |
| Barricade (`barricade-server --release`, 0 players idle, `--game-dir`) | **194 ms** (median, 3 runs) | **58.16 MiB** (`60.98 MB`) | 61.32 MiB (`64.30 MB`) | 61.32 MiB (`64.30 MB`) | `[MEASURED]` |
| Barricade (`barricade-server --release`, 2 players) | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` |
| Barricade (`barricade-server` DEBUG, 2 live stock clients in Muldraugh, TZ-11) | n/a | 38.78 MiB (`40.66 MB`) | 42.80 MiB (`44.88 MB`) | 54.08 MiB | `[HISTORICAL]` |
| Vanilla Java `barricade_ref` (`-nosteam -Xms2g -Xmx4g`, 0 players idle, TZ-05B) | 25.4 s | **787.7 MB** (`~751.2 MiB`) | 4,827.1 MB* | n/a | `[HISTORICAL]` |

*\*On Windows, ZGC maps the same Java heap across multiple virtual address views, which inflates Working Set (`4,827.1 MB`). Compare **Private memory** (`60.98 MB` vs `787.7 MB` idle) for a fair footprint metric.*

Post-TZ-12B Barricade builds load all 1,420 procedural loot tables, 1,715 room loot mappings, 516 tilesets (60,779 sprites), and 5,093 typed item definitions at startup, which adds roughly 20 MiB over the pre-loot TZ-11 DEBUG run. On the same machine in `--release`, `barricade-formats` loads all 516 tilesets in `53.34 ms` and synthesizes and verifies all 169 Muldraugh spawn-grid chunks in `14.08 ms`.

2-player `--release`, 32-player soak, 100-player load testing, and vanilla Java benchmarks with active players are `[PENDING]`.

## What works right now

Every claim below carries its verification level: `[LIVE-VERIFIED]` (tested with unmodified retail `42.23.0` clients in `-nosteam` mode), `[E2E-VERIFIED]` (headless localhost UDP integration tests), or `[UNIT-VERIFIED]` (crate unit tests and offline format checks). On `093585d`, live playtesting confirmed seasonal trees and bushes, expanded Muldraugh highway streaming past `x=10640`, outdoor `--zombies` spawns, a first zombie kill, and the `0x0016 PlayerDeath` screen; other TZ-17 through TZ-20 features remain `[E2E-VERIFIED]` awaiting live confirmation. See the checkpoint log in [docs/STATUS.md](docs/STATUS.md).

- **Two-client native Muldraugh multiplayer `[LIVE-VERIFIED]`:** Two unmodified Build `42.23.0 bda9fe80f6` clients connect directly to `barricade-server` over RakNet 4 UDP, stream a 13x13 grid (169 chunks) synthesized from `.lotheader`/`.lotpack`/`.tiles`, spawn clothed inside the Muldraugh spawn house, and see each other move in real time. Zero Java exceptions or protocol errors appeared across both client logs in the 9-minute two-player playtest.
- **Seasonal trees and expanded highway streaming `[LIVE-VERIFIED]`:** Seasonal `IsoTree` trunk and canopy records render real trees and bushes across Muldraugh (no green placeholder blobs), and moving chunk-grid streaming (`0x0027` recentering + 512-chunk compressed terrain LRU cache) streams the four-lane Muldraugh highway continuously past `x=10640` with no hard black cutoff wall (`093585d`).
- **Shared doors, appliances, loot tables, and weapon equip `[LIVE-VERIFIED]`:** Single doors sync (`0x00C5`) and persist across restarts. Muldraugh containers roll deterministic vanilla `ItemPickerJava` tables (`194 / 243` spawn-grid containers stocked with `524` items across `300` types; stoves spawn empty; fridges and freezers spawn food only). Stoves toggle from the inventory panel (`0x007A` `ISToggleStoveAction`), timed single-item transfers (`0x0078`) show the vanilla progress bar with anti-dupe reservation locks, and weapons equip into hands and hotbar (`0x0013 Equip`).
- **Live multiplayer chat `[LIVE-VERIFIED]`:** `General` and `Say` messages (`0x0110` / `0x0111`) relay between players with overhead text, range checks, and server-bound author names. `Shout` (`< 60` tiles) and `Whisper` PM rooms (`0x010E` / `0x010F` / `0x0112` / `0x0116`) are `[E2E-VERIFIED]`.
- **Opt-in M3 zombies, first kill, and player death screen (`--zombies`, default off) `[LIVE-VERIFIED]` / `[E2E-VERIFIED]`:** Live testing on `093585d` confirmed deterministic outdoor zombies from `.lotheader` `zombie_intensity` (`512` cap) on Muldraugh yards and highway, a first zombie kill, and the `0x0016 PlayerDeath` summary screen (`"Survived 14m 48s, killed 1 zombie"`). Single-peer ownership, melee/firearm validation (`0x0098` + nested `0x0099..=0x009E`), ammo consumption, PvP/safety flags, and lootable corpses (`0x0083` / `0x0085`) are `[E2E-VERIFIED]`. Two live visual/hit bugs remain open (`PSTZ`/`outfit_id` naked zombies and zombies vanishing on hit).
- **Returning-player resume and `world.barricadedb` v5 `[E2E-VERIFIED]`:** `0x0004 LoadPlayerProfile` reloads saved Build `42.23.0` characters (skipping `0x0005 CreatePlayer`) with case-insensitive profile lookup, valid `12..=20` chunk grid widths, `0x0027 ServerMap` + `0x006E MetaData` on `0x0006 PlayerConnect`, channel-0 ordering for initial `0x00A8 PlayerStats` behind `0x0007 ConnectedPlayer`, and no partial `0x0011 SyncClothing` stripping starter clothes. v5 snapshots also persist stove/light/window state, partial food fractions, character stats, equipment, and optional `CMB1` combat state (corpses, health, ammo, door damage).
- **Multi-channel RakNet delivery (`#5`), windowed `0x002B` (`#6`), and batch `0x0078` (`#7`) `[E2E-VERIFIED]`:** Outgoing packets follow Build `42.23.0` channels `0..14` and reliability modes (verified against 6,775 server packets in the stock M1 capture), `barricade-raknet` separates ordered/sequenced tracking and evicts exhausted retries, `0x002B RequestData` streams 200-part windows with `PartDataACK (type = 4)` up to `50 MiB`, and `0x0078` executes atomic batches up to 64 items across player bags (`0x08`, 8 levels), corpses (`0x01`), and existing vehicle parts (`0x06`/`0x05`) with recursive `extra_data` dictionary remapping.
- **Oven settings, axe-vs-window, and vanilla eat durations `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** Oven settings button (`0x00C6` `stove.setOvenParamsAndToggle`), axe-vs-window hits (`0x0098`/`0x009A` + `0x0089`), passive hunger metabolism + `healthFromFoodTimer` ("Well Fed") in `160 B` `0x00A8`, and vanilla `ISEatFoodAction` eat/drink durations (`4,640 / 9,280 / 13,920 ms` food; `3,420 / 6,840 / 10,260 ms` drinks; `3,200 ms` `popcan`; `9,200 ms` 0-hunger; `EatTime > 0` override) pass automated checks and await live confirmation.
- **Universal item codec, 3D ground items, and session lifecycle `[UNIT-VERIFIED]` `[E2E-VERIFIED]`:** `5,092 / 5,092` non-`Animal` items roundtrip through `0x007D` with `5,093 / 5,093` `WorldDictionary` short-ID parity (`Base.Axe = 4360`, `Base.Bandage = 2689`); multi-part double/garage doors, window smash/glass removal (`0x0059` / `0x0089`), climb/vault relays (`0x0010`..`0x0013`, `0x0057`), 3D ground WorldItems (`0x0081` / `0x0084`, `ContainerId 0x09`), disconnect/shutdown broadcasts (`0x0069`, `0x006C`), FIFO `OnlineId` + `session_generation` fencing, 2 s idle heartbeats, and PowerShell 5.1 ANSI log detection all pass automated checks.

## Known issues and missing features

Summary of current blockers and open work. See [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) for the full P0-P3 tracker with file paths and linter counts.

| Priority | Area | Current state |
| --- | --- | --- |
| **P0** | Security and admin | No Steamworks auth, password verification, `0x0000` Lua checksum, or admin roles/commands (`0x0130` sends default role only). Loopback `-nosteam` only. |
| **P1** | `--zombies` outfits & hit sync (`#14`) | Live playtest on `093585d` found two open bugs: zombies spawn naked in underwear (`PSTZ`/`outfit_id` mismatch) and vanish on melee hit instead of staggering or leaving a visible corpse (`0x009C`/`0x0035`/`0x0032`). |
| **P1** | Remaining live sign-off and `#9` | Invisible trees and the hard black `x=10640` road cutoff wall are fixed live (`093585d`; `#9` stays `[OPEN]` for the dark far chunk edge and minor overlay diffs). Stove Settings dial (`0x00C6`), axe-vs-window (`0x009A`), vanilla eat durations (`4.6–13.9 s`), `#3` returning-player reconnect, `#5`/`#6`/`#7`, and `0x09` ground items remain `[E2E-VERIFIED]` awaiting live check. |
| **P1** | Format and entity gaps | `222 / 1,344` `server-ref` chunks fail strict verifier; `Base.Animal` (`>= 259 B`) and Build 42 `GameEntity` (`0x012D`/`0x012E`), `FluidContainer`, and `Durability` components are unimplemented. |
| **P2** | 100-player scale (`#13`) | Single shared transport forwarder (`mpsc::channel(4096)` in `transport.rs`) can back-pressure under bursts; 2/32/100-player `--release` benchmarks remain `[PENDING]`. |
| **P3** | M3 depth and M4-M5 gameplay | Wounds/bleeding/armor/reload, zombie migration and living-population save, vehicles, construction/barricades, crafting (`0x012D`), utilities, farming, animals, factions, and `mlua` plugins are not implemented yet. |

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

Requires Rust `1.101` or newer and a local Steam installation of Project Zomboid **Build 42.23.0** (`bda9fe80f6`). All `335` offline unit and localhost UDP E2E tests run without game files (`9` local `#[ignore]` tests validate against game files and the local M1 capture).

```sh
git clone https://github.com/xhthc/Barricade.git
cd Barricade
cargo test --workspace --locked
cargo build --release --locked -p barricade-server
```

Run the native Muldraugh server on loopback (add `--zombies` to enable opt-in outdoor zombies and combat in a separate save directory):

```sh
./target/release/barricade-server \
  --bind 127.0.0.1:16261 \
  --game-dir "<path-to-ProjectZomboid>" \
  --save-dir "<save-dir>" \
  --log-level info
```

On Windows, the isolated sandbox launcher starts `barricade-server` and two clean `-nosteam` clients without touching `%USERPROFILE%\Zomboid` (pass `-SandboxDir <sandbox-dir>` to override the local default):

```powershell
.\tools\dev\play-barricade.ps1 -Players 2 -Release -ResetWorld -SandboxDir "<sandbox-dir>"
```

Connect from a stock `42.23.0` client started with `-nosteam` and a disposable `-cachedir` to `127.0.0.1:16261`. Press `Ctrl+C` to flush `world.barricadedb` and shut down cleanly.

## Roadmap

Full subsystem matrix: [docs/ROADMAP.md](docs/ROADMAP.md).

| Milestone | Scope | Status |
| --- | --- | --- |
| **M0** | Six-crate workspace, RakNet 4 UDP transport, capture proxy, Build `42.23.0` login handshake | `[LIVE-VERIFIED]` |
| **M1** | Native Muldraugh v253 chunks, 2-client movement, shared doors, anti-dupe transfers, `world.barricadedb` | `[LIVE-VERIFIED]` |
| **M2** | Universal 5,092-item codec, vanilla loot, appliances, timed actions, chat, ground items, `0x0004` resume, v5 save, multi-channel `#5`, windowed `#6`, batch `#7` | `[LIVE-VERIFIED]` (core, trees, highway streaming) / `[E2E-VERIFIED]` (`#3` resume, `#5`/`#6`/`#7`, stove dial, axe-window, eat durations) |
| **M3** | Opt-in zombies/combat/corpses (`--zombies`), wounds/bleeding/armor/reload, Steam auth, passwords, admin/roles | `[LIVE-VERIFIED]` (outdoor `--zombies` spawn, first kill, `0x0016` death screen) / `[IN-PROGRESS]` (outfits, hit/corpse sync) / `[PLANNED]` (wounds, migration, auth, RBAC) |
| **M4** | Vehicles, building/barricades, crafting (`0x012D`), utilities, erosion, farming, animals, fluids | `[PLANNED]` |
| **M5** | Workshop Lua mod loading, `mlua` server plugin API, 32-player and 100-player load verification | `[PLANNED]` |

## Repository layout and protocol coverage

The workspace is organized into six `barricade-*` crates:

| Crate | Responsibility |
| --- | --- |
| [barricade-core](crates/barricade-core) | Pure domain types: `BuildVersion`, IDs, ticks, coordinates, delivery modes (zero I/O or async) |
| [barricade-raknet](crates/barricade-raknet) | RakNet 4 UDP transport, framing, ACK/NACK, split reassembly, per-peer rate and size limits |
| [barricade-protocol](crates/barricade-protocol) | Bounded Build `42.23.0` wire codecs, 16-class `InventoryItem` encoder, packet registry |
| [barricade-formats](crates/barricade-formats) | `.lotheader`/`.lotpack`/`.tiles` map readers, v253 chunk synthesizer, script and Lua loot parsers |
| [barricade-proxy](crates/barricade-proxy) | Local MITM capture, offline inspector, diffing, and structural Milestone 1 auditor (dev only) |
| [barricade-server](crates/barricade-server) | Fixed-tick authoritative game loop, session lifecycle, timed action queues, combat/zombies, `world.barricadedb` v5 |

**Protocol coverage:** `91 / 306` top-level Build `42.23.0` `0x86` opcodes registered in [crates/barricade-protocol/src/registry.rs](crates/barricade-protocol/src/registry.rs), plus `2` RakVoice (`0x2C` / `0x2D`) negotiation frames and nested `0x0099..=0x009E` combat targets inside `0x0098`.

**Build 42.23.0 Protocol Reference (306 opcodes):** [docs/protocol/README.md](docs/protocol/README.md) documents all 306 game opcodes, packet channels, v253 chunks, player state, inventory codecs, combat, vehicles, and `GameEntity` components.

More docs: [Protocol Reference](docs/protocol/README.md) · [Architecture](docs/ARCHITECTURE.md) · [Capture notes](docs/PROTOCOL.md) · [Known issues](docs/KNOWN_ISSUES.md) · [Status log](docs/STATUS.md) · [Benchmarks](docs/BENCHMARKS.md) · [Changelog](CHANGELOG.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md).

For Q&A, protocol RFCs, and testing notes, join [Welcome Discussion #15](https://github.com/xhthc/Barricade/discussions/15).

## Clean room and license

Barricade is an independent clean-room project with no affiliation with The Indie Stone or Project Zomboid. Project Zomboid is a trademark of The Indie Stone.

Original code in this repository is dual-licensed under [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option. Neither license grants rights to Project Zomboid or its assets.
