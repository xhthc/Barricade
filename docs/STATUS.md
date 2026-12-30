# Status and Verification Log (Project Zomboid Build 42.23.0)

Current baseline: `v0.1.0-prealpha` (`main`, `093585d` / TZ-20 + live M3 `--zombies` playtest log).
- **Protocol coverage:** `91 / 306` top-level Build `42.23.0` `0x86` opcodes registered in `crates/barricade-protocol/src/registry.rs`, plus two RakVoice frames (`0x2C` / `0x2D`). `0x0099` through `0x009E` are nested target types in `0x0098` and count only once with their parent. See the [Build 42.23.0 Protocol Reference (306 opcodes)](protocol/README.md).
- **Automated tests:** `335` default tests (`cargo nextest run --workspace --locked`, `0` failing doctests) and `9` ignored checks using local game data or the M1 capture.
- **Static analysis:** `korsai 0.24.0` (`404` baselined findings, `0` new) and `deslop-please` (`45` allow entries, `0` new).

> **Verification rule:** Never upgrade `[E2E-VERIFIED]` or `[UNIT-VERIFIED]` to `[LIVE-VERIFIED]` without a dated playtest row in `docs/STATUS.md` recording the commit SHA.

## Checkpoint & Playtest Log

| Date (UTC) | Commit | Milestone / Step | Verified Live | Unit / E2E Only | Open Live Bugs Found | Next Step |
| --- | --- | --- | --- | --- | --- | --- |
| 2026-12-30 19:58 | `093585d` | TZ-20 / M3 `--zombies` live playtest | Lush real trees and bushes (trunks + canopies, no green blobs); expanded vanilla-sized Muldraugh highway streaming past `x=10640` (no hard black cutoff wall); live zombies on yards and highway; first zombie kill and `0x0016 PlayerDeath` screen (`"Survived 14m 48s, killed 1 zombie"`). Screenshots: `04`–`06`. | Stove Settings dial (`0x00C6`), axe-vs-window (`0x009A`), vanilla `ISEatFoodAction` durations (`4.6–13.9 s`), `#3` returning-player full reconnect check, `#5`/`#6`/`#7`, `0x09` ground items, PowerShell 5.1 ANSI check. | Zombies spawn naked (underwear, `PSTZ`/`outfit_id` mismatch); zombies vanish on hit instead of staggering or leaving a visible corpse (`0x009C`/`0x0035`/`0x0032`). | `TZ-21` (clothed zombies and vanish-on-hit fix) + live check of stove dial, axe window smash, eating speed, and `#3` reconnect. |
| 2026-12-30 19:45 | `093585d` | TZ-20 (`#3` gaps, eat durations, doc sync) | Covered by the `093585d` live playtest row above. | `0x0027`+`0x006E` on `0x0006`, no partial `0x0011`, `12..=20` grid widths, case-insensitive profile lookup, channel-0 initial `0x00A8`, vanilla `ISEatFoodAction` durations. | None observed until live `--zombies` test. | Run live `--zombies` playtest. |
| 2026-12-30 19:28 | `38d194a` (`83e5355`) | TZ-DOCS-PROTO (protocol reference) | None (docs only). | Sanitized 7-document clean-room Build `42.23.0` wire reference (306 opcodes) under `docs/protocol/`. | None. | TZ-20 (`#3` gaps, eat durations, doc sync). |
| 2026-12-30 19:11 | `6ee1249` | TZ-19-ASTRA (5 fixes, M3 zombies/combat, `#5`/`#6`/`#7`) | Trees, highway streaming past `x=10640`, outdoor `--zombies` spawn, first kill, and `0x0016` death screen confirmed later on `093585d`. | Seasonal `IsoTree` trunk+foliage, `0x00C6` oven button, `0x0098`/`0x009A` axe-window, passive hunger/Well Fed, moving grid + 512 LRU, `#5`/`#6`/`#7`, `--zombies` combat/corpses. | Pending live playtest at commit time (later tested on `093585d`). | Publish `docs/protocol/` and close `#3` gaps. |
| 2026-12-30 18:07 | `f3e748e` (`e871b76`, `e49b537`, `23af3c5`) | TZ-17A, TZ-17B & PR `#16` | None (headless only). | Handler split, blocking I/O, `world.barricadedb` v5, `0x0004` resume, RakNet mixed-reliability/retry eviction, expanded v253 verifier, `zombie_intensity`, structural `0x007D`/`0x007E` audit parser. | Pending live playtest. | TZ-19-ASTRA (5 playtest fixes, M3 combat, `#5`/`#6`/`#7`). |
| 2026-12-30 09:53 | `c67f154` (`a4c5e14`) | `v0.1.0-prealpha` / TZ-SHIP-01 | Rebrand, path sanitization, 3 cropped live screenshots (`01`–`03`), and 0-player `--release` benchmark (`194 ms` boot / `58.16 MiB` private). | Seasonal `IsoTree` placeholder replacement, `C->S 0x00C5` stove/light/window, `0x0059`/`0x0089` smash window, Well Fed timer, PS 5.1 ANSI disable. | Foliage-in-trunk trees, `0x00C6` oven button, `0x009A` axe-window, `x=10640` road cutoff. | TZ-17A/B & TZ-19-ASTRA. |
| 2026-12-30 04:56 | `c884cab` | TZ-14B (M2 core 2-client live playtest) | 2 stock `42.23.0` clients 9 min in Muldraugh (`0` Java exceptions, `0` in-world errors): clothed spawn, movement, wall climb, `General`/`Say` chat + overhead text, timed `0x0078` transfers, empty stove + `0x007A` toggle, Fire Axe equip, vanilla `ItemPickerJava` loot. | Double/garage doors, `Shout`/`Whisper` PM, `0x09` 3D ground items, `ISEatFoodAction`. | Invisible tree placeholders, `x=10640` road cutoff (`#9`), oven Settings button, axe-vs-window, hunger/Well Fed, PS 5.1 ANSI escapes. | TZ-SHIP-01 and `v0.1.0-prealpha`. |
| 2026-12-30 04:23 | `8077a59` (`6287121`, `0502f7f`) | TZ-12 through TZ-14A (item codec & loot) | None (local game-data checks). | `5,092/5,092` non-`Animal` items, `5,093/5,093` `WorldDictionary` IDs, `1,420` loot tables, `1,715` room maps, `0x0069`/`0x006C` lifecycle, `world.barricadedb` v4. | `Base.Animal` (`>= 259 B`) excluded. | TZ-14B appliances, timed actions, chat. |
| 2026-12-30 03:04 | `30f30bd` (`1efe4ff`, `4976746`) | M1 (TZ-09 through TZ-11 native Muldraugh) | 2 stock `42.23.0` clients in Muldraugh (`38.78 MiB` debug private): 13x13 v253 chunks, clothed spawn, movement, shared door + item exchange, restart persistence. | `169/169` Muldraugh chunks and `1,122` `server-ref` chunks at 100% sprite match. | `222/1,344` rare `server-ref` chunks fail strict verifier. | TZ-12..TZ-14 M2 items and loot. |
| 2026-12-30 01:50 | `2b2bc35` (`06a8f24`) | M0 (TZ-07 through TZ-08 capture & login) | 33-byte `UnconnectedPong`, RakVoice, Login, SpawnRegion, RequestData, queue admission with stock `42.23.0` client. | `211/211` Phase 1 messages reproduced byte for byte vs M1 capture. | No Steam auth or account passwords (P0). | M1 native v253 chunks and multiplayer. |
| 2026-12-29 23:49 | `cd1e439`..`d14f25a` | Sprint 0 (TZ-01 through TZ-06 bootstrap) | None (workspace foundation). | 6-crate Build `42.23.0` workspace, RakNet 4 UDP, capture proxy, bounded codec, sandbox scripts, atomic `world.barricadedb`. | None. | M0 capture and login handshake. |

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
- [x] **TZ-07 (`2b2bc35`):** merge the 33-byte `UnconnectedPong` fix, capture inspector, and [Build 42.23.0 capture notes](PROTOCOL.md).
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
- [x] **TZ-SHIP-01 (`[UNIT-VERIFIED]` / `[E2E-VERIFIED]`):** sanitize all hardcoded drive paths from local tests and `tools/dev/*.ps1`, disable raw ANSI escapes on legacy Windows PowerShell 5.1 consoles (`main.rs`), replace `jumbo_tree_01_0` (`0x001C1800`) placeholders with deterministic seasonal `IsoTree` sprites (`0` placeholders across `169 / 169` Muldraugh chunks), handle inbound `C->S 0x00C5` for `IsoStove` (`0..=500` temp, `secondsTimer >= 0`), `IsoLightSwitch`, and `IsoWindow`, register and wire `0x0059 SmashWindow` + `0x0089 AddBrokenGlass`, emit `healthFromFoodTimer > 0.0` in `160 B` `0x00A8 PlayerStats` when eating lowers hunger `<= 0.15`, and attach 3 cropped live screenshots to `README.md` and `README_RU.md`.

### TZ-17A & TZ-17B (`e871b76`, `e49b537`, PR `#16`): character resume, RakNet hardening, and zombie authority

- `handler/mod.rs` dispatches packets by subsystem. `world/snapshot.rs` validates the snapshot payload. `storage.rs` handles the file header, checksum and atomic replacement. Server startup and file writes run on the blocking pool. Shutdown waits for any autosave before writing the last snapshot.
- The server answers `0x0074` before login, sends `0x0066` for admission failures and `0x0073` for policy kicks, and relays `0x000E` on sequenced channel 5. `server_name` appears in the startup log and the `PublicName` option in `0x002B/0`. Loading a native map requires readable loot tables.
- The server assigns one owner per relevant zombie, rejects simulation from other peers and reassigns on disconnect. `0x0033` requests return up to 300 distinct snapshots per peer per tick. Only the former owner can submit the corpse pose (`0x0039`) during the five-second ID quarantine.
- `barricade-raknet` separates ordered and sequenced channel tracking and evicts exhausted retries; `barricade-proxy/src/audit.rs` parses `0x007D`/`0x007E` structurally (PR `#16` by `@SuNeK9`).

### TZ-19-ASTRA (`6ee1249`) & TZ-20 (`093585d`): native population, combat, replication, `#3` join fixes, and eat durations

On `093585d`, live stock-client playtesting verified seasonal trees and bushes, expanded Muldraugh highway streaming past `x=10640`, live outdoor `--zombies` spawning, first zombie kill, and the `0x0016 PlayerDeath` screen (details in the `093585d` playtest entry below). All other items below remain headless-verified (`[UNIT-VERIFIED]` / `[E2E-VERIFIED]`) pending live confirmation.

- **Delivery (#5) `[E2E-VERIFIED]`.** Outgoing policy follows the Build `42.23.0` packet registry across channels `0..14`, with `GlobalObjects` routed on ordered channel `0` to match the stock wire behavior. The M1 replay checked reliability and available channel fields on 6,775 server messages and reproduced 2,279 messages across 11 opcodes byte for byte. RakNet upgrades split unreliable messages to reliable delivery.
- **Resource transfer (#6) `[E2E-VERIFIED]`.** `0x002B` sends 200 parts of 1,024 bytes per window, up to 50 MiB per resource. Peers share encoded frames. Each peer waits for one section and window. Only `04 <section>` advances it. The `03 00` echo in M1 event 160, wrong sections and late ACKs do not advance it.
- **Inventory (#7) `[E2E-VERIFIED]`.** `0x0078` reserves and revalidates up to 64 distinct items together. Cancellation, disconnect and failed validation release reservations. Body slots (`01`), existing vehicle parts (`06`), their direct bags (`05`) and player bags (`08`, up to eight levels) have distinct identities. `03` has no normal storage slot. Vehicle tests seed stationary parts; vehicle simulation is still pending. World items serialize recursively using the active dictionary, and `extra_data` conversion remaps nested bags, ingredients and weapon attachments.
- **Chunk streaming and interest (#13, partial) `[LIVE-VERIFIED]` (highway past `x=10640`) / `[E2E-VERIFIED]` (CRC, LRU, relevance).** Movement across an 8-tile boundary refreshes `0x0027 ServerMap` and subscriptions; live testing on `093585d` confirmed continuous four-lane Muldraugh highway streaming past `x=10640` without the old black cutoff wall. `0x0029` requests queue by peer (up to `2 * 400` entries for width-20 grids, 16 per peer and 64 total per tick). Cancellation uses request IDs. Matching CRC-32 over the inflated chunk returns `SameOnServer`. A 512-entry LRU shares immutable compressed terrain; the server sends current object state separately. Nearby players receive movement, heartbeat, equipment and state updates. The shared transport forwarder and 2/32/100-player release measurements remain open.
- **Combat (#14, partial) `[LIVE-VERIFIED]` (spawn, kill count, `0x0016` death screen) / `[E2E-VERIFIED]` (full combat & corpse loot).** `--zombies` enables deterministic outdoor placements from `.lotheader` intensity, with an eight-tile exclusion around the house and a default cap of 512. Live testing on `093585d` confirmed outdoor zombies on yards and highway, a first zombie kill, and the `0x0016 PlayerDeath` summary screen, and exposed two live bugs: naked zombies (`PSTZ`/`outfit_id` mismatch) and zombies vanishing on hit instead of staggering or leaving a visible corpse (`0x009C`/`0x0035`/`0x0032`). The server checks ownership, positions, equipment, attack intervals, ammunition and PvP policy, charges one round per accepted discharge, sends `0x0035` or `0x0016` on death and restores lootable bodies with `0x0083`. Only trusted server events can remove empty bodies. PvP defaults off and safety defaults on.
- **Combat limits.** The server uses 25 HP per undefended bite, 8 damage per thump and one bandage per zombie when available. It repeats overall HP across 17 body parts. Wounds, bleeding, armor, reloading, endurance, population migration and persistent living zombies remain open. `0x00AD` validates the collision summary without applying damage twice. Vehicle and animal hit records round-trip in the codec; the server declines those attacks.
- **Returning-player fixes (#3) and vanilla eat durations (TZ-20) `[UNIT-VERIFIED]` `[E2E-VERIFIED]`.** `0x0006 PlayerConnect` sends `0x0027 ServerMap` and `0x006E MetaData` unconditionally (covering returning players who skip `0x0005`), omits partial `0x0011 SyncClothing` so starter clothing in `character_blob` is not stripped, accepts vanilla `chunk_grid_width` in `12..=20`, sends initial `0x00A8 PlayerStats` on ordered channel `0` behind `0x0007 ConnectedPlayer`, and matches `WorldState::profile` / `spawn_player` / `0x0004` lookup ASCII case-insensitively with `Login`. `ISEatFoodAction` matches Build `42.23.0` `getDuration()` × `20 ms/tick` (`4,640 / 9,280 / 13,920 ms` food; `3,420 / 6,840 / 10,260 ms` drinks; `3,200 ms` `popcan`; `9,200 ms` 0-hunger; `EatTime > 0` override).

## Persistence behavior (`world.barricadedb` v5)

`barricade-server` writes `<save-dir>/world.barricadedb` every 60 seconds (`autosave_interval_secs = 0` for shutdown only) and on graceful shutdown. Startup halts if the snapshot is corrupt or its `world_name` differs from configuration.

The v5 reader accepts v1–v4 snapshots. Saving upgrades the file to v5. It retains the world seed, seeded loot chunks, dictionary IDs and tombstones, doors, item locations and profiles. It also stores stove settings, light switches, window damage and glass, remaining food fractions, character stats, equipped and worn items, and a bounded `IsoPlayer.save` blob.

TZ-19 adds an optional `CMB1` block for body slots, health, ammunition and door damage, plus new item location tags for bodies, bags and vehicle parts. Body IDs are never reused (32,768 slots per world). Older servers cannot read extended snapshots. Use a separate save directory or back up the world before testing.

For a returning Barricade v253 character ([#3](https://github.com/xhthc/Barricade/issues/3)), `0x0004` returns slot 0, then answers the client's slot 1 query with `00 01`. The client skips `0x0005` and receives `0x0027 ServerMap`, `0x006E MetaData`, channel-0-ordered initial `0x00A8 PlayerStats`, inventory, and equipment on `0x0006 PlayerConnect`. Checkpoints retain the 17 variable-length body parts and XP records when position or nutrition changes. The server rebinds the descriptor and reserved starter item IDs to the current `OnlineId`.

Fresh and legacy profiles without a blob use character creation. An unsupported or invalid saved character stops that login and preserves the previous snapshot. Profiles match ASCII case-insensitively by username; password verification is still absent.

## Live playtest audit log

### M3 `--zombies` live playtest on `093585d` (2026-12-30 19:58 UTC)

Unmodified Build `42.23.0 bda9fe80f6` clients (`dev1`, `dev2`) ran against `barricade-server --zombies` in native Muldraugh. Cropped viewport screenshots are stored in [assets/screenshots/04-muldraugh-trees-zombies.png](../assets/screenshots/04-muldraugh-trees-zombies.png), [05-highway-streaming-zombies.png](../assets/screenshots/05-highway-streaming-zombies.png), and [06-first-kill-death-screen.png](../assets/screenshots/06-first-kill-death-screen.png).

- **`[LIVE-VERIFIED]`:** Lush seasonal trees and bushes (separate trunks and canopies, no green blobs); expanded four-lane Muldraugh highway streaming past `x=10640` with sidewalks, street lamps, and roadside yards (no hard black cutoff wall); live outdoor zombies on yards and highway; first zombie kill and `0x0016 PlayerDeath` summary screen (`"Survived 14m 48s, killed 1 zombie"` / `"Вы выжили 14 минут, 48 секунд. Вы убили 1 зомби."`).
- **`[OPEN-BUG]`:** Zombies spawn naked in underwear (`PSTZ`/`outfit_id` mismatch); zombies vanish on melee hit instead of staggering or leaving a visible corpse (`0x009C`/`0x0035`/`0x0032`). Queued for `TZ-21`.
- **`[UNCONFIRMED-LIVE]` (still `[E2E-VERIFIED]`):** Stove Settings dial (`0x00C6`), axe-vs-window (`0x009A`), vanilla `ISEatFoodAction` eating duration (`4.6–13.9 s`), returning-player `#3` full reconnect check, `#5`/`#6`/`#7`, `0x09` 3D ground items, and PowerShell 5.1 ANSI output.

### TZ-14B two-client live playtest audit (2026-12-30, 09:58-10:09 local)

Two unmodified Build `42.23.0 bda9fe80f6` clients (`client-p1`, `client-p2`) connected directly to `barricade-server` on `127.0.0.1:16261` with `-nosteam` and separate clean caches. `world.barricadedb` persisted `177,660` bytes (`173.50 KiB`) at `10:08:54`.

| Client | Session window | Frames | `ERROR:` lines (strict + inline) | `WARN:` lines | `Lua WARN:MISSING` | Java exceptions | In-world errors |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `client-p1` | `09:59:18` - `10:08:59` (`player-connect` `09:59:42`) | 33,345 | 12 + 1 (all stock startup) | 52 (stock startup + 3x texture allocator wait + `ReceivePlayerConnect`) | 57 (stock `SettingsTable`) | **0** | **0** |
| `client-p2` | `09:59:20` - `10:08:56` (`player-connect` `10:06:23`) | 9,135 | 12 + 1 (all stock startup) | 49 (stock startup + `ReceivePlayerConnect`) | 57 (stock `SettingsTable`) | **0** | **0** |

**What succeeded live:**
- Clothed 2-player spawn and mutual movement in native Muldraugh, wall climbing (`ClimbWall success? true` at `10:07:03`), live chat delivery (`client-p2` received `Say` chat message at `10:07:49` with overhead text), timed item transfers with progress bar, empty stove + toggle from inventory panel (`0x007A`), and weapon equip (`Fire Axe`).
- Zero Java exceptions (`NullPointerException`, `BufferUnderflowException`, etc.), zero JVM crashes, and zero in-world `ERROR` or `WARN` lines on either client.

**Follow-up on the TZ-14B playtest:**
1. **Trees `[LIVE-VERIFIED]` (`093585d`).** Checking for zero placeholder IDs missed trees with foliage in the trunk slot. At `(10667,9406)`, reference chunk `1333/1175.bin` offset 1141 has trunk `00201600`, object flags `17` and child `00201603`. The synthesizer now writes separate trunk and foliage sprites, species and erosion data. Live testing on `093585d` confirmed lush real trees and bushes with trunks and canopies (no green blobs) in Muldraugh (`04-muldraugh-trees-zombies.png`, `05-highway-streaming-zombies.png`). Tree counts still differ from the reference world.
2. **Road seam (#9) `[LIVE-VERIFIED]` (highway past `x=10640`) / `[OPEN]` (far edge & overlays).** All 1,280 squares in 20 cone-road chunks matched the reference floor IDs and roof flags, with 72 differences in decorative overlays or gravel components. Live testing on `093585d` confirmed continuous four-lane Muldraugh highway streaming past `x=10640` with no hard black cutoff wall (`05-highway-streaming-zombies.png`). `#9` stays open for the dark unloaded far chunk edge and the remaining decorative overlay differences.
3. **Oven settings `[E2E-VERIFIED]`.** The prior test exercised dial synchronization (`0x00C5`). The oven settings button sends `0x00C6 stove.setOvenParamsAndToggle`. The handler checks five numeric arguments, level and reach, then sends the state of each stove on that square with its actual index.
4. **Axe against a window `[E2E-VERIFIED]`.** The direct smash and glass paths (`0x0059`, `0x0089`) missed weapon attacks. A `0x0098` batch with nested `0x009A` (`PlayerHitObject`) now checks the equipped axe, shatters the window and sends the window and glass updates. The oven button and axe fixtures match the documented Build `42.23.0` wire layouts; neither specific action appeared in M1.
5. **Hunger and Well Fed `[E2E-VERIFIED]`.** M1 event 1349 places hunger at payload offset 30 (stat 7) in the 160-byte `0x00A8`. The server uses the awake, resting rate and configurable day length (default 3,600 seconds). At zero hunger, food adds up to 11,000 timer units. Tests cover all four hunger thresholds, eating, vanilla `ISEatFoodAction` durations, timer expiry and restart. The server sends changed stats every ten seconds and on eating or threshold crossings. M1 recorded roughly one update per second.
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
- [x] Verify lush seasonal trees and bushes (trunks + canopies) and expanded Muldraugh highway streaming past `x=10640` live (`093585d`).
- [x] Verify live outdoor `--zombies` spawning, first zombie kill, and `0x0016 PlayerDeath` screen (`093585d`).
- [ ] Fix and live-verify clothed zombies (`PSTZ`/`outfit_id`) and hit stagger / visible corpse sync (`0x009C`/`0x0035`/`0x0032`) (`TZ-21`), plus corpse looting and restart persistence under `--zombies`.
- [ ] Live-verify stove Settings dial (`0x00C6`), axe-vs-window (`0x009A`), food moodles and vanilla `ISEatFoodAction` durations (`4.6–13.9 s`), returning-player `#3` full reconnect, `0x09` ground item rendering, and PowerShell 5.1 ANSI output.
