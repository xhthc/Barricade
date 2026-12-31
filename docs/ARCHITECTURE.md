# Barricade architecture

Project Zomboid `42.23.0 bda9fe80f6`, `WorldVersion 253`. [Protocol reference](protocol/README.md) · [Steam authentication](STEAM_AUTH.md) · [Capture notes](PROTOCOL.md) · [Verification log](STATUS.md) · [Known issues](KNOWN_ISSUES.md) · [Roadmap](ROADMAP.md)

## Workspace crates

The [workspace](../Cargo.toml) forbids `unsafe` in all six crates. Production code denies `unwrap`, `expect` and `panic!`. The server runs independently of the development proxy.

| Crate | Responsibility | Workspace dependencies |
| --- | --- | --- |
| [barricade-core](../crates/barricade-core/src) | Build version, IDs, ticks, coordinates and delivery modes. No I/O. | None |
| [barricade-raknet](../crates/barricade-raknet/src) | RakNet 4 handshake, UDP framing, MTU coalescing, ACK/NACK, retries, split reassembly and per-peer limits | `core` |
| [barricade-protocol](../crates/barricade-protocol/src) | Bounded game codecs, packet registry, typed actions and recursive 16-class item encoding | `core` |
| [barricade-formats](../crates/barricade-formats/src) | Map and script readers, v253 chunk synthesis, catalogs and sandbox presets | `core` |
| [barricade-proxy](../crates/barricade-proxy/src) | Local relay, private `.barricadecap` files, offline inspection, capture comparison, M1 audit and load tests | `core`, `raknet` |
| [barricade-server](../crates/barricade-server/src) | Login, fixed-tick simulation, player sessions, action validation and snapshots | `core`, `raknet`, `protocol`, `formats` |

## Runtime data flow

```text
Stock client (RakNet 4 UDP)
    ↕  datagrams, sequence numbers and ACK/NACK
barricade-raknet   server.rs: socket and fair flushing
                   server/session.rs: per-peer frames, ordering and retries
    ↕  PeerEvent / OutboundPacket
barricade-server   runtime/engine.rs: tick, limits and dispatch
    ├─ barricade-protocol: registry and bounded codecs
    ├─ runtime/session.rs: player identity and login stage
    ├─ auth/: local accounts, roles and Steam provider contract
    ├─ handler/ and simulation/: actions and world updates
    └─ WorldState: map changes, inventories, profiles and snapshots
         ├─ barricade-formats: local map, loot and scripts
         └─ storage.rs: world.barricadedb
```

### Startup and admission

`main.rs` loads TOML and applies CLI overrides. The [engine](../crates/barricade-server/src/runtime/engine.rs) checks the Steam and bind policy before opening the UDP listener. With `--steam-auth-required`, the missing Valve adapter returns `SteamAuthNotConfigured`. Without Steam, a non-loopback bind requires the explicit CLI override. Use `127.0.0.1:16261` for tests. The stock transport is unencrypted ([#1](https://github.com/xhthc/Barricade/issues/1)).

World loading and file writes use the blocking pool. Account workers check the stock client credential against `accounts.barricadedb` using 100,000 rounds of PBKDF2-HMAC-SHA256. `Open`, `AutoCreate` and `Whitelist` govern enrollment. `--admin-users` can promote a named, credential-verified account. Guests cannot receive that role. The server checks optional `0x0000` checksum pins during bootstrap and gates commands by role (`0x0130`). See [local administrator setup](../SECURITY.md#local-administrators).

The [packet registry](../crates/barricade-protocol/src/registry.rs) validates direction, session stage and payload bounds. It registers `154 / 306` top-level `0x86` opcodes (50.3%). RakVoice `0x2C`/`0x2D` and combat targets `0x0099..=0x009E` inside `0x0098` are outside that count. `strict_unknown_packets` defaults to `false`: the server logs unknown opcodes without dispatching them. The default packet limit is 512 per second per peer, with a burst of 512 and disconnect after 20 strikes.

### Sessions and delivery

`0x002B RequestData` sends windows of 200 parts, up to 50 MiB per resource. `PartDataACK` (type 4) advances the window. Returning players use `0x0004 LoadPlayerProfile` to restore slot 0 and skip `0x0005 CreatePlayer`. On `0x0006`, the server sends `0x0027 ServerMap` and `0x006E MetaData`. Channel 0 orders the initial `0x00A8` stats behind `0x0007 ConnectedPlayer`. Disconnects trigger chat departure, timeout broadcasts and zombie ownership transfer. Session generations distinguish recycled `OnlineId` values.

[Direct delivery](../crates/barricade-server/src/runtime/engine/direct.rs) uses a bounded FIFO per peer. [RakNet sessions](../crates/barricade-raknet/src/server/session.rs) pack frames for one peer up to the negotiated MTU. `ReliableOrdered` and sequenced traffic have separate tracking. An ACK covers a datagram; retries carry only reliable frames. The [socket loop](../crates/barricade-raknet/src/server.rs) rotates between peers so chunk bursts cannot monopolize a flush. Game traffic uses channels `0..14`.

Spatial subscriptions limit recipients. With 100 bots in one area each movement still has up to 99 recipients. Coalescing reduced datagrams per second from 80,470.6 to 20,832.8 in the 15-second steady run. See the [A/B measurements and limits](BENCHMARKS.md).

The [benchmark client](../crates/barricade-proxy/src/bench) injects loss and jitter independently on transmit and receive. Each bot has a deterministic schedule and bounded delay queues. `--sample-interval-secs` enables process sampling for the [32-bot soak and WAN tests](BENCHMARKS.md#32-bot-soak-and-wan-impairment). The server uses its normal transport in both runs.

## World coordinates and chunks

A chunk covers 8×8 squares. A cell spans 32×32 chunks (256×256 squares). Levels range from `-32` to `31`. Euclidean division puts square `(-1, 256)` in chunk `(-1, 32)` and cell `(-1, 1)`.

The client negotiates `chunk_grid_width` in `12..=20` (default 13). Crossing a chunk boundary refreshes `0x0027` and subscriptions. [Chunk requests](../crates/barricade-server/src/handler/chunks.rs) (`0x0029`) share a budget of 64 chunks per tick, at most 16 per peer. A 512-entry LRU caches compressed terrain. Matching CRC-32 values yield `SameOnServer` replies. Mutable objects sync separately.

With `--game-dir`, the native map provider reads `.lotheader`, `.lotpack` and `.tiles`. The [synthesizer](../crates/barricade-formats/src/chunk/synth.rs) builds v253 squares with trees, doors, windows, appliances, light switches and containers. Loot rolls use room and container data once per seeded chunk. Class-29 streetlight records carry an active fixed switch; the client decides when to draw light based on time and power.

### Build 42.23.0 catalogs `[UNIT-VERIFIED]`

These are parser results. The server uses selected entries for gameplay; a catalog count alone says nothing about how many recipes, vehicles or entities a player can use.

| Data | Installed definitions |
| --- | --- |
| Tiles, `ItemCatalog`, `LootTables` | 516 tilesets, 60,779 sprites, 5,093 items, 1,420 procedural tables and 1,715 room mappings. The item codec handles 5,092 non-`Animal` items. |
| `OutfitCatalog` | 409 outfits and 1,495 clothing GUIDs |
| `CraftRecipeCatalog`, `EntityBuildCatalog` | 965 recipes and 219 `BuildRecipe` entities |
| `VehicleCatalog`, `VehicleZoneDistributions` | 241 vehicles and 55 distribution tables |
| `CharacterCatalog` | 25 occupations, 97 traits, 24 skillbook series and 35 perks |
| `RadioCatalog` | 18 static channels plus dynamic AEBS (`EMRG-711984`), 1,123 broadcasts and 13,166 lines. Life and Living TV has 61 broadcasts, 25 with XP or recipe codes. |
| `FluidCatalog` | 61 fluids, RGB values for 61/61, 10 poisonous and 20 alcoholic |
| `MapZoneCatalog` | 37,316 Muldraugh zones including 9,686 parking stalls |
| `SandboxOptions` | 269/269 settings and five presets. Overrides apply in order: `SandboxVars.lua`, `sandbox.toml`, then `[sandbox]` in the server config. |

## Actions and simulation

The default clock runs at 20 Hz. `0x0078` reserves and revalidates batches of up to 64 items. It checks ownership, reach, bag ancestry and capacity for player bags (`0x08`, eight levels), corpses (`0x01`), direct vehicle parts (`0x06`) and bags inside parts (`0x05`). Cancellation and disconnect release reservations.

The [packet codecs](../crates/barricade-protocol/src/packets) support 53 named `NetTimedAction` requests (`0x007A`). `handler/house_actions/` covers curtains, barricades, tree chopping and survival. `handler/player_actions/` validates firearms, crafting, oven heat, treatment and fitness. The 3D bandage projection uses `0x0011`; exercise XP uses `0x00AC`. Foraging (`0x001E..0x0020`) checks the shared pool before granting an item and XP.

### Player and world state

The [UDP scenarios](STATUS.md#multiplayer-construction-and-characters) cover selected paths through these systems.

- Safehouse claims (`0x0117..0x011E`, `0x0120`) use map bounds and a residential room allowlist. The server checks membership on entry, container access and transfer commit. Factions (`0x00F5..0x00FE`) bind invites, tags, colors, private chat and PvP preferences to authenticated players.
- [Trade offers](../crates/barricade-server/src/handler/player_actions/trading.rs) (`0x0105..0x010A`) reserve direct inventory items. Changes clear both seals. After both players seal, either can finalize. The server checks session generations, reach and ownership and encodes both sets of updates before the atomic swap. Cancel or disconnect releases reservations. Nonempty bags fail validation.
- [Construction](../crates/barricade-server/src/handler/house_actions/construction.rs) uses `0x007B BuildAction` and `EntityBuildCatalog` for recipe, skill and material checks. Zombies can destroy a built `LogWall`. `ISMoveablesAction` uses `0x007A` for single-tile pickup and placement; `0x007E` removes the consumed inventory item. The server rejects recipes requiring rain collector fluid state.
- [Character state](../crates/barricade-server/src/world/survival.rs) uses `CharacterCatalog` to validate occupations and traits. Dextrous and All Thumbs scale transfer time by 0.5× and 2×. Organized and Disorganized affect capacity, `FastLearner` affects XP, and Thick Skinned and Thin Skinned affect injury avoidance. The server tracks calories, weight, wetness and clothing insulation. The cold-rain test compares two outfits under a simplified heat model.

### Zombies and vehicles

`--zombies` enables the [population director](../crates/barricade-server/src/simulation/population/mod.rs). It tracks virtual counts by cell, chunk and room, brings nearby zombies into the active set (default cap 512) and updates migration and respawn. Each active zombie has at most one client owner. Combat checks equipment, range, ammo, cooldown and PvP policy. `0x00B4 WorldSound` supplies hearing events. Virtual counts do not preserve individual health and outfits.

Vehicles load by default with a local catalog. `--no-vehicles` disables the fleet without deleting it. The server checks driver authority, time, motion and wheel bounds. The installed part item supplies cargo and fuel capacity. Timed actions operate doors. `0x00C6` commands control the horn, siren and lightbar. Collision simulation and towing remain open.

## Persistence

[Storage](../crates/barricade-server/src/storage.rs) writes a 24-byte header with `BARRDB01`, format version 5, target build, payload length and IEEE CRC-32. The writer holds `world.barricadedb.lock`, writes `world.barricadedb.tmp` and replaces `world.barricadedb` by same-directory rename. A corrupt file or mismatched `world_name` stops startup. Autosave defaults to 60 seconds. Setting `autosave_interval_secs = 0` leaves the final graceful-shutdown save enabled.

The [snapshot reader](../crates/barricade-server/src/world/snapshot.rs) accepts v1–v4 and writes v5 on the next save. The payload retains the seed, tick, seeded loot, objects, item locations, food fractions, dictionary IDs and tombstones. Profiles include the bounded `IsoPlayer.save` blob, position, stats, wounds and equipment. Optional blocks extend the format:

| Tag | State |
| --- | --- |
| `CMB1` | Corpse slots, health, ammunition and door damage |
| `WV21`, `NCR1` | House and survival state, sheets, ropes, barricades, felled trees and native curtains |
| `OWV1`, `ITV1` | Outfit items and item appearance overrides |
| `W3LF`, `COOK` | Generators, firearm state, infection and cooking |
| `VEH6` | Vehicles, cargo references, fuel, doors, windows, keys, siren and lightbar modes. The reader also accepts `VEH4` and `VEH5`. Occupants and driver authority are transient. |
| `ZPOP`, `FOR1` | Virtual population and foraging depletion/refill state |
| `SFH1`, `FAC1` | Residential claims, membership, factions and preferences |
| `BLD1` | Built structures, removed objects and moved furniture |
| `CHR1` | Optional suffix in the survival record: occupation, traits, perk boosts, weight, temperature, wetness and cold symptoms |

Back up the save directory before changing versions. Older binaries cannot read newer blocks even when the file header still says v5. Account verifiers, roles and bans live separately in `accounts.barricadedb`.

## Verification baseline

`668` tests passed across 32 binaries: `621` offline, `47` serial native `#[ignore]` checks with `PZ_GAME_DIR` and `BARRICADE_SANDBOX_DIR`. All six crates have 0 `unsafe` blocks and 0 crate or module cycles. `korsai`: 347 baselined, 0 new, 0 notes. `deslop-please`: 30 allowed, `ok`, 0 `long-file` and 0 `wide-directory`. See [commands](../CONTRIBUTING.md) and [remaining authority checks](KNOWN_ISSUES.md).
