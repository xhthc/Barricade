# Barricade Architecture (Build 42.23.0)

[Build 42.23.0 Protocol Reference (306 opcodes)](protocol/README.md) · [Steam Auth Contract](STEAM_AUTH.md) · [Capture notes](PROTOCOL.md) · [Status log](STATUS.md) · [Known issues](KNOWN_ISSUES.md) · [Roadmap](ROADMAP.md)

**Barricade** is organized as a six-crate Rust workspace (`barricade-*`). Every crate forbids `unsafe` (`unsafe_code = "forbid"`), and non-test code denies `unwrap`, `expect`, and `panic!`.

## Workspace crates

| Crate | Scope | Dependencies boundary |
| --- | --- | --- |
| `barricade-core` | `BuildVersion::PZ_42_23` (`42.23.0`), `PeerId`, `OnlineId`, `ServerTick`, `SquareCoord`, `ChunkCoord`, `CellCoord`, `WorldPos`, delivery modes | Pure Rust types; zero I/O, async, or network dependencies |
| `barricade-raknet` | RakNet 4 UDP server, handshake, 33-byte `UnconnectedPong`, reliability/ACK/NACK, separated ordered/sequenced channels, retry eviction, split reassembly, per-peer rate and size caps | `tokio`, `bytes`, `barricade-core` |
| `barricade-protocol` | Bounded wire reader/writer, `PacketRegistry` (`108 / 306` top-level `0x86` opcodes + `2` RakVoice frames + nested `0x0099..=0x009E`), `26` typed `NetTimedAction` codecs, 16-class recursive `InventoryItem` codec, auth/checksum/RBAC (`0x0000`, `0x0130`, `0x0071`, `0x00E7..=0x00EA`, `0x00DF`), `0x00B4 WorldSound`, and combat/medical/house/zombie codecs | Pure codecs; zero `barricade-formats` or I/O dependencies |
| `barricade-formats` | `.lotheader` / `.lotpack` / `.tiles` parsers, modular `chunk/` (`mod`, `loader`, `synth`, `verify`) v253 synthesizer (`0` `panic-reachable-from-pub`), `SandboxOptions` (`269` keys, `5` presets), `ItemCatalog` (`5,093` items), `LootTables` (`1,420` procedural / `1,715` rooms), `OutfitCatalog` (`409` outfits / `1,495` GUIDs), `CraftRecipeCatalog` (`965` recipes), `VehicleCatalog` (`241` vehicles + 11 physics fields), `CharacterCatalog` (`25` occupations, `97` traits, `24` skillbooks, `35` perks), `MapZoneCatalog` (`37,316` Muldraugh zones / `9,686` `ParkingStall`) + `VehicleZoneDistributions` (`55` tables), `EntityBuildCatalog` (`219` `BuildRecipe` entities), spawnpoints | File parsing and synthesis; zero networking |
| `barricade-proxy` | Development-only local MITM relay, `.barricadecap` recorder, offline inspector, capture diffing, structural Milestone 1 auditor (`0x007D`/`0x007E`), and headless multi-player `bench` driver | Never required to run the server |
| `barricade-server` | Fixed-tick authoritative engine (`20 Hz` default), `auth/` (`accounts.barricadedb` PBKDF2, offline CLI, fail-closed `SteamTicketVerifier` boundary), `runtime/` (direct per-peer bounded FIFO queues, spatial resident index, config, rate limiting), `handler/` (`auth`, `admin`, `chunks`, `player_actions/`, `house_actions/`, `simulation/`, `player_sync`, `world_objects`, `chat`, `notices`, `delivery`), `simulation/` (`combat`, `combat_armor`, `zombies`), `WorldState`, atomic `world.barricadedb` v5 storage | Orchestrates `barricade-raknet`, `barricade-protocol`, and `barricade-formats` |

## World coordinates

- **Chunk:** 8x8 squares (`CHUNK_SIZE_SQUARES = 8`).
- **Cell:** 32x32 chunks, or 256x256 squares (`CHUNKS_PER_CELL = 32`).
- **Z levels:** `-32` through `31` (Build 42 extended height range).
- Coordinate conversions in `SquareCoord` and `ChunkCoord` use Euclidean division: square `(-1, 256)` belongs to chunk `(-1, 32)` and cell `(-1, 1)`.
- Connected clients negotiate `chunk_grid_width` in `12..=20` (`13` default); crossing an 8-tile chunk boundary refreshes `0x0027 ServerMap` and spatial subscriptions.

## Runtime data flow

```text
Stock PZ 42.23.0 Client (UDP)
            │
            ▼
┌────────────────────────┐  PeerEvent / OutboundPacket (bytes::Bytes + reliability + ch 0..14)
│    barricade-raknet    │  UDP framing, MTU 1400, ACK/NACK, split reassembly, rate limits
└───────────┬────────────┘
            │
            ▼
┌────────────────────────┐  PacketRegistry::validate_incoming (direction, auth stage, max bytes)
│   barricade-protocol   │  Bounded codecs (108 top-level opcodes + 0x2C/0x2D + 0x0099..0x009E)
└───────────┬────────────┘
            │
            ▼
┌────────────────────────┐  Fixed-tick authoritative loop (20 Hz default)
│    barricade-server    │  auth/ · runtime/ (direct FIFO) · handler/ · simulation/ · WorldState
└──────┬──────────┬──────┘
       │          │
       ▼          ▼
barricade-formats  world.barricadedb v5 + accounts.barricadedb
(Muldraugh         (blocking pool atomic lock + temp + rename,
 .lotpack,          CRC-32, WorldDictionary, PBKDF2 accounts/roles,
 .tiles,            doors, interactables, items, profiles +
 scripts,           IsoPlayer.save, corpses, curtains,
 Lua loot/zones)    barricades, trees, survival)
```

1. **Startup:** `barricade-server` validates the fail-closed Steam/NoSteam bind policy before opening sockets or account locks, then loads `ServerConfig` and `accounts.barricadedb` on the blocking thread pool. With `--game-dir`, `barricade-formats` parses `516` `.tiles` sheets (`60,779` sprites), `1,420` procedural + `1,715` room Lua loot tables, `1,004` item script files (`5,093` items in stock Build `42.23.0` Java `HashMap` bucket order), `409` vanilla outfits (`1,495` clothing GUIDs via `OutfitCatalog`), `269` `SandboxOptions` across `5` vanilla presets, and Muldraugh spawnpoints once into memory. (`CraftRecipeCatalog`, `VehicleCatalog`, `CharacterCatalog`, `MapZoneCatalog`, `VehicleZoneDistributions`, and `EntityBuildCatalog` are ready in `barricade-formats` for Sprint 11 / Wave 4 server hookups.)
2. **Ingress validation, auth/RBAC, and direct per-peer delivery:** `barricade-raknet` enforces per-peer MTU, split limits (`1 MiB` max), connection caps, retry eviction, and idle timeouts before delivering reassembled payloads. `barricade-server` applies per-peer token-bucket rate limiting (`512` pkt/s default, burst `512`, `20` strikes disconnect), validates packets via `PacketRegistry::validate_incoming` (`PreAuthAllowed` -> `AuthenticatedOnly` -> `InWorldOnly`), verifies account passwords off-tick (`100k` PBKDF2 worker pool), enforces optional `0x0000` checksum pins and `0x0130` RBAC capabilities (`handler/admin.rs`), and sends outbound frames through direct per-peer bounded FIFO queues (`runtime/engine/direct.rs` + `outlet.rs`) across Build `42.23.0` channels `0..14`. `0x002B RequestData` streams shared 200-part windows gated by `PartDataACK (type = 4)` up to `50 MiB`.
3. **Chunk synthesis and loot:** On `0x0029 RequestZipList`, `handler/chunks.rs` schedules per-peer chunk queues (16 per peer / 64 total per tick) backed by a 512-entry compressed terrain LRU cache and `NativeMapChunkProvider` (16-cell LRU). Synthesis (`chunk/synth.rs`) extracts doors, windows, stoves, light switches, containers, per-square rooms, and `zombie_intensity`, rolls deterministic vanilla `ItemPickerJava` loot once per chunk, and replies `SameOnServer` when client CRC-32 matches.
4. **Timed actions, batch transfers, and survival/combat:** `0x0078` reserves and commits atomic batches of up to 64 distinct items across player inventories, nested bags (`0x08`, 8 levels), corpses (`0x01`), and existing vehicle parts (`0x06`/`0x05`). `0x007A` schedules `26` typed actions covering doors/windows/appliances, eating/drinking, hotbar Back/Belt attach, first aid (`ISApplyBandage`, `ISDisinfect`, `ISRemoveGlass`, `ISStitch`), curtains/sheets/ropes, 4-plank barricades, native tree felling, reading, pills, water, rest, and clothing; `0x00C6` handles stove button commands. When `--zombies` is enabled, `handler/simulation/{zombies,combat,combat_sounds,zombie_hearing}.rs` and `simulation/{combat,combat_armor,zombies}.rs` manage outdoor spawns, single-peer ownership, `3 s` stationary keepalive, `OutfitCatalog` clothed corpses, 14-item clothing armor defense (`0x009F`/`0x0095`), `0x00B4 WorldSound`, hit/ammo/door-thump validation, and lootable corpses.
5. **Session lifecycle and character resume:** Returning players reload saved slot `0` characters via `0x0004 LoadPlayerProfile` (case-insensitive profile lookup) and skip `0x0005 CreatePlayer`; `0x0006 PlayerConnect` emits `0x0027 ServerMap`, `0x006E MetaData`, channel-0-ordered initial `0x00A8 PlayerStats` behind `0x0007 ConnectedPlayer`, full starter + worn clothing, and persisted hotbar/backpack state. Disconnecting `InWorld` peers trigger `0x0069 PlayerTimeout` and `0x010F PlayerLeaveChat`, FIFO `OnlineId` + `session_generation` fencing, and zombie ownership handoff.

## Persistence (`world.barricadedb` v5)

- Binary file header (`24` bytes): magic `BARRDB01`, format version `5`, target `BuildVersion` (`42.23.0`), payload length, and IEEE CRC-32.
- Atomic writes run off the async runtime thread using an OS file lock (`world.barricadedb.lock`), temp file (`world.barricadedb.tmp`), and replace. Corrupt snapshots or mismatched `world_name` halt startup instead of silently wiping state.
- Persists `world_name`, `world_seed`, `tick`, `doors`, `stoves`, `light_switches`, `windows`, `profiles` (case-insensitive key -> canonical username, last position, health, offline inventory, and bounded `IsoPlayer.save` character blob with stats/equipment/worn items/hotbar/injuries), `items` (including remaining `food_fraction` and bag/body/vehicle tags), `seeded_loot_chunks`, and `WorldDictionary` (`full_type -> i16`, `next_dict_info_id`, tombstones).
- Backward-compatible reader loads v1–v4 snapshots and upgrades to v5 on save. Optional `CMB1` (`6ee1249`) and `WV21` (`78fb93f`) tails store corpse slots, player health, weapon ammo, door damage, curtains/sheets/ropes, barricades, felled trees, and survival state; snapshots written with these tails cannot be read by older pre-TZ-19 servers.
- Default autosave runs every 60 seconds (`autosave_interval_secs = 0` limits saves to graceful shutdown); shutdown waits for any active autosave before flushing the final snapshot.

## Security invariants and current gaps

- All network input is untrusted: lengths, collection counts, float finiteness, coordinates (`z` in `-32..=31`), container ownership and bag ancestry, interaction reach, zombie ownership, attack intervals, PvP/safety flags, and chat author binding are checked server-side.
- `strict_unknown_packets` defaults to `false` (discovery mode logs unknown `0x86` opcodes without dispatching them).
- **Implemented (`ae438f3`):** fail-closed non-loopback `-nosteam` guard, `AuthProvider` / `SteamTicketVerifier` contract ([STEAM_AUTH.md](STEAM_AUTH.md)), `100k` PBKDF2-HMAC-SHA256 `accounts.barricadedb` + offline CLI, `0x0000` checksum pins, and typed `0x0130` RBAC enforcement (`0x0071`/`0x00E7..=0x00EA`/`0x00DF`).
- **Not implemented yet:** live Valve `SteamGameServer` SDK backend (`#1`), wire transport encryption, extended admin UI commands, and full movement collision/speed bounds. Keep `bind_addr` on loopback (`127.0.0.1`) until live Steam authentication lands.

## Verification baseline

- `464` default unit and headless UDP E2E tests pass via `cargo nextest run --workspace --locked` without game files (`0` failing doctests).
- `24` `#[ignore]` local Build `42.23.0` / M1 capture tests verify all `5,092` non-`Animal` items, `5,093` `WorldDictionary` IDs, `409` vanilla outfits (`1,495` GUIDs), `965` `craftRecipe` definitions, `241` extended vanilla vehicles, `25` occupations / `97` traits / `24` skillbook series / `35` perks, `37,316` Muldraugh map zones (`9,686` `ParkingStall`) + `55` `VehicleZoneDefinition` tables, `219` `BuildRecipe` entities, `269` `SandboxOptions` across `5` presets, `169 / 169` Muldraugh chunks, 4-town spawn grids, `1,122` real `server-ref` chunks, `0` static overlay grouping diffs across `1,219` `server-ref` chunks (`78,008` squares), native zombie/corpse/armor/door/tree E2E flows, and `6,775` stock M1 server packet deliveries.
- Static checks: `korsai 0.24.0` (`375` stored / `374` active baselined findings, down from `482`, `0` new, `0` unused notes; `0` `panic-reachable-from-pub` in `barricade-formats`) and `deslop-please` (`41` allow entries, down from `70`, `0` new; `0` module cycles, `0` `long-file`, `0` `wide-directory` across all 6 crates).
- See [protocol/README.md](protocol/README.md) for the complete 306-opcode reference, [STEAM_AUTH.md](STEAM_AUTH.md) for the Steam adapter contract, [PROTOCOL.md](PROTOCOL.md) for capture notes, and [STATUS.md](STATUS.md) for verification logs.
