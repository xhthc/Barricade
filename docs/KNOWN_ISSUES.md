# Known issues and open work

The v0.3 workspace at `8360100` targets Project Zomboid `42.23.0 bda9fe80f6`, `WorldVersion 253`. The [registry](protocol/README.md) covers `154 / 306` top-level opcodes (50.3%). Two RakVoice frames and nested `0x0099..=0x009E` targets count separately. `NetTimedAction` supports 53 named actions. [Verification log](STATUS.md) · [Roadmap](ROADMAP.md) · [Architecture](ARCHITECTURE.md)

## GitHub issues

| Open | What remains to verify |
| --- | --- |
| [#1 Steam authentication](https://github.com/xhthc/Barricade/issues/1) | Verify live tickets, license ownership and revocations through `SteamGameServer`. This blocks public hosting. |
| [#9 Road shadow](https://github.com/xhthc/Barricade/issues/9) | Inspect the dark road edge in a stock client. The highway already streams past `x=10640`. Static overlay grouping matched across 1,219 chunks (78,008 squares). The 157 remaining differences on 20 road chunks concern runtime erosion and overlays. Floors and roof flags matched. |
| [#14 Zombie population](https://github.com/xhthc/Barricade/issues/14) | Watch spawns, movement between cells, ownership handoffs, stagger and corpse placement over a longer two-client session. Rural highway sightings alone do not verify the director. |

[11 closed issues](https://github.com/xhthc/Barricade/issues?q=is%3Aissue%20is%3Aclosed): #2 local authentication and RBAC, #3 character resume, #4 RakNet ordering and retries, #5 delivery channels, #6 resource windows, #7 batch transfers, [#8 v253 verification](https://github.com/xhthc/Barricade/issues/8) (1,344/1,344 reference chunks, 5,101/5,101 sprite IDs), #10 proxy audit, #11 server name and readers, #12 blocking I/O and module cycles, #13 transport load. The checks below include follow-up work outside those tickets.

## P0: keep the server on loopback

- `--steam-auth-required` stops startup with `SteamAuthNotConfigured`. The default `-nosteam` policy rejects non-loopback binds. The CLI override cannot supply Steam identity. See the [provider contract](STEAM_AUTH.md).
- `[E2E-VERIFIED]` PBKDF2 protects credentials in `accounts.barricadedb`. Stock UDP traffic is unencrypted, so a captured login credential can be replayed. Optional `0x0000` checks compare client-reported digests. Local `0x0130` roles restrict supported commands. Keep credentials and captures private. See [Security](../SECURITY.md).
- Player movement packets `0x000D` and `0x000E` lack full collision and speed checks. Visual and climbing relays do not check every obstruction. Vehicle motion has separate owner and speed checks.

## P1: client checks and save compatibility

The last stock-client session ran on `149b428`. The fixes in `758971f` have headless coverage. Use a fresh connection for the next check so the client receives the full vehicle update.

| Area | Evidence | Next client check |
| --- | --- | --- |
| Safehouses, factions and trades | `[E2E-VERIFIED]` Residential permissions, faction chat and PvP preferences, atomic swaps and rollback before commit. | Check invite dialogs, private chat, forbidden entry and looting. Interrupt a trade and compare both inventories after reconnect. |
| Construction and characters | `[E2E-VERIFIED]` Material use, zombie destruction of `LogWall`, furniture placement, transfer time, capacity, XP, weight and clothing effects. | Check placement after restart, trait selection, transfer timers and cold-rain readings in a stock client. |
| Sheriff Chevalier Nyala | `[LIVE-VERIFIED]` Fourth gear, night headlights and taillights, 41 parts in Mechanics. `[E2E-VERIFIED]` Installed capacities, fuel quantities, repeated door commands and seat cargo. | Compare the gauge and cargo UI with the saved quantities. Test access from both clients. Sheriff door scripts specify sounds without a swinging panel animation. |
| Sound and lighting | `[E2E-VERIFIED]` Horn, lightbar, siren, `WorldSound` and saved modes. `[UNIT-VERIFIED]` Five active class-29 streetlight records match the reference. The launcher sets Slot 1 volume to 10 and mutes Slot 2 by default. | Listen for FMOD playback on Slot 1, check siren and lightbar transitions, and inspect streetlights at night with grid power. |
| Zombies and injuries | `[LIVE-VERIFIED]` Clothed zombies and lootable corpses, multi-part wounds, bleeding, bandaging and death. `[E2E-VERIFIED]` Stacked bodies, armor, wound timers, 3D bandage data, dirty dressings, infection and reanimation. | Rejoin after looting several bodies on one square. Compare their clothes and positions. Check bandage appearance and healing on both clients. |
| Houses and items | `[LIVE-VERIFIED]` Shared doors, smashed windows, stove toggle, timed transfers and Fire Axe on `Back`. `[E2E-VERIFIED]` Native curtains, `LockedHouses`, watches, screwdriver models, barricades, door destruction and backpack transfers. | Check context menus, worn items, belt slots, ground items, oven settings, food timers and the four tested craft recipes. Destruction that would strand an attached sheet or barricade can still fail closed. |
| Exercise and foraging | `[E2E-VERIFIED]` Seven exercises, XP and shared finds. A second pickup fails even if the client retains a stale search icon. | Check animations, stiffness, search refresh and depletion after reconnect. Some weather, skill and item affinity rules remain incomplete. |
| Login and settings | `[E2E-VERIFIED]` Returning profiles, packet channels, resource windows, nested transfers and sandbox overrides. All 269 settings load across five presets. | Rejoin a saved world, switch presets on fresh saves and check the effects in game. Some options have no simulation yet. |

**Back up saves before switching versions.** `world.barricadedb` still uses version 5. The reader accepts v1–v4 and vehicle blocks `VEH4`/`VEH5`. Older servers cannot read `VEH6` or other newer extensions. `ZPOP` persists population counts, not each virtual zombie’s health and wardrobe. `FOR1` records foraging state and `ITV1` stores item appearance overrides. Old saves cannot recover appearances they never recorded. See the [snapshot layout](ARCHITECTURE.md#persistence).

## P2: load tests and static checks

[#13 closed](https://github.com/xhthc/Barricade/issues/13) after per-peer queues and RakNet 4 MTU coalescing. With 100 co-located bots on localhost for 15 seconds, `f25eeb1` used 30.19% of one logical core for movement and 55.25% with 16,900/16,900 chunks. Burst join p95 increased from 159.28 to 287.15 ms. The loss test ran separately. The [benchmarks](BENCHMARKS.md) still lack a one-hour 32-bot soak, 100 bots with zombies and WAN impairment together, and a Java run with active players.

The [32-bot release runs](BENCHMARKS.md#32-bot-soak-and-wan-impairment) on `26eba97` delivered all 5,408 chunks in each run. The 87.848 MiB plateau covers three samples from 30.4 to 50.4 s of the 60 s soak. Private memory grew by 4.547 MiB across the full run. The WAN test used 5% loss and up to 40 ms jitter each way on localhost. It does not measure internet performance.

The six crates have 0 `unsafe` blocks and 0 crate or module cycles. `korsai` has 347 baseline entries, including five `panic-reachable-from-pub` findings, with 0 new findings and 0 notes. `deslop-please` reports `ok`: 30 allowed entries (3 `field-leak`, 27 `time-in-test`), 0 `long-file` and 0 `wide-directory`. The [test suite](../CONTRIBUTING.md) covers 621 offline and 47 native cases, 668 total.

## P3: gameplay gaps

- [TZ-35A](STATUS.md#multiplayer-construction-and-characters) covers residential claims (`SFH1`). Admin safezones (`0x011F`), War and a full regional spawnpoint check remain open. Factions (`FAC1`) use default creation settings. Two-phase trades reject nonempty bags.
- Building and moving furniture (`BLD1`) cover single tiles. The server rejects rain collectors before consuming materials because it cannot initialize their fluid state. Multi-tile furniture and functional built doors and containers remain open.
- `CharacterCatalog` supplies occupations and traits. `CHR1` stores profile and thermal state. Temperature follows a simplified heat balance; the full 17-node model remains open. Carrying comfort is not a hard weight cap.
- `[UNIT-VERIFIED]` `RadioCatalog` reads 19 channels and `FluidCatalog` reads 61 fluids. Parser tests do not establish radio playback, broadcast XP awards or fluid mixing.
- The catalog includes `Base.Animal`, but the item codec excludes it. `0x012D`/`0x012E` workstation replication, general `FluidContainer` mixing and `Durability` components remain open. Parsing 965 recipes and 219 build entities does not establish that they all run.
- Vehicle towing, crash damage, full key handling and passenger movement between seats need more work. The server validates driver updates without simulating full suspension or collisions.
- Farming, trapping, livestock, full fishing simulation, RCON, Workshop mod loading and `mlua` plugins remain on the [roadmap](ROADMAP.md).
