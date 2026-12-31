# Project Zomboid Build 42.23.0 Protocol Reference

Independent interoperability documentation for Project Zomboid Build `42.23.0` (`WorldVersion 253`); no game source or assets included.

**Barricade coverage (`bda9fe80f6`):** [154 / 306 top-level opcodes](../../crates/barricade-protocol/src/registry.rs) (50.3%). The count excludes two RakVoice negotiation frames (`0x2C`, `0x2D`) and nested targets `0x0099..=0x009E` inside `0x0098`. Typed `NetTimedAction` handlers cover 53 actions. See [verification status](../STATUS.md) for tested behavior.

TZ-35A adds 26 registry entries: factions (`0x00F5..0x00FE`), trading (`0x0105..0x010A`), residential safehouses (`0x0117..0x011E` and `0x0120`) and `BuildAction` (`0x007B`). `0x011F SafezoneClaim` and the War state machine remain unsupported. `ISMoveablesAction` travels inside `0x007A NetTimedAction`. Placement consumes the item through `0x007E RemoveInventoryItemFromContainer`. The [UDP tests](../STATUS.md#multiplayer-construction-and-characters) cover these paths. `SFH1`, `FAC1`, `BLD1` and `CHR1` are [save tags](../ARCHITECTURE.md#persistence).

This reference covers the wire protocol, map and chunk serialization, player replication, inventory codecs, zombie and combat synchronization, vehicles, utilities, farming, animals, and `GameEntity` components used by Build `42.23.0` clients and dedicated servers.

## Document Index

| # | Document | Contents |
|---|---|---|
| 01 | [01-packet-registry.md](01-packet-registry.md) | All `306` game opcodes (`0x0000..=0x0131`), non-`0x86` RakNet and RakVoice frames (`0x00..=0x2E`), direction, handler mask, reliability, ordering channel, priority, and required capability. |
| 02 | [02-login-and-sessions.md](02-login-and-sessions.md) | RakNet 4 handshake, RakVoice negotiation, `0x0001` Login, Steam authentication boundary, `0x0075` SpawnRegion, `0x002B` RequestData (`IDs 0..5`), `ConnectionDetails`, `WorldDictionary`, `0x0004` LoadPlayerProfile, login queue, `0x0005..=0x0007`, keepalive/clocks/kicks (`0x0064`, `0x0066`, `0x006A`, `0x006C`, `0x0073`), and remote disconnect (`0x0069`, `0x010F`). |
| 03 | [03-world-and-objects.md](03-world-and-objects.md) | `WorldVersion 253` `IsoChunk` uncompressed body, square erosion, square/object bitheaders, factory IDs `0..=41`, `0x00C5 SyncIsoObject` (doors, double/garage doors, stoves, windows, light switches, barricades, generators, hutches, butcher hooks), and static `.tiles`, `.lotheader`, and `.lotpack` formats. |
| 04 | [04-player-state-and-chat.md](04-player-state-and-chat.md) | Character creation and persistence (`0x0004`, `0x0005`, `0x0007`), `Stats` (24 floats), `BodyDamage` (17 `BodyPart` records and `stiffness`), health sync (`0x00A7..=0x00AC`, `0x012A`, `0x0018`), movement (`0x000D`, `0x000E`), visual and climb/vault state (`0x0010..=0x0013`, `0x0057`), live chat (`0x010D..=0x0116`, `0x0124`), `0x00C6` commands, Kahlua tables (`K`/`N`/`P`), factions, safehouses, trading, and roles. |
| 05 | [05-items-and-transactions.md](05-items-and-transactions.md) | All 10 `ContainerID` tags (`0x00..=0x09`), `WorldDictionary` persistence contract, `CompressIdenticalItems`, `InventoryItem` base masks (`H`/`E`) and 16 subclass layouts, `0x0078 ItemTransaction`, and `0x007D..=0x0096` inventory replication. |
| 06 | [06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md) | Zombie authority and sync (`0x002D..=0x0039`), corpses, combat/PvP (`0x0098..=0x00B3`), vehicles (`0x0044..=0x0056`, `VehicleSave253`), barricades and construction, electricity and water utilities, farming (`0x0090`), animals (`0x003A..=0x0043`), `GameEntity` (`0x012D`, `0x012E`), and `FluidContainer`. |

## Wire Notation and Endianness

| Context | Byte Order | Notes |
|---|---|---|
| PZ game frames (`0x86`) and saved `IsoChunk` / `IsoPlayer` / `InventoryItem` blobs | Big-endian (`BE`) | No padding or alignment unless noted. |
| RakNet 4.x datagram 24-bit sequence/index numbers | Little-endian (`LE`) | `u24` wrapping modular arithmetic; other RakNet multi-byte headers are big-endian. |
| Static map files (`.tiles`, `.lotheader`, `.lotpack`) | Little-endian (`LE`) | Signed 32-bit integers (`i32`) unless a field specifies `u8` or `u64`. |

### Primitive Types

| Symbol | Wire Layout | Notes |
|---|---|---|
| `i8`, `i16`, `i32`, `i64` | Signed 1, 2, 4, 8 bytes | Two's complement. |
| `u8`, `u16`, `u32`, `u64` | Unsigned 1, 2, 4, 8 bytes | Bitmasks list least-significant bit as bit `0` (`0x01`). |
| `f32`, `f64` | IEEE-754 binary32 / binary64 | Reject `NaN` and `Inf` in coordinates, angles, timers, and stats. |
| `bool` (`B`) | 1 byte | Emit `0` or `1`; reference readers treat any nonzero byte as `true`. |
| `StringUTF` (`str`, `U`) | `len:i16_be`, `utf8[len]` | Signed `i16` byte length (`0..=32767`), no null terminator. Empty and null strings emit `00 00`. Reject negative lengths and invalid UTF-8. |
| `list8(T)`, `list16(T)`, `list32(T)` | Signed `i8`/`i16`/`i32` count, `T[count]` | Validate `count >= 0` and `count * min_record_size <= remaining` before allocating. |
| `presence(T)` / `?{X}` | `present:bool`, `X` if `present != 0` | `if(cond){X}` has no extra presence byte on the wire. |
| `Tile` (`Q`) | `x:i32, y:i32, z:i8` | 9 bytes. Signed basement levels (`-32..=31`). |
| `XYZ` (`P`) | `x:f32, y:f32, z:f32` | 12 bytes. |
| `RGB` / `RGBA` | 3 or 4 `f32` | `rgb8` is 3 unsigned bytes. Packed unit color byte: `trunc(clamp(v, 0, 1) * 255) - 128` as `i8`; decode `(b + 128) / 255.0`. |
| `CP` (`ConnectionPlayer`) | `i16` | Client-to-server carries local split-screen slot `0..=3`; server-to-client carries server-wide `onlineId` (`0..=1019`, `-1` absent). |
| `OP` (`OnlinePlayer`) | `i16` | Server-wide `onlineId` in both directions. |

## RakNet 4 Envelope Overview

Project Zomboid Build `42.23.0` runs over RakNet 4.x UDP (protocol version `6`, default port `16261`, offline magic `00 FF FF 00 FE FE FE FE FD FD FD FD 12 34 56 78`).

1. **Offline UDP datagrams** (`first_byte < 0x80`): sent directly without frame encapsulation (`0x01`, `0x05..=0x08`, `0x14`, `0x19`, `0x1C`).
2. **Connected UDP datagrams**:
   - `0x80..=0x8F`: Data datagram containing a 24-bit LE sequence number and one or more encapsulated frames. Split frames must be reassembled by `(split_id, split_index, split_count)` before decoding the application payload.
   - `0xC0`: ACK datagram (range-encoded 24-bit LE sequences).
   - `0xA0`: NACK datagram (range-encoded 24-bit LE sequences).
3. **Connected application payload framing**:
   - `0x00`, `0x03`, `0x04`, `0x09`, `0x10`, `0x13`, `0x15`: RakNet connected session control messages.
   - `0x2C`, `0x2D`, `0x2E`: RakVoice channel negotiation and teardown (no `0x86` prefix).
   - `0x86`: Project Zomboid game packet envelope:

```text
+------+----------------+-----------------------+
| 0x86 | packet_id: u16 | payload (0..N bytes)  |
+------+----------------+-----------------------+
  1 B      2 B (BE)         packet-specific
```

Unless stated otherwise, payload offsets in documents `02` through `06` start at byte `0` immediately after the 3-byte `86 <id:u16_be>` header. Per-connection network send and receive buffers hold `1,000,000` bytes; multi-part transfers (`0x002B`) can reassemble larger inner blobs.

## Shared `GameEntity` Component Records

Referenced by [03-world-and-objects.md](03-world-and-objects.md), [05-items-and-transactions.md](05-items-and-transactions.md), and [06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md).

`GameEntity` persistence writes `count:u8` followed by `count` length-delimited `ByteBlock` records:

```text
ByteBlock = byteLength:i32 (>= 2, excludes itself) | componentTypeId:i16 | body[byteLength - 2]
```

Live entity replication uses `0x012D GameEntity` (`EntityPacketType` `1000..=1011`; `1001 = SyncGameEntity`) and `0x012E SyncEntityResource`.

Complete Build `42.23.0` `ComponentType` table (`MAX_ID_INDEX = 27`; IDs `4`, `5`, and `10` are unassigned):

| Short ID | ComponentType | Wire / Persistence Role |
|---:|---|---|
| 0 | `Undefined` | Sentinel; never serialized |
| 1 | `Attributes` | `AttributeContainer` (bitset mode `1` or list mode `8`/`16`); persisted and `0x012D/1001` |
| 2 | `FluidContainer` | Fluid capacity, up to `8` fluid instances, whitelist/blacklist filters, rain catcher; persisted, `0x012D/1001`, `0x00C5` base tail, `0x012E` |
| 3 | `SpriteConfig` | Multi-tile structure configuration; persisted and `0x012D/1001` |
| 6 | `Lua` | Marker only (0-byte payload) |
| 7 | `Parts` | Marker only (0-byte payload) |
| 8 | `Signals` | Marker only (0-byte payload) |
| 9 | `Script` | Entity script identity and version; persisted and `0x012D/1001` |
| 11 | `UiConfig` | UI skin and config reference; persisted and `0x012D/1001` |
| 12 | `CraftLogic` | Crafting station logic; persisted, `0x012D/1001`, handles `1003`/`1005`/`1006` |
| 13 | `FurnaceLogic` | Furnace logic; persisted, `0x012D/1001`, handles `1005`/`1006` |
| 14 | `TestComponent` | Debug marker only (0-byte payload) |
| 15 | `MashingLogic` | Mashing logic; persisted, `0x012D/1001`, handles `1009`/`1010` |
| 16 | `DryingLogic` | Drying logic; persisted, `0x012D/1001`, handles `1005`/`1006` |
| 17 | `MetaTag` | `storedID:i64`; persisted and `0x012D/1001`; triggers client `0x012D/1002` |
| 18 | `Resources` | Workstation resource slots; persisted and `0x012D/1001`; per-slot sync via `0x012E` |
| 19 | `CraftBench` | Workstation recipe tag bindings; persisted and `0x012D/1001` |
| 20 | `CraftRecipe` | Marker only (0-byte payload) |
| 21 | `Durability` | `u16` mask (`0x01` `currentHP:f32`, `0x02` `maxHP:f32`, `0x04` `material:str`); persisted, `0x012D/1001`, `0x00C5` base tail |
| 22 | `DryingCraftLogic` | Persisted (`CraftLogic` + wetness map); empty `1001`; inherits `1003`/`1005`/`1006` |
| 23 | `ContextMenuConfig` | Marker only (0-byte payload) |
| 24 | `SpriteOverlayConfig` | Overlay script and applied style; persisted and `0x012D/1001` |
| 25 | `CraftBenchSounds` | Marker only (0-byte payload) |
| 26 | `WallCoveringConfig` | Wall paint and plaster metadata; persisted and `0x012D/1001` |

## Decoder Safety Requirements

Reference readers do not uniformly reject malformed inputs. Interoperating implementations should enforce:

- Strict signed bounds on every length and count before allocation (`count * min_record_bytes <= remaining`).
- Exact byte consumption on known packet formats and bounded sub-slices for length-prefixed records.
- Finite checks on all floating-point coordinates, speeds, angles, stats, and timers.
- Depth and aggregate entry caps on recursive tables (`K`, `N`, `P`) and nested containers.
- Independent server-side verification of session phase, role capabilities, item ownership, and interaction reach.
