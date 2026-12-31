# Barricade roadmap (M0–M5)

Target: Project Zomboid `42.23.0 bda9fe80f6`, `WorldVersion 253`. The v0.3 workspace at `8360100` registers [154 / 306 top-level opcodes](protocol/README.md) (50.3%). Two RakVoice frames and nested `0x0099..=0x009E` targets count separately. Typed handlers cover 53 `NetTimedAction` names.

`[LIVE-VERIFIED]` means a player used a stock client. `[E2E-VERIFIED]` covers headless integration tests over UDP. `[UNIT-VERIFIED]` covers unit tests, codecs and offline comparisons against installed files. A result applies only to the behavior named. See the [checkpoint log](STATUS.md) and [known issues](KNOWN_ISSUES.md).

## Milestones

| Stage | Tested so far | Next work |
| --- | --- | --- |
| M0 | Stock login, RakNet 4, local capture and replay | Voice relay beyond RakVoice negotiation |
| M1 | Two clients in native Muldraugh, movement, shared doors and saved inventory | Stronger movement and collision checks |
| M2 | Loot, appliances, chat, returning players, v5 saves and sandbox settings | Road shadow sign-off [#9](https://github.com/xhthc/Barricade/issues/9) and more stock-client reconnect tests |
| M3 | Wounds, firearms, house actions, zombie director, local accounts and Admin Panel | Live Steam verification [#1](https://github.com/xhthc/Barricade/issues/1) and zombie sign-off [#14](https://github.com/xhthc/Barricade/issues/14) |
| M4 | Driving, cargo, crafting, utilities, foraging, character traits and single-tile construction | Vehicle UI, workstations, multi-tile furniture, agriculture and fluid simulation |
| M5 | Safehouses, factions, trading, MTU coalescing, 2/32/100-bot runs, 60 s soak and 32-bot WAN load | Stock-client checks, longer runs, combined WAN and zombie load, War and mods |

## Transport and load

| Capability | Evidence and limits |
| --- | --- |
| Connection | `[LIVE-VERIFIED]` Stock UDP handshake, 33-byte `UnconnectedPong`, MTU 1400, RakVoice `0x2C`/`0x2D` and stable coalesced traffic on `149b428`. |
| Delivery | `[E2E-VERIFIED]` Separate ordered and sequenced tracking, retry eviction, ACK/NACK, split reassembly, rate limits, sizes and slow-peer isolation. Game packets use channels `0..14`. A separate stress test covered 16 channels. The M1 capture supplied 6,775 server packets for comparison. |
| Bootstrap | `[E2E-VERIFIED]` `0x002B RequestData` sends windows of 200 parts, up to 50 MiB per resource. `PartDataACK` advances each window. |
| 100 bots | [#13 closed](https://github.com/xhthc/Barricade/issues/13). In 15 seconds on localhost without zombies, MTU coalescing reduced CPU from 134.92% to 30.19% of one core for movement and from 151.42% to 55.25% with all 16,900 chunks. At two bots, burst CPU rose from 1.22% to 1.31%. [All measurements](BENCHMARKS.md). |
| WAN simulation | `[E2E-VERIFIED]` With 10.1% loss and burst reordering, four reliable channels delivered 240/240 messages in order without duplicate deliveries. The unreliable channel had no retransmissions. |
| [32 bots on `26eba97`](BENCHMARKS.md#32-bot-soak-and-wan-impairment) | Both release runs admitted 32/32 and delivered 5,408/5,408 chunks with no disconnects, timeouts or errors. The 60 s soak averaged 10.04% CPU and held at 87.848 MiB of private memory from 30.4 to 50.4 s. The WAN run dropped 10,661 datagrams and delayed 199,008 at 5% loss and up to 40 ms jitter each way. |

`[PLANNED]` Run 32 bots for one hour, combine 100 bots with `--zombies` and simulated WAN latency/loss, and measure stock Java with active players.

## Login, administration and sessions

- `[LIVE-VERIFIED]` Two stock clients joined with `-nosteam`. On `149b428`, admin `dev1` used NoClip, invisibility, God Mode and climate controls in the stock Admin Panel.
- `[E2E-VERIFIED]` [#2 closed](https://github.com/xhthc/Barricade/issues/2). Local PBKDF2 accounts, whitelist and bans, optional `0x0000` checksums, `0x0130` roles and server-side permission checks cover the tested commands. `--admin-users` persists a role only for verified accounts. `Open` guests cannot claim it.
- `[E2E-VERIFIED]` Pre-login ping, duplicate-name rejection, `0x0066` denials, `0x0073` kicks, `0x0069` timeout, `0x006C` shutdown and `OnlineId` reuse with a session generation. `0x0004` restores slot 0 and skips character creation on return.
- `[IN-PROGRESS]` The [Steam provider](STEAM_AUTH.md) rejects required Steam startup without a verifier. Live `SteamGameServer` tickets and revocations block public hosting. Stock UDP traffic is unencrypted. Keep tests on loopback.

## World, inventory and saves

| Capability | Evidence and limits |
| --- | --- |
| Map streaming | `[LIVE-VERIFIED]` A 13×13 grid in Muldraugh, seasonal trees, four-lane highway past `x=10640` and the forest fix on `9754341`. `[E2E-VERIFIED]` Widths `12..=20`, `0x0027` recentering, 512-entry cache and `SameOnServer` CRC replies. |
| Reference data | `[UNIT-VERIFIED]` 516 tilesets, 60,779 sprites, four town spawn grids, 1,344/1,344 verified reference chunks (#8 closed). Static overlay grouping matched across 1,219 chunks. Inspect the remaining road shadow in game. |
| Loot | `[LIVE-VERIFIED]` Kitchen loot, empty stoves and timed single-item transfers. `[UNIT-VERIFIED]` 1,420 procedural tables, 1,715 room mappings, 5,093 dictionary entries and 5,092 non-`Animal` item round trips. |
| Inventory | `[E2E-VERIFIED]` Atomic `0x0078` batches of up to 64 items, nested bags (`0x08`, eight levels), corpses (`0x01`), vehicle parts and bags (`0x06`/`0x05`), `extra_data` remapping, ground items (`0x09`) and stable screwdriver model indices (`BH2`). |
| Sandbox | `[UNIT-VERIFIED]` All 269 options load from `Apocalypse`, `Extinction`, `Outbreak`, `Rising` and `SixMonthsLater`. `[E2E-VERIFIED]` A UDP login checked `Rising` with overrides. Some settings have no gameplay effect yet. |
| Storage | `[E2E-VERIFIED]` Character, inventory and world reloads. The [v5 snapshot](ARCHITECTURE.md#persistence) includes vehicle (`VEH6`), population (`ZPOP`), foraging (`FOR1`) and item appearance (`ITV1`) extensions. Back up before switching versions. |

## Multiplayer and character progression

The [TZ-35A scenarios](STATUS.md#multiplayer-construction-and-characters) ran over UDP. Stock-client checks remain open for every row.

| Area | `[E2E-VERIFIED]` | Next work |
| --- | --- | --- |
| Safehouses | Residential room checks, invitations, trespass and loot protection, `SFH1` | Admin safezones (`0x011F`), War and regional spawn checks |
| Factions | Tags, colors, invitations, private chat, PvP preferences and `FAC1` | Non-default survival-day requirements |
| Trading | Two-phase reservation and atomic swap, rollback on cancel or disconnect | Bags with contents. The server currently rejects them. |
| Construction | `0x007B BuildAction`, material checks, zombie destruction of `LogWall`, `ISMoveablesAction` and `BLD1` replay | Rain collector fluid state, functional built doors and multi-tile furniture |
| Characters | Occupations, traits, transfer time, capacity, XP, calories, weight, jacket protection in cold rain and `CHR1` | Full 17-node thermoregulation and remaining trait effects |

## House actions, health and combat

| Area | Stock-client observations `[LIVE-VERIFIED]` | Headless checks `[E2E-VERIFIED]` |
| --- | --- | --- |
| Multiplayer | Clothed spawn, movement, climbing, `General` and `Say` chat, zero Java exceptions on both clients | `Shout`, private `Whisper` rooms, author and range checks, idle heartbeat and spatial relevance |
| House | Shared doors, stove toggle, player and zombie window smashing | Double and garage doors, light switches, oven dial (`0x00C5`) and button (`0x00C6`), zombie door damage and removal |
| Wave 1 | Fire Axe on `Back` (hotbar `1`), bandaging progress and `Перевязано` | Belt attachments, disinfection, glass removal, stitches and saved treatment |
| Wave 2 | Stock-client checks pending | Class-8 `IsoCurtain`, `LockedHouses`, door sheets, two-storey ropes, four-plank barricades, chopping trees, books, pills, drinking, rest, watches and backpack transfers |
| Wounds | Bites, scratches and lacerations on multiple body parts, bleeding, `0x0016` death summary | Armor, pain, dirty bandages, healing, 3D dressing data (`0x0011`), trip damage, hunger and food timers |
| Wave 3 | Stock-client checks pending | Eight firearm actions, ammo checks, empty shots (`0x00AE`), Knox infection, death and reanimation |
| Fitness | Stock-client checks pending | Seven `ISFitnessAction` exercises, endurance, delayed stiffness and XP (`0x00AC`) |
| Zombies | Clothed outdoor zombies, rural highway encounters, stomp kills and lootable clothed corpses | `--zombies` enables `ZombiePopulationDirector`, virtual counts, rural and indoor spawns, migration and `ZPOP` reload. Tests also cover ownership transfer, stationary refresh, hearing and stacked corpses. |

`[IN-PROGRESS]` Check the director over longer sessions. Virtual counts do not retain each inactive actor’s health or clothing. Full house-key matching, arbitrary `IsoThumpable` destruction, skill progression and character creation rules need more work.

## Vehicles, crafting and utilities

- `[LIVE-VERIFIED]` Parked vehicles appeared on `9754341`. On `149b428`, the Sheriff Chevalier Nyala reached fourth gear. Headlights and taillights worked at night. Mechanics showed 41 parts.
- `[E2E-VERIFIED]` Seat ownership, driver motion, engine and fuel, lock and window state, cargo capacity, fuel gauge data, repeated door commands, horn, siren, lightbar and `WorldSound`. Retest the dashboard, cargo UI, sound and streetlights in game after `758971f`.
- `[E2E-VERIFIED]` Wave 4 covers `MakeMeatPatty`, `RipSheets`, `OpenCannedFood` and `DisinfectBandage`. The oven sends `0x0088` as food cooks and burns. Clock and climate advance; `WaterShut`, `ElecShut` and `IsoGenerator` govern utilities. Foraging (`0x001E..0x0020`) grants one item and one XP reward for competing claims.
- `[UNIT-VERIFIED]` The catalogs contain 409 outfits with 1,495 GUIDs, 965 recipes, 241 vehicles, 25 occupations, 97 traits, 24 skillbook series, 35 perks and 219 `BuildRecipe` entities. Muldraugh has 37,316 zones including 9,686 parking stalls. Five class-29 streetlight records match the reference save.
- `[UNIT-VERIFIED]` `RadioCatalog` reads 19 channels including dynamic AEBS (`EMRG-711984`), 1,123 broadcasts and 13,166 lines. Life and Living TV has 61 broadcasts, 25 with XP or recipe codes. `FluidCatalog` resolves RGB for 61/61 fluids. Ten are poisonous and 20 contain alcohol.
- `[PLANNED]` Towing, crash damage, more recipes, workstation replication (`0x012D`/`0x012E`), more carpentry, metalworking, farming, fishing, trapping, animals, radio playback and fluid mixing.

## Operations and extensions

[#12 closed](https://github.com/xhthc/Barricade/issues/12). All six crates have zero crate or module cycles and zero `unsafe` blocks. The 668 tests comprise 621 offline checks and 47 native `#[ignore]` checks. `korsai`: 347 baselined, 0 new, 0 notes. `deslop-please`: 30 allowed, `ok`, no `long-file` or `wide-directory` findings. [Contributor checks](../CONTRIBUTING.md).

`[PLANNED]` RCON, Workshop Lua mods and a server-side `mlua` plugin API.
