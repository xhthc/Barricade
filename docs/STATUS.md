# Status and Verification Log (Project Zomboid Build 42.23.0)

Current baseline: `v0.1.0-prealpha` (`main`, TZ-17A).
- **Protocol coverage:** `81 / 306` Build `42.23.0` `0x86` opcodes registered in `crates/barricade-protocol/src/registry.rs`, plus `2` RakVoice (`0x2C` / `0x2D`) frames.
- **Automated tests:** `268` default tests (`cargo nextest run --workspace --locked`) and `4` ignored checks that require local game data.

## Completed milestones

### Sprint 0: workspace and transport foundation

- [x] **TZ-01 (`cd1e439`):** archive the Build `42.22.2` prototype (`archive/b42.22-proto`), create the six-crate workspace, define domain and transport contracts, and add CLI and CI checks.
- [x] **TZ-02 (`80b046c`):** merge the RakNet 4 UDP transport and capture proxy into `main`.
- [x] **TZ-03 (`f7e8fa2`):** add bounded wire codec, packet registry, per-peer limits, session and world state, and fixed-timestep server loop.
- [x] **TZ-04 (`8c75eb4`):** wire `barricade-server` to `RakNetServer` over UDP with localhost tests for handshakes, fragmentation, reconnects, admission limits, rate limits, and shutdown.
- [x] **TZ-05B (`2cec2ab`):** add isolated clean Build `42.23.0` sandbox and PowerShell launch scripts.
- [x] **TZ-06 (`0cc7d8a`):** add server-owned doors, item transfers, player profiles, and atomic world snapshots (`world.barricadedb`).

### Milestone 0: stock capture and login

- [x] Capture a local stock `42.23.0` client and reference server through `barricade-proxy` (both directions). Phase 1 codecs reproduced all 211 matching application messages byte for byte. Captures stay outside git.
- [x] **TZ-07 (`2b2bc35`):** merge the 33-byte `UnconnectedPong` fix, capture inspector, and [Build 42.23.0 protocol specification](PROTOCOL.md).
- [x] **TZ-08 (`06a8f24`):** implement RakVoice negotiation, Login, SpawnRegion, RequestData, new-character profile lookup, queue admission, radio, fishing, and clock messages.

### Milestone 1: persistent native Muldraugh multiplayer

- [x] **TZ-09 / TZ-09B (`4976746`):** merge native `.lotheader` / `.lotpack` / `.tiles` map loader, interactive `WorldVersion 253` chunk serialization, RakNet burst handling, and shutdown flush.
- [x] **TZ-10 (`1efe4ff`):** stream 13x13 v253 chunks, spawn clothed characters, announce players in both directions, relay movement, and handle single doors and single-item transfers.
- [x] **TZ-11 (`30f30bd`):** integrate native Muldraugh, register doors and containers, verify 2 stock clients live in Muldraugh (`38.78 MiB` private / `42.80 MiB` working set / `54.08 MiB` peak in debug build) with restart persistence.

### Milestone 2 (core): all-items codec, vanilla loot, appliances, timed actions, chat, ground items

- [x] **TZ-12 / TZ-12B (`0502f7f`):** merge `play-barricade.ps1` sandbox launcher, full `5,093`-item Build `42.23.0` schema, vanilla Lua loot tables (`1,420` procedural / `1,715` rooms), and `.lotheader` room extraction.
- [x] **TZ-13 (`6287121`):** add 16-class `InventoryItem` wire codec with 1:1 `WorldDictionary` parity (`0x002B/0` <-> `0x007D`), deterministic Muldraugh loot spawning, and `world.barricadedb` v3 (`world_seed` + `seeded_loot_chunks`).
- [x] **TZ-14A (`8077a59`):** fix all TZ-SPEC-02 P0/P1 item codec defects across `5,092 / 5,092` non-`Animal` items (`0` `ItemVisual` NPE traps, `Base.Animal` excluded and rejected without `>= 259 B` blob), match stock Java `HashMap` bucket order (`Base.Axe = 4360`, `Base.Bandage = 2689`), add `0x0069 PlayerTimeout`, `0x006C ServerQuit`, `0x010F PlayerLeaveChat`, FIFO `OnlineId` + `session_generation`, 2-second idle `0x000D` heartbeat, `world.barricadedb` v4 (`WorldDictionary` persistence), `MuscleStrainFactor = "1.0"`, `player_trailer` 3 B fix, and exact per-square `room_name_for_square`.
- [x] **TZ-14B (`c884cab`):** block `other` loot fallback on 15 specialized appliance/storage container types and apply authentic `ItemPickerJava` roll modifiers (`VANILLA_LOOT_MODIFIER = 0.6`), serialize interactive `IsoStove` (`16`), `IsoLightSwitch` (`29`), and multi-part `DoubleDoor` / `GarageDoor` (`+2/+4/+8` open offsets), implement tick-driven timed `0x0078` transfers + `reserved_items` anti-dupe lock and `0x007A` / `0x0079` timed action scheduler (8 core actions), fix `0x00C5` Door offsets + garage `hasParts` (`65 B` / `77 B`) + `Stove` / `Window` / `LightSwitch` sync, add `0x0010`..`0x0013` + `0x0057` climb/vault relays, `0x0080` / `0x0088` / `0x00A8` food/stats sync, live chat (`0x010E`..`0x0116`), and 3D ground WorldItems (`0x0081` / `0x0084` + `ContainerId` `0x01` / `0x02` / `0x09`).
- [x] **TZ-SHIP-01 (`[UNIT-VERIFIED]` / `[E2E-VERIFIED]`):** sanitize all hardcoded drive paths from local tests and `tools/dev/*.ps1`, disable raw ANSI escapes on legacy Windows PowerShell 5.1 consoles (`main.rs`), replace `jumbo_tree_01_0` (`0x001C1800`) placeholders with deterministic seasonal `IsoTree` sprites (`0` placeholders across `169 / 169` Muldraugh chunks), handle inbound `C->S 0x00C5` for `IsoStove` (`0..=500` temp, `secondsTimer >= 0`), `IsoLightSwitch`, and `IsoWindow`, register and wire `0x0059 SmashWindow` + `0x0089 AddBrokenGlass` (`66 / 306` opcodes), emit `healthFromFoodTimer > 0.0` in `160 B` `0x00A8 PlayerStats` when eating lowers hunger `<= 0.15`, and attach 3 cropped live screenshots to `README.md` and `README_RU.md`.

### TZ-17A: character resume and zombie authority

- `handler/mod.rs` dispatches packets to eight modules. `world/snapshot.rs` validates the snapshot payload. `storage.rs` handles the file header, checksum and atomic replacement. Server startup and file writes run on the blocking pool. Shutdown waits for any autosave before writing the last snapshot.
- The server answers `0x0074` before login, sends `0x0066` for admission failures and `0x0073` for policy kicks, and relays `0x000E` on sequenced channel 5. `server_name` appears in the startup log and the `PublicName` option in `0x002B/0`. Loading a native map now requires readable loot tables.
- Server ticks increase hunger by `1/3600` per simulated second and reduce `healthFromFoodTimer` by 60 units per second, bounded to `0..4800`. These rates are Barricade defaults. The owner receives changed `0x00A8` stats every ten seconds, on eating, and when the timer expires.
- `zombies_enabled` defaults to `false`. With it enabled, `ChunkProvider::zombie_spawns` supplies explicit placements to `ZombieAuthorityManager::spawn_zombie`. The server assigns one owner per relevant zombie, rejects simulation from other peers and reassigns on disconnect. `0x0033` requests return up to 300 distinct snapshots per peer per tick. The server controls outfits and health. The registry covers `0x002D`–`0x0034` and `0x0036`–`0x0039`.
- Local UDP tests use a synthetic chunk and inject `ZombieEvent::Slow` and `ZombieEvent::Died` through `BoundServer::zombie_events`. Only the former owner can submit the corpse pose (`0x0039`) during the five-second ID quarantine. Native `zombie_intensity`, combat resolution and `0x0035 ZombieDeath` remain open for Sprint 9. No stock client was launched for TZ-17A.

## Persistence behavior (`world.barricadedb` v5)

`barricade-server` writes `<save-dir>/world.barricadedb` every 60 seconds (`autosave_interval_secs = 0` for shutdown only) and on graceful shutdown. Startup halts if the snapshot is corrupt or its `world_name` differs from configuration.

The v5 reader accepts v1–v4 snapshots. Saving upgrades the file to v5. It retains the world seed, seeded loot chunks, dictionary IDs and tombstones, doors, item locations and profiles. It also stores stove settings, light switches, window damage and glass, remaining food fractions, character stats, equipped and worn items, and a bounded `IsoPlayer.save` blob.

For a returning Barricade v253 character ([#3](https://github.com/xhthc/Barricade/issues/3)), `0x0004` returns slot 0, then answers the client's slot 1 query with `00 01`. The client skips `0x0005` and receives inventory, equipment and stats on world entry. Checkpoints retain the 17 variable-length body parts and XP records when position or nutrition changes. The server rebinds the descriptor and reserved starter item IDs to the current `OnlineId`.

Fresh and legacy profiles without a blob use character creation. An unsupported or invalid saved character stops that login and preserves the previous snapshot. Profiles are keyed by username; password verification is still absent.

## Live playtest audit log

### TZ-14B two-client live playtest audit (2026-12-30, 09:58-10:09 local)

Two unmodified Build `42.23.0 bda9fe80f6` clients (`client-p1`, `client-p2`) connected directly to `barricade-server` on `127.0.0.1:16261` with `-nosteam` and separate clean caches. `world.barricadedb` persisted `177,660` bytes (`173.50 KiB`) at `10:08:54`.

| Client | Session window | Frames | `ERROR:` lines (strict + inline) | `WARN:` lines | `Lua WARN:MISSING` | Java exceptions | In-world errors |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `client-p1` | `09:59:18` - `10:08:59` (`player-connect` `09:59:42`) | 33,345 | 12 + 1 (all stock startup) | 52 (stock startup + 3x texture allocator wait + `ReceivePlayerConnect`) | 57 (stock `SettingsTable`) | **0** | **0** |
| `client-p2` | `09:59:20` - `10:08:56` (`player-connect` `10:06:23`) | 9,135 | 12 + 1 (all stock startup) | 49 (stock startup + `ReceivePlayerConnect`) | 57 (stock `SettingsTable`) | **0** | **0** |

**What succeeded live:**
- Clothed 2-player spawn and mutual movement in native Muldraugh, wall climbing (`ClimbWall success? true` at `10:07:03`), live chat delivery (`client-p2` received `Say` chat message at `10:07:49` with overhead text), timed item transfers with progress bar, empty stove + toggle from inventory panel (`0x007A`), and weapon equip (`Fire Axe`).
- Zero Java exceptions (`NullPointerException`, `BufferUnderflowException`, etc.), zero JVM crashes, and zero in-world `ERROR` or `WARN` lines on either client.

**Status of the 7 TZ-14B live playtest items after TZ-SHIP-01:**
1. **Invisible trees (green floor blobs) — `[UNIT-VERIFIED]` fix in TZ-SHIP-01:** `barricade-formats` now replaces `jumbo_tree_01_0` (`0x001C1800`) inside `IsoTree` (`class_id = 0x1C`) with deterministic seasonal vanilla jumbo tree sprites (`SEASONAL_JUMBO_TREE_SPRITES`, verified against `1,122` `server-ref` chunks; `0` placeholders remain across `169 / 169` Muldraugh chunks). Pending fresh GUI playtest for `[LIVE-VERIFIED]`.
2. **Dark square / chunk-boundary shadow seam near the cone-lined road — `[OPEN]`:** Zero client errors logged; `chunk.rs` emits `0` extra blend/room header entries and uninitialized square erosion alongside a static default `ClimateManagerPacket`. Needs a byte-level chunk diff against `server-ref` for exact root cause.
3. **Stove Settings dial dialog toggle — `[E2E-VERIFIED]` fix in TZ-SHIP-01:** `handler/world_objects.rs` handles inbound `C->S 0x00C5` (`SyncIsoObject`) for `IsoStove` (`16`, clamping `maxTemperature` to `0.0..=500.0` and `secondsTimer >= 0`), `IsoLightSwitch` (`29`), and `IsoWindow` (`26`) with reach checks and chunk-subscriber rebroadcasts. Pending fresh GUI playtest for `[LIVE-VERIFIED]`.
4. **Window smashing and glass removal — `[E2E-VERIFIED]` fix in TZ-SHIP-01:** `0x0059` (`SmashWindow`) and `0x0089` (`AddBrokenGlass`) are registered (`66 / 306` opcodes) and wired to `WorldState::smash_window` (`destroyed`, `glass_removed`) with `0x00C5` + `0x0089` broadcasts on smash and `0x00C5` on glass removal. Pending fresh GUI playtest for `[LIVE-VERIFIED]`.
5. **Eating food hunger and "Well Fed" (`healthFromFoodTimer`) — `[E2E-VERIFIED]` fix in TZ-SHIP-01:** `PlayerStatsPacket` (`0x00A8`, exact `160 B`) now encodes/decodes `healthFromFoodTimer`, and `ISEatFoodAction` moves hunger toward `0.0` and sets positive `healthFromFoodTimer` when hunger drops `<= 0.15`. Pending fresh GUI playtest for `[LIVE-VERIFIED]`.
6. **Crafting recipes (e.g. meat patties) — `[OPEN]`:** `NetTimedAction` parses 8 core actions; craft recipes and Build 42 `0x012D` (`GameEntity`) are planned for M4.
7. **Raw ANSI escape codes (`←[2m`) in Windows PowerShell 5.1 — `[UNIT-VERIFIED]` fix in TZ-SHIP-01:** `main.rs` disables ANSI escapes on legacy Windows consoles unless a VT-capable terminal (`WT_SESSION`, etc.) is detected and `NO_COLOR` is unset. Pending live console re-check.

### Earlier milestone sign-off summary (TZ-10 / TZ-11 / TZ-13 / TZ-14A / TZ-14B)

- **Offline capture parity:** Replaying `1798593222_b4223_m1_flow.barricadecap` reproduced 211 Phase 1, 2,391 Phase 2, and 633 Phase 3 messages byte for byte.
- **TZ-10 flat terrain (2026-12-30):** Two stock `42.23.0` clients spawned at `(10695.5, 9383.5, 0)`, received 169 chunks in batches of 40/40/40/40/9, wore 5-6 items each, applied 134 and 123 movement updates, zero exceptions.
- **TZ-11 native Muldraugh (2026-12-30):** Two stock `42.23.0` clients entered the furnished spawn house, exchanged `Base.Axe` and `Base.Bandage`, opened shared door `(10695, 9381, 0)`, restarted cleanly, and verified restored door and inventory state (`38.78 MiB` private / `42.80 MiB` working set in debug build).
- **TZ-14B local `--release` format/item verification (`c884cab`):** `516` tilesets (`60,779` sprites) in `53.34 ms`; `169 / 169` Muldraugh chunks (`23,392` tiles, `69` doors incl. `12` multi-part, `76` windows, `11` stoves, `93` light switches, `243` containers, `50` trees) in `14.08 ms`; `1,122` real `server-ref` chunks at `3,531 / 3,531` (100%) sprite match; `5,092 / 5,092` non-`Animal` items encoded with `0` errors and `0` NPE traps; `194 / 243` containers stocked (`524` items across `300` types, `0` junk in appliances, `0` re-seeding after v4 reload).

### Two-client live sign-off checklist

- [x] Connect two unmodified `42.23.0` clients directly to `barricade-server`.
- [x] Verify mutual movement, clothed spawn, and live chat (`General` / `Say` + overhead text) in native Muldraugh.
- [x] Open a shared door and verify its state on both clients and across restart.
- [x] Verify timed item transfers with vanilla progress bar, empty stove + inventory-panel stove toggle, and Fire Axe equip.
- [x] Verify zero Java exceptions and zero in-world client errors across a 9-minute 2-player session.
- [ ] Confirm `0x09` 3D ground drop/pickup rendering and live-verify the 5 TZ-SHIP-01 fixes (trees, stove dial, window smash, food Well Fed, PowerShell 5.1 logs) in a fresh GUI playtest.
