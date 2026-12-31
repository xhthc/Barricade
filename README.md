<div align="center">

<img src="assets/barricade.png" width="128" alt="Barricade">

<h1>Barricade</h1>

<p>A Rust dedicated server for Project Zomboid Build 42.23.0</p>
<p><strong><a href="https://xhthc.github.io/Barricade/">Website (xhthc.github.io/Barricade)</a></strong></p>
<p><strong>English</strong> · <a href="README_RU.md">Русский</a></p>

<p>
  <a href="https://github.com/xhthc/Barricade/actions/workflows/ci.yml"><img src="https://github.com/xhthc/Barricade/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="#clean-room-and-license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0"></a>
  <a href="docs/protocol/README.md"><img src="https://img.shields.io/badge/PZ%20Build-42.23.0-informational" alt="Target: PZ Build 42.23.0"></a>
</p>

<p>
  <a href="#screenshots">Screenshots</a> ·
  <a href="#quick-start">Quick start</a> ·
  <a href="#what-works-right-now">Status</a> ·
  <a href="#benchmarks">Benchmarks</a> ·
  <a href="docs/protocol/README.md">Protocol</a> ·
  <a href="#known-issues">Known issues</a> ·
  <a href="#roadmap">Roadmap</a> ·
  <a href="CONTRIBUTING.md">Contributing</a>
</p>

</div>

Barricade reads Muldraugh from your licensed Steam installation and talks to unmodified clients over RakNet 4 UDP. The server checks who owns each item, reserves it during a transfer and saves the result. If two players reach for the same item, only one can take it.

> [!WARNING]
> **Pre-alpha. Test locally on `127.0.0.1` with `-nosteam`.** The stock protocol is unencrypted. Live Steam ticket verification [#1](https://github.com/xhthc/Barricade/issues/1) blocks public hosting. `--steam-auth-required` stops startup with `SteamAuthNotConfigured`. See [Security](SECURITY.md).

Target: `42.23.0 bda9fe80f6`, `WorldVersion 253`. The [registry](crates/barricade-protocol/src/registry.rs) covers `154 / 306` top-level opcodes (50.3%). This count excludes two RakVoice frames (`0x2C`, `0x2D`) and the nested combat targets `0x0099..=0x009E` inside `0x0098`. Typed `NetTimedAction` handlers cover `53` actions. [Verification log](docs/STATUS.md): `668` tests passed (`621` offline + `47` native).

## Screenshots

<table width="100%" style="display:block"><tbody style="display:block">
  <tr style="display:flex;flex-wrap:wrap">
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/01-muldraugh-multiplayer.png"><img width="100%" src="assets/screenshots/01-muldraugh-multiplayer.png" alt="Both clients see the open door and a Say message outside the spawn house"></a><br><sub>Muldraugh co-op: shared door and chat</sub></td>
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/02-inventory-timed-transfer.png"><img width="100%" src="assets/screenshots/02-inventory-timed-transfer.png" alt="Green progress bar while taking an item from a kitchen container"></a><br><sub>Timed kitchen transfer with duplicate protection</sub></td>
  </tr>
  <tr style="display:flex;flex-wrap:wrap">
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/04-muldraugh-trees-zombies.png"><img width="100%" src="assets/screenshots/04-muldraugh-trees-zombies.png" alt="Zombies approaching a player at a chain-link fence in Muldraugh"></a><br><sub>Seasonal trees, bushes and live zombies</sub></td>
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/05-highway-streaming-zombies.png"><img width="100%" src="assets/screenshots/05-highway-streaming-zombies.png" alt="Road and shoulders continue past x=10640 with zombies by the roadside"></a><br><sub>Streaming the four-lane Muldraugh highway</sub></td>
  </tr>
</tbody></table>

<details>
<summary>More screenshots</summary>

<table width="100%" style="display:block"><tbody style="display:block">
  <tr style="display:flex;flex-wrap:wrap">
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/03-equip-and-inventories.png"><img width="100%" src="assets/screenshots/03-equip-and-inventories.png" alt="Two players outside the house with their inventories open"></a><br><sub>Fire Axe equip sync on two clients</sub></td>
    <td width="50%" align="center" style="flex:1 1 260px;min-width:0"><a href="assets/screenshots/06-first-kill-death-screen.png"><img width="100%" src="assets/screenshots/06-first-kill-death-screen.png" alt="Survived 14 minutes 48 seconds and killed one zombie"></a><br><sub>0x0016 PlayerDeath summary</sub></td>
  </tr>
</tbody></table>

[Screenshot index, dimensions and playtest revisions](assets/screenshots/README.md)

</details>

These captures (TZ-14B `c884cab` and `093585d`) revisit TZ-11 co-op and predate clothed zombies, vehicles and the forest fix. Next: English Build `42.23.0` captures of driving, the forest and the Admin Panel.

## Quick start

Install Git and Rust `1.101` or newer. The default tests run without game files. To play, install Project Zomboid `42.23.0` and replace the path below. Use a fresh save directory or back up your world first. Older servers cannot read `VEH6` saves.

```sh
git clone https://github.com/xhthc/Barricade.git
cd Barricade
cargo test --workspace --locked
cargo build --release --locked -p barricade-server
./target/release/barricade-server \
  --bind 127.0.0.1:16261 --game-dir "<path-to-ProjectZomboid>" \
  --save-dir ./barricade-test --sandbox-preset Outbreak --zombies
```

Launch a stock client with `-nosteam` and a separate `-cachedir`. Join `127.0.0.1:16261`. Press `Ctrl+C` in the server terminal to save `world.barricadedb` and stop.

- `--sandbox-preset` accepts `Apocalypse` (default), `Extinction`, `Outbreak`, `Rising` or `SixMonthsLater`. Omit `--zombies` to leave zombies off. Vehicles load by default with the game catalog; `--no-vehicles` disables them.
- `--admin-users dev1` grants a persistent Admin role after local credential verification. Guests in the default `Open` mode cannot claim it. For a fresh local account, see [account setup](SECURITY.md#local-administrators).

On Windows, the [isolated launchers](tools/dev/README.md) can start the server and two clients instead:

```powershell
.\tools\dev\play-barricade.ps1 -Players 2 -Release -Zombies -SandboxPreset Outbreak
```

## What works right now

### `[LIVE-VERIFIED]` Stock clients

- Two clients explored Muldraugh, opened a shared door, moved loot with a progress bar, toggled a stove and used `General` and `Say` chat. Both logs showed zero Java exceptions in the nine-minute test. Players and zombies broke windows.
- The four-lane highway streamed past `x=10640`. The player confirmed the forest fix on `9754341` and saw zombies on the rural highway on `149b428`.
- Outdoor zombies wore clothes. Players could stomp them, loot clothed corpses and carry a Fire Axe on `Back` (hotbar `1`). Bites, scratches and lacerations caused multiple wounds and bleeding. Bandaging showed a progress bar and `Перевязано`; death opened the `0x0016` summary.
- On `149b428`, the coalesced RakNet session stayed connected. Admin `dev1` used NoClip, invisibility, God Mode and climate controls in the stock Admin Panel. The Sheriff Chevalier Nyala reached fourth gear, its headlights and taillights worked at night, and Mechanics listed 41 parts.

### `[E2E-VERIFIED]` Headless UDP tests

| Area | Tested behavior |
| --- | --- |
| Residential safehouses | `0x0117..0x011E` and `0x0120`. The server checks a room allowlist and blocks trespassing and unauthorized looting. `SFH1` preserves claims and membership. Admin safezones (`0x011F`) and War rules remain open. |
| Factions | `0x00F5..0x00FE`: invites, tags and colors, private faction chat, PvP preferences and `FAC1` saves. |
| Two-phase trading | `0x0105..0x010A`. Both players confirm the offers before the server swaps ownership atomically. Cancellation or disconnect before commit releases both reservations. The server rejects nonempty bags. |
| Construction and furniture | `BuildAction` (`0x007B`) checks `EntityBuildCatalog` and consumes materials. Zombies destroyed a `LogWall`. `ISMoveablesAction` (`0x007A`) handles pickup and placement; `0x007E` removes the placed item from inventory. `BLD1` restores changes. Rain collectors and multi-tile furniture remain unsupported. |
| Occupations and traits | The server reads `CharacterCatalog` and saves the profile in `CHR1`. Transfer time: Dextrous 0.5×, All Thumbs 2×. Organized increased capacity and `FastLearner` boosted foraging XP. Disorganized (capacity) and Thick Skinned and Thin Skinned (injury risk) still need individual UDP tests. |
| Nutrition and temperature | A calorie deficit reduced weight. In cold rain, the character wearing a jacket stayed warmer and drier. The server uses a simplified heat balance. The stock game models 17 thermal nodes. |
| Login and saves | PBKDF2 in `accounts.barricadedb`, optional `0x0000` checksums, `0x0130` roles and RBAC, default loopback guard, `0x0004` character resume and v5 saves. The sandbox loader covers `269/269` options and five presets; gameplay effects vary. |
| House and inventory (Wave 2) | Curtains, sheets, ropes, barricades, tree chopping, books, pills, water, rest and backpack transfers (`0x08`). Later tests covered native class-8 `IsoCurtain`, `LockedHouses` and stable screwdriver model indices (`BH2`) after transfer and restart. |
| Combat and world (Wave 3) | Eight firearm actions and `0x00AE` empty shots, advancing clock and climate, `WaterShut`, `ElecShut`, `IsoGenerator`, Knox infection and reanimation. |
| Crafting and cooking (Wave 4) | `MakeMeatPatty`, `RipSheets`, `OpenCannedFood` and `DisinfectBandage`. Oven updates (`0x0088`) track food from raw to cooked to burnt. |
| Vehicles | Seat and trunk capacity, fuel gauge data, door sync, horn, lightbar, siren, `WorldSound` and `VEH6` persistence. Dashboard readings and audio still need a client check. |
| Health and exploration | 3D bandage data (`0x0011`), healing, seven `ISFitnessAction` exercises and XP (`0x00AC`), server-validated foraging (`0x001E..0x0020`) and the `ZombiePopulationDirector` moving zombies between virtual counts and active spawns (`ZPOP`). |

### `[UNIT-VERIFIED]` Game data and local checks

`barricade-formats` reads 5,093 items (5,092 non-`Animal` wire round trips), 409 outfits with 1,495 clothing GUIDs, 965 recipes and 241 vehicles. Character data covers 25 occupations, 97 traits, 24 skillbook series and 35 perks. Muldraugh has 37,316 zones including 9,686 parking stalls. The build catalog contains 219 `BuildRecipe` entities.

`RadioCatalog` reads 19 channels including dynamic AEBS (`EMRG-711984`), 1,123 broadcasts including ads and 13,166 lines. Of 61 Life and Living TV broadcasts, 25 carry XP or recipe codes. `FluidCatalog` resolves RGB for 61/61 fluids. Ten are poisonous and 20 contain alcohol. These checks cover parsing. Playback and fluid mixing remain open.

Five class-29 streetlight records match the reference save. The launcher sets Slot 1 volume to 10 and mutes Slot 2. Night lighting and sound playback still need a live check.

## Benchmarks

### 32 bots: 60-second soak and WAN impairment

In [two release runs](docs/BENCHMARKS.md#32-bot-soak-and-wan-impairment) on `26eba97`, `barricade-proxy bench` connected to a local server. Each run admitted 32/32 bots and delivered 5,408/5,408 chunks with zero disconnects, timeouts or errors.

- **60 s soak:** Private memory held at 87.848 MiB across three samples from 30.4 to 50.4 s (+0.000 MiB drift). The full run went from 83.828 to 88.375 MiB. CPU averaged 10.04% of one logical core.
- **15 s WAN test:** With 5% loss and 0–40 ms jitter in each direction, the proxy dropped 10,661 UDP datagrams and delayed 199,008. All requested chunks arrived despite the loss.

### Cold boot and idle: Rust vs stock Java 42.23.0

The servers ran one at a time on an uncontended Windows 11 Pro host, with fresh saves and **no players**. Boot ends at the ready log. Memory readings follow 30 seconds idle. Java ran with `-XX:+UseZGC -Xms2g -Xmx4g -nosteam`.

| Server | Cold boot | Private | Working set | Peak working set | Release binary |
| --- | ---: | ---: | ---: | ---: | ---: |
| Barricade `f25eeb1` | 342.2 ms (0.34 s) | 73.72 MiB | 77.32 MiB | 82.84 MiB | 5.79 MiB |
| Stock Java | 34.322 s | 464.59 MiB | 4,191.86 MiB | 4,851.30 MiB | JRE + server |

Java took 100.3× as long to start and reported 6.3× the private memory. On Windows, ZGC maps the same heap pages at multiple addresses, inflating the working set. Private memory excludes part of that shared heap. Neither counter gives exact physical savings. There is no Java comparison under player load.

### RakNet 4 MTU coalescing

`fe1a90a` (off) to `f25eeb1` (on), `--release`, 15 seconds per run. Bots moved together on localhost without zombies or simulated loss. Burst runs also requested 169 chunks per bot. CPU uses one logical core as 100%. Memory and frame density below are for coalescing on.

| Bots and workload | Chunks delivered | CPU off → on | UDP datagrams/s off → on | Frames/data datagram | Peak private |
| --- | ---: | ---: | ---: | ---: | ---: |
| 2 burst | 338/338 | 1.22% → 1.31% | 136.8 → 136.7 | 1.00 | 76.43 MiB |
| 32 burst | 5,408/5,408 | 19.80% → 15.89% | 9,997.5 → 9,538.2 | 1.05 | 79.10 MiB |
| 100 burst | 16,900/16,900 | 151.42% → 55.25% (−63.5%) | 85,542.8 → 24,258.8 (−71.6%) | 3.59 | 82.82 MiB |
| 100 steady | 0 requested | 134.92% → 30.19% (−77.6%) | 80,470.6 → 20,832.8 (−74.1%) | 4.05 | 80.60 MiB |

All bots joined with zero disconnects, timeouts or errors. At 100 bots, burst join p95 rose from 159.28 to 287.15 ms. [Method, raw results and commands](docs/BENCHMARKS.md).

In the recorded [WAN simulation](crates/barricade-raknet/tests/adversarial.rs), the relay dropped 15 of 149 datagrams (10.1%, deterministic 10% target) and reordered bursts. Four reliable channels delivered `240 / 240` messages in order per channel, with zero duplicate deliveries. The fifth, unreliable channel had zero retransmits. A [companion test](crates/barricade-raknet/src/server/tests.rs) verified `in_flight == 0` after ACKs.

## Known issues

[11 issues closed](https://github.com/xhthc/Barricade/issues?q=is%3Aissue%20is%3Aclosed), including local authentication and RBAC (#2), module cycles and file size (#12), and the 100-bot CPU target (#13). Three remain open:

- [#1](https://github.com/xhthc/Barricade/issues/1) **P0:** verify live `SteamGameServer` tickets and revocations before public hosting.
- [#9](https://github.com/xhthc/Barricade/issues/9) Check the road shadow in game. Static overlay grouping matched across 1,219 chunks.
- [#14](https://github.com/xhthc/Barricade/issues/14) Check zombie population, ownership changes and corpse placement in longer stock-client sessions.

See [known limitations](docs/KNOWN_ISSUES.md) for movement checks, unsupported entities and remaining client tests.

## Roadmap

M0–M2 cover login, native multiplayer and inventory. M3 needs the zombie and Steam checks above. M4 extends the tested recipes and driving to more workstations, towing and collision damage. M5 includes Workshop mods, `mlua` plugins, a 32-player one-hour soak and a 100-bot run combining zombies with simulated WAN loss. [Subsystem roadmap](docs/ROADMAP.md).

## Repository layout and protocol coverage

| Crate | Responsibility |
| --- | --- |
| [barricade-core](crates/barricade-core) | IDs, coordinates, ticks and delivery modes |
| [barricade-raknet](crates/barricade-raknet) | UDP sessions, ordering, retries, split reassembly and MTU coalescing |
| [barricade-protocol](crates/barricade-protocol) | Packet registry, bounded codecs and typed actions |
| [barricade-formats](crates/barricade-formats) | Map chunks, game catalogs, loot and sandbox presets |
| [barricade-proxy](crates/barricade-proxy) | Local capture, inspection, comparisons and benchmark bots |
| [barricade-server](crates/barricade-server) | Accounts, gameplay, per-peer queues and world saves |

All six crates have zero `unsafe` blocks and no dependency cycles between crates or modules. `korsai`: 347 baselined, 0 new, 0 notes. `deslop-please`: 30 allowed, `ok`, 0 `long-file` or `wide-directory` findings. The 47 native `#[ignore]` tests use `PZ_GAME_DIR` and `BARRICADE_SANDBOX_DIR`; see [Contributing](CONTRIBUTING.md).

[Architecture](docs/ARCHITECTURE.md) · [306-opcode reference](docs/protocol/README.md) · [Capture notes](docs/PROTOCOL.md) · [Steam authentication](docs/STEAM_AUTH.md) · [Changelog](CHANGELOG.md) · [Report a bug](https://github.com/xhthc/Barricade/issues/new?template=bug_report.yml) · [Discussions](https://github.com/xhthc/Barricade/discussions/15)

## Clean room and license

Barricade is an independent clean-room implementation. The Indie Stone owns the Project Zomboid trademark and has no affiliation with this project. The repository includes no game source or extracted game assets. The screenshots document interoperability and will be removed at the rights holder’s request.

Choose [MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE) for the original code. Neither license grants rights to Project Zomboid or its assets.
