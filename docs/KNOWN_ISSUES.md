# Known Issues and Open Engineering Debt

Baseline: `v0.1.0-prealpha` (`main` at `07bbe0e`, Project Zomboid Build `42.23.0 bda9fe80f6`, `WorldVersion 253`, `93 / 306` top-level opcodes + `2` RakVoice frames + nested `0x0099..=0x009E`, `352` offline tests + `11` local `#[ignore]` checks).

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
- `[E2E-VERIFIED]` / `[UNIT-VERIFIED]` (awaiting live GUI sign-off): `#3` `0x0004` returning-player resume + v5 persistence + TZ-20 join fixes, `#5` multi-channel delivery (`0..14`) + 16-channel RakNet stress (`b99e945`), `#6` windowed `0x002B` with `PartDataACK`, `#7` batch `0x0078` + nested containers/remapping, `#10` (PR `#16` by `@SuNeK9`) structural `barricade-proxy` audit parser, `269 / 269` data-driven `SandboxOptions` + 5 vanilla Build `42.23.0` presets (`f0dfea1`), and vanilla `ISEatFoodAction` durations.

| Component / Item | Open state on `main` | Reference |
| --- | --- | --- |
| Dead zombie corpse outfit & position (`#14`) | `[OPEN]` Living zombies spawn clothed and leave visible corpses (`112d0f7`), but dead corpses strip naked and teleport slightly on kill. | [docs/STATUS.md](STATUS.md), [#14](https://github.com/xhthc/Barricade/issues/14) |
| Hotbar Back/Belt attach | `[OPEN]` Hand equip (`0x0013`) is live-verified, but attaching weapons to hotbar Back/Belt slots is not wired yet. | `crates/barricade-server/src/handler/actions.rs` |
| First-aid bandaging & zombie door destruction (`#14`) | `[OPEN]` Per-part bites, scratches, lacerations, and bleeding are live-verified (`f0dfea1`), while first-aid bandaging/bleeding treatment and zombie door destruction are still in progress. | [docs/STATUS.md](STATUS.md), [#14](https://github.com/xhthc/Barricade/issues/14) |
| Live GUI confirmation | Seasonal `IsoTree` trunks and canopies, expanded Muldraugh highway streaming past `x=10640`, clothed living zombies, stomp kills, visible corpses, per-part bites/bleeding, player/zombie window breaking, and `0x0016 PlayerDeath` are `[LIVE-VERIFIED]`. Remaining items still `[E2E-VERIFIED]` / `[UNIT-VERIFIED]` awaiting live check: stove Settings dial (`0x00C6`), passive hunger + Well Fed + vanilla eat durations (`4.6–13.9 s`), `269/269` sandbox preset switching, `#3` returning-player reconnect, `#5`/`#6`/`#7`, corpse looting, `0x09` 3D ground items, and PowerShell 5.1 ANSI log output. | [docs/STATUS.md](STATUS.md) |
| Road shadow seam (`#9`) | `[OPEN]` Hard black `x=10640` road cutoff wall is fixed live on `093585d` (four-lane Muldraugh highway streams continuously past `x=10640`). All 1,280 squares in 20 cone-road chunks match reference floor IDs and roof flags; `#9` stays open for the dark unloaded far chunk edge and 72 decorative overlay/gravel diffs. | `crates/barricade-formats/src/chunk.rs`, [docs/STATUS.md](STATUS.md) |
| `world.barricadedb` v5 `CMB1` compatibility | `[OPEN]` Snapshots written with the TZ-19 `CMB1` combat block (corpse slots, player health, weapon ammo, door damage, body/bag/vehicle item tags) cannot be read by older pre-TZ-19 builds. Use a separate `--save-dir` or back up saves before testing `--zombies`. | `crates/barricade-server/src/world/snapshot.rs` |
| Starter clothing tracking | Returning `0x0006 PlayerConnect` skips emitting `0x0011 SyncClothing` because `character.worn_items` tracks looted clothing only, while starter clothes live in `character_blob`. Full authoritative starter + looted worn tracking is still open. | `crates/barricade-server/src/handler/auth.rs` |
| v253 `server-ref` chunk verifier | `222 / 1,344` real `server-ref` chunks fail strict `verify_iso_chunk_42_23` (rare object prefixes/trailers beyond blood splats, generators, and erosion). | `crates/barricade-formats/src/chunk.rs`, `tests/muldraugh_smoke.rs` |
| Build 42 entities and `Base.Animal` | `Base.Animal` (`>= 259 B` payload) is excluded from loot and rejected on wire; Build 42 `0x012D GameEntity`, `0x012E SyncEntityResource`, `FluidContainer`, and `Durability` components are unimplemented. | `crates/barricade-formats/src/item_schema.rs`, `crates/barricade-protocol/src/packets/item_codec.rs` |

## P2 — Architecture and 100-player scale hotspots (`#13`)

Static baseline captured with `korsai 0.24.0` (`.korsai-baseline.json`, `403` baselined entries) and `deslop-please` (`.deslop-please.allow`, `45` allow entries). All 5 `blocking-in-async` sites, all crate `module-cycle`s (including the final `barricade-proxy` `audit <-> inspect` cycle broken in `b99e945`, pending baseline pruning), `log-and-swallow`, `inert-config-field`, and the monolithic `protocol_handler.rs` are closed.

| Area / Rule | Location | Why it matters |
| --- | --- | --- |
| Co-located `O(N^2)` fan-out & serialized forwarder (`#13`) | `crates/barricade-server/src/transport.rs` (`mpsc::channel(4096)`), `handler/player_sync.rs` | `2 / 32 / 100`-player headless `--release` load is `[MEASURED]` (`59.19 / 60.73 / 63.96 MiB` private RAM, `0` errors), but 100 co-located bots hit `110.61%` of 1 core from `O(N^2)` movement relays (~79,200 S->C frames/s) and share one outbound forwarder task. |
| Extended load benchmarks (`#13`) `[PENDING]` | [docs/BENCHMARKS.md](BENCHMARKS.md) | 32-player 1-hour soak, 100-player `--zombies` + simulated WAN loss, and active-player vanilla Java comparisons remain `[PENDING]`. |
| `panic-reachable-from-pub` (`korsai`: 12) | `barricade-formats` (`catalog.rs`, `chunk.rs`, `item_schema.rs`, `loot.rs`), `barricade-protocol` (`codec.rs`, `items.rs`, `player_sync.rs`) | Indexing and slice helpers reachable from public entrypoints without type-level bounds (down from 22). |
| `silent-error` (1) & baseline pruning (`#12`) | `barricade-formats/src/item_schema.rs` (`parse_i32_prop`), `.korsai-baseline.json`, `.deslop-please.allow` | `0` active crate module cycles remain after `b99e945`; one silent parse fallback and baseline file pruning remain. |
| `field-leak` (11), `long-file` (2), `wide-directory` (1) | `barricade-raknet/src/server.rs`, `barricade-formats/src/chunk.rs`, `barricade-server/tests/udp_e2e.rs`, `crates/barricade-server/src/` | Remaining structural debt tracked by `deslop-please` (down from 25 `field-leak` and 3 `long-file`). |

## P3 — Remaining M3 depth and M4-M5 subsystems

| Milestone | Subsystem | Current state |
| --- | --- | --- |
| **M3** | First aid, infection progression, armor, and reloading | Clothed living zombies, stomp kills, visible corpses (`112d0f7`), per-part bites/scratches/lacerations/bleeding (`0x00A9` + `0x012A`, `f0dfea1`), window breaking (`07bbe0e`), and `0x0016 PlayerDeath` are `[LIVE-VERIFIED]`. First-aid bandaging/bleeding treatment and zombie door destruction are in progress; infection progression, clothing protection/armor, firearm reloading, and endurance remain open. |
| **M3** | Zombie migration and living-population persistence | Deterministic outdoor spawning (`[LIVE-VERIFIED]` on `093585d`), ownership handoff, and corpse persistence (`[E2E-VERIFIED]`) are in place; cell migration, horde meta-simulation, and saving living zombies across restarts remain open. |
| **M4** | Vehicles | Existing stationary vehicle part storage (`0x06`/`0x05`) is wired in inventory tests; vehicle spawning, physics authority, seats, fuel, driving, towing, keys, and collision damage are unimplemented. |
| **M4** | Construction, barricades, and utilities | No carpentry/metalworking builds, barricades, generators, electricity/water shutoff, or cooking heat simulation. |
| **M4** | Crafting, farming, animals, and fluids | No `0x012D`/`0x012E` recipes/workstations, farming/foraging/trapping, livestock, or `FluidContainer` mixing. |
| **M5** | Factions, safehouses, trading, and admin | No Steam auth, password store, factions, safehouse claims, player-to-player trading, RCON, or moderation tools. |
| **M5** | Modding and `mlua` plugins | No Workshop Lua mod loading, `0x0000` checksum verification, or sandboxed `mlua` server plugin API. |
