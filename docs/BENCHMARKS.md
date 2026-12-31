# Benchmarks

All Barricade measurements below were taken headless on a single Windows workstation without GUI clients unless labeled otherwise. Pending scenarios are marked `[PENDING]` and never extrapolated.

## Test host

| Field | Value |
| --- | --- |
| OS | Windows 11 Pro (`10.0.26300`, Build `26300`) |
| CPU | `Genuine Intel(R) 0000` (20 physical cores / 28 logical processors) |
| RAM | 32 GiB (`34,359,738,368` bytes) |
| Rust toolchain | `rustc 1.101.0 (4fe83d837 2026-12-22)` |
| Project Zomboid target | Build `42.23.0 bda9fe80f6` (`WorldVersion 253`) |
| Barricade commit (idle / formats) | `c884cab` (`target/release/barricade-server.exe`: `3.75 MiB` / `3,932,672` bytes) |
| Barricade commit (historical 2 / 32 / 100-player load) | `e9cc6bc` + `barricade-proxy bench` (`target/release/barricade-server.exe`: `4.29 MiB` / `4,495,360` bytes) |
| Barricade commit (TZ-30C RakNet 4 coalescing A/B) | `fe1a90a` (uncoalesced) vs `feat/neon-tz30c-raknet-coalescing` (coalesced) |

## Server memory and boot comparison

| Server build and scenario | Boot time | Private memory | Working set | Peak working set | Verification |
| --- | ---: | ---: | ---: | ---: | --- |
| **Barricade `--release`, Idle (0 players, `--game-dir`)** | **194 ms** (median of 3) | **58.16 MiB** (`60.98 MB`) | 61.32 MiB (`64.30 MB`) | 61.32 MiB (`64.30 MB`) | `[MEASURED]` (`c884cab`) |
| **Barricade `--release`, 2 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **59.19 MiB** (`62.06 MB`) | 63.64 MiB (`66.73 MB`) | 63.64 MiB (`66.73 MB`) | `[MEASURED]` (TZ-24) |
| **Barricade `--release`, 32 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **60.73 MiB** (`63.68 MB`) | 64.68 MiB (`67.82 MB`) | 64.92 MiB (`68.08 MB`) | `[MEASURED]` (TZ-24) |
| **Barricade `--release`, 100 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **63.96 MiB** (`67.06 MB`) | 68.02 MiB (`71.33 MB`) | 68.02 MiB (`71.33 MB`) | `[MEASURED]` (TZ-24) |
| Barricade `DEBUG`, 2 live stock clients in Muldraugh (TZ-11) | n/a | 38.78 MiB (`40.66 MB`) | 42.80 MiB (`44.88 MB`) | 54.08 MiB | `[HISTORICAL]` (TZ-11, pre-loot) |
| Vanilla Java `barricade_ref` (`-nosteam -Xms2g -Xmx4g`), Idle (0 players) | **25.4 s** | **787.7 MB** (`~751.2 MiB`) | 4,827.1 MB* | n/a | `[HISTORICAL]` (TZ-05B) |
| Vanilla Java `barricade_ref`, active players (2 / 32 / 100) | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` |

### Important methodology notes

1. **ZGC Working Set inflation on Windows:** The vanilla Build `42.23.0` Java server uses ZGC (`-Xms2g -Xmx4g`). On Windows, ZGC multi-maps the same physical heap pages into multiple virtual address ranges, inflating `WorkingSet64` to `4,827.1 MB`. **Private memory** (`60.98 MB` vs `787.7 MB` at idle) is the fair comparison metric.
2. **Why post-TZ-14B Release Idle (`58.16 MiB`) is higher than TZ-11 DEBUG (`38.78 MiB`):** TZ-11 ran before TZ-12B added startup loading of all vanilla Lua loot tables (`1,420` procedural tables + `1,715` room mappings) and full typed stats for all `5,093` Build `42.23.0` items. Post-TZ-14B loads those tables once into memory at boot (~`+20 MiB` static data) so runtime chunk loot rolls do zero disk I/O.
3. **What is loaded in the Release Idle run:** `516` tilesets (`60,779` sprites), `1,420` procedural + `1,715` room loot tables, `1,004` item script files (`5,093` items, `0` warnings), and Muldraugh spawnpoint metadata, bound to `127.0.0.1` UDP with a fresh isolated `--save-dir`.

### Raw `--release` idle runs (`c884cab`)

Each run launched `target\release\barricade-server.exe` against a fresh empty temp `--save-dir`, timed startup until `barricade-server listening on UDP`, waited 2 seconds at steady idle, recorded `Get-Process` counters, terminated the server, and deleted the temp directory.

| Run | Boot to UDP listen | `PrivateMemorySize64` | `WorkingSet64` | `PeakWorkingSet64` |
| --- | ---: | ---: | ---: | ---: |
| Run 1 | 205 ms | `61,140,992 B` (`58.31 MiB` / `61.14 MB`) | `64,765,952 B` (`61.77 MiB` / `64.77 MB`) | `64,765,952 B` (`61.77 MiB` / `64.77 MB`) |
| Run 2 (median) | **194 ms** | **`60,981,248 B` (`58.16 MiB` / `60.98 MB`)** | **`64,299,008 B` (`61.32 MiB` / `64.30 MB`)** | **`64,299,008 B` (`61.32 MiB` / `64.30 MB`)** |
| Run 3 | 189 ms | `60,891,136 B` (`58.07 MiB` / `60.89 MB`) | `64,102,400 B` (`61.13 MiB` / `64.10 MB`) | `64,102,400 B` (`61.13 MiB` / `64.10 MB`) |

Internal startup phase breakdown from Run 1 (`tracing` timestamps):
- `.tiles` definitions (`516` tilesets, `60,779` sprites): loaded first (~`53 ms` in isolated format test)
- Vanilla Lua loot tables (`1,420` procedural, `1,715` rooms): `+28 ms`
- Item catalog (`1,004` script files, `5,093` items, `0` warnings): `+89 ms`
- UDP bind and ready log: `+9 ms`

## Multi-player `--release` load benchmarks (2 / 32 / 100 headless clients)

Each scenario ran `target/release/barricade-server.exe` against the full Build `42.23.0` `--game-dir` (Muldraugh tilesets, loot tables, and 5,093-item catalog), a fresh temporary `--save-dir` deleted after the run, default settings (`zombies_enabled = false`), and a temporary TOML setting `max_players = 128` for the 100-client run.

`target/release/barricade-proxy.exe bench` drove `N` concurrent headless RakNet 4 UDP clients over localhost through the full handshake (`OpenConnectionRequest1/2`, `ConnectionRequest`, `NewIncomingConnection`), `0x2C`/`0x2D` RakVoice, `0x0001 Login` (`"42.23.0"`, unique `bot001..botN`), all six `0x002B` bootstrap sections (including multi-window ACKs), `0x0004`, `0x0002`, `0x0005 CreatePlayer`, `0x0003`, and `0x0006 PlayerConnect`. Upon admission (`0x0007`), each client requested all `169` Muldraugh chunks (`13x13` around `(10695, 9383)` via `0x0029`) and sent `8 Hz` reliable movement (`0x000D`) for `15 s` while ACKing incoming datagrams. Server memory was polled every `500 ms` during the live run via `Get-Process`; CPU is measured from `TotalProcessorTime` delta over wall time (`100%` = 1 full logical core).

| Clients | Admitted | Join p50 / p95 | Chunks received | S->C / C->S pkt/s | Private memory (peak) | Working set / Peak WS | Server CPU (1-core / host) | Disconnects / Timeouts / Errors |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **2** | 2 / 2 | 3.02 / 3.19 ms | 338 / 338 (100%) | 134.7 / 42.1 | 59.19 MiB (`62,062,592 B`) | 63.64 / 63.64 MiB | 0.81% / 0.03% | 0 / 0 / 0 |
| **32** | 32 / 32 | 29.62 / 34.44 ms | 5,408 / 5,408 (100%) | 9,883.9 / 1,120.1 | 60.73 MiB (`63,684,608 B`) | 64.68 / 64.92 MiB | 14.63% / 0.52% | 0 / 0 / 0 |
| **100** | 100 / 100 | 110.25 / 155.70 ms | 16,900 / 16,900 (100%) | 84,943.0 / 8,346.1 | 63.96 MiB (`67,063,808 B`) | 68.02 / 68.02 MiB | 110.61% / 3.95% | 0 / 0 / 0 |

### TZ-30C RakNet 4 MTU datagram coalescing A/B (`--release`, apples-to-apples)

Both builds ran on this host with identical `barricade-proxy bench --json` invocations against a fresh temp `--save-dir` (deleted afterward), a temp `max_players = 128` config, full Build `42.23.0` `--game-dir`, `--log-level warn`, and `zombies_enabled = false`. `avg_frames_per_datagram` is `app_frames_rx / data_datagrams_rx` (wire encapsulated frames per `DataDatagram`, excluding `0xC0` ACK and offline datagrams). Every row recorded `100%` admitted clients, `100%` requested chunks (`338`, `5,408`, `16,900`, or `0`), and `0` disconnects, `0` timeouts, and `0` errors.

| Scenario | Build | UDP dg/s | Data dg/s | App frames/s | Avg frames/dg | Join p50 / p95 | Private RAM (peak) | WS / Peak WS | Server CPU (1-core / host) | S->C / C->S MB |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| `2`p burst (`15 s`) | `fe1a90a` uncoalesced | 136.8 | 120.2 | 120.2 | 1.000 | 2.14 / 2.28 ms | 76.54 MiB | 79.91 / 83.26 MiB | 1.22% / 0.04% | 1.05 / 0.03 |
| `2`p burst (`15 s`) | Coalesced | 136.7 | 120.2 | 120.2 | 1.000 | 4.63 / 4.87 ms | 76.43 MiB | 79.97 / 83.28 MiB | 1.31% / 0.05% | 1.05 / 0.03 |
| `32`p burst (`15 s`) | `fe1a90a` uncoalesced | 9,997.5 | 9,733.3 | 9,733.3 | 1.000 | 22.12 / 38.80 ms | 78.75 MiB | 82.73 / 83.59 MiB | 19.80% / 0.71% | 23.24 / 0.49 |
| `32`p burst (`15 s`) | Coalesced | 9,538.2 | 9,272.4 | 9,725.4 | 1.049 | 32.80 / 45.67 ms | 79.10 MiB | 82.85 / 83.38 MiB | 15.89% / 0.57% | 23.21 / 0.49 |
| `100`p burst (`15 s`) | `fe1a90a` uncoalesced | 85,542.8 | 84,714.9 | 84,714.9 | 1.000 | 88.74 / 159.28 ms | 79.98 MiB | 84.25 / 84.25 MiB | 151.42% / 5.41% | 118.14 / 2.35 |
| `100`p burst (`15 s`) | Coalesced | **24,258.8** | **23,433.9** | 84,129.9 | **3.590** | 75.63 / 287.15 ms | 82.82 MiB | 87.08 / 87.08 MiB | **55.25% / 1.97%** | 114.45 / 1.62 |
| `100`p steady (`15 s`) | `fe1a90a` uncoalesced | 80,470.6 | 79,648.3 | 79,648.3 | 1.000 | 74.14 / 304.15 ms | 80.43 MiB | 84.57 / 84.57 MiB | 134.92% / 4.82% | 79.78 / 1.94 |
| `100`p steady (`15 s`) | Coalesced | **20,832.8** | **20,007.5** | 81,119.1 | **4.054** | 77.17 / 125.34 ms | 80.60 MiB | 84.67 / 84.67 MiB | **30.19% / 1.08%** | 76.48 / 1.20 |

Summary of measured TZ-30C deltas at 100 co-located players:

- `100p` chunk burst: UDP datagrams dropped `71.6%` (`85,542.8` -> `24,258.8` /s, `3.59` frames/datagram), C->S ACK traffic dropped `30.9%` (`2.35` -> `1.62` MB), and server CPU dropped `63.5%` (`151.42%` -> `55.25%` of one logical core).
- `100p` steady state: UDP datagrams dropped `74.1%` (`80,470.6` -> `20,832.8` /s, `4.05` frames/datagram), C->S ACK traffic dropped `38.0%` (`1.94` -> `1.20` MB), and server CPU dropped `77.6%` (`134.92%` -> `30.19%` of one logical core) while delivering `81,119.1` vs `79,648.3` app frames/s.
- Baseline Private RAM is higher than `e9cc6bc` (`76.5–80.4 MiB` vs `59.2–64.0 MiB`) because `fe1a90a` loads additional Build `42.23.0` character, zone, entity, vehicle, outfit, and recipe catalogs at startup.
- At `2p` and `32p`, frames arrive sparsely enough per peer on localhost that packing density stays near `1.00–1.05` frames/datagram without adding any artificial coalescing sleep.

### Bottleneck observations and caveats

1. **`O(N^2)` co-located movement fan-out dominates CPU and bandwidth at 100 players:** All 100 bots orbit the same Muldraugh spawn chunk `(10695, 9383)`. At `8 Hz`, `100` clients send `800` movement updates/sec and each update relays to `99` neighbors (`~79,200` S->C reliable frames/sec, `~92%` of the `1,288,485` S->C datagrams and `115.93 MB` transferred over `15.17 s`). Server CPU scales from `0.81%` (2p) to `14.63%` (32p) to `110.61%` of one core (100p across Tokio engine, RakNet transport, and forwarder tasks). Players spread across different towns are filtered by chunk interest (`player_relevant`), whereas stacking more than ~150 co-located players on one tile will saturate the single RakNet UDP loop and `mpsc(4096)` command forwarder well before memory becomes a limit.
2. **Per-player RAM overhead stays near `~50 KiB/player`:** Going from `2` to `100` active players with `16,900` streamed chunk requests adds `4.77 MiB` of private memory (`59.19 MiB` -> `63.96 MiB`), because tilesets, loot tables, and item definitions are loaded once at startup and chunk wire blobs are shared through the map cache.
3. **Chunk scheduler ceiling (`CHUNKS_PER_TICK = 64` at `20 Hz`):** `barricade-server` caps outbound terrain streaming at `64` chunks per tick (`1,280 chunks/sec` global). Delivering `16,900` chunks to `100` simultaneous joiners takes at least `13.2 s` purely from that cap; all `16,900` finished inside the `15 s` window with `0` server warnings.
4. **Loopback and feature scope:** Measurements ran on localhost UDP (sub-millisecond RTT, zero artificial packet loss) with zombies disabled (`zombies_enabled = false`) and headless bots (no inventory transfers, combat, or door toggles). Real WAN jitter, lossy links, and active zombie simulation (`--zombies`) will increase server CPU and retransmit pressure.

## `barricade-formats` and item-codec `--release` throughput

Measured directly on `c884cab` via the ignored local Build `42.23.0` release smoke tests (matching historical TZ-12B figures of `~50 ms` tilesets and `~13.7–15.2 ms` for 169 chunks):

| Operation (`--release`) | Dataset | Measured time | Result |
| --- | --- | ---: | --- |
| `TileDefinitions::load_from_game_dir` | `516` tilesets, `60,779` sprites | **53.34 ms** | 100% loaded |
| `NativeMapLoader` 13x13 chunk synthesis + `verify_iso_chunk_42_23` | `169` Muldraugh chunks (`23,392` tiles; `314.0 KiB` raw / `315.8 KiB` wire) | **14.08 ms** | `169 / 169` verified, `100.00%` sprites resolved |
| `NativeMapLoader::load_chunk_rooms` | `169` Muldraugh chunks (`42` chunks with `97` room entries across `12` room types) | **8.93 ms** | 100% exact per-square match |
| Full item wire roundtrip + 169-chunk loot roll + `world.barricadedb` v4 save/reload (`all_items_muldraugh`) | `5,092 / 5,092` non-`Animal` items (`12–74 B` blobs), `194 / 243` containers (`524` items, `300` types) | **0.32 s** (full test wall time) | `0` errors, `0` NPE traps, `0` re-seeded on reload |

## Comparison vs. Stock Java Build 42.23.0 Dedicated Server (Cold Boot & Idle)

Measured sequentially on this host with [tools/dev/bench-compare.ps1](../tools/dev/bench-compare.ps1) against clean, disposable temporary save/cache directories deleted after each run (`-IdleSecs 30`, no concurrent builds, no players connected). Both servers targeted Project Zomboid Build `42.23.0 bda9fe80f6`.

| Metric | Barricade (`f25eeb1`, Rust `--release`) | Stock Java Dedicated Server (`42.23.0`) | Delta |
| --- | ---: | ---: | ---: |
| Cold boot to ready log | **342.2 ms** (`0.342 s`) | 34,322.2 ms (`34.322 s`) | `100.3x` faster |
| Steady idle `PrivateMemorySize64` (`30 s`) | **73.72 MiB** (`77,303,808 B`) | 464.59 MiB (`487,153,664 B`) | `6.3x` lower (`-84.1%`) |
| Steady idle `WorkingSet64` (`30 s`) | **77.32 MiB** (`81,076,224 B`) | 4,191.86 MiB (`4,395,483,136 B`)* | `54.2x` lower* |
| Peak `WorkingSet64` | **82.84 MiB** (`86,859,776 B`) | 4,851.30 MiB (`5,086,961,664 B`)* | `58.6x` lower* |
| Release binary on disk | **5.79 MiB** (`6,075,904 B`) | n/a (full JRE + server distribution) | n/a |

*\*ZGC caveat on Windows: stock Java launched with `-XX:+UseZGC -Xms2g -Xmx4g -nosteam -servername=benchref` (matching `tools/dev/start-ref-server.ps1`; the stock `StartServer64_nosteam.bat` ships with `-Xms16g -Xmx16g`). ZGC backs the Java heap in shared section mappings and multi-maps heap views into multiple virtual address ranges, which inflates `WorkingSet64` (`4,191.86 MiB`) and keeps part of the `-Xms2g` heap outside `PrivateMemorySize64` (`464.59 MiB`).*

Scope and limits of this comparison:

- Measures **cold startup and 30 s idle footprints only**, not active-player simulation, combat, chunk streaming under WAN loss, or JVM steady-state GC behavior.
- Barricade boot/RAM on `f25eeb1` (`342.2 ms`, `73.72 MiB` private) is higher than historical `c884cab` (`194 ms`, `58.16 MiB`) because `f25eeb1` loads the Build `42.23.0` character, zone, entity, vehicle, outfit, and recipe catalogs at startup, and `bench-compare.ps1` polls stdout/stderr every `25 ms` from process spawn through `barricade-server listening on UDP`.
- Java boot (`34.322 s`) ran against a fresh `-cachedir` (`-servername=benchref`), waiting for `"SERVER STARTED"`, then holding `30 s` steady idle before termination and temp cleanup.

## Pending benchmarks

The following measurements do not exist yet and will be added once the relevant test harnesses and gameplay systems land:

- `[PENDING]` Barricade 32-player 1-hour soak test (tick-time p50/p95/p99, packet loss, RSS drift over 1 hour).
- `[PENDING]` Barricade 100-player load test with active zombies (`--zombies`) and simulated WAN latency/loss.
- `[PENDING]` Vanilla Java `42.23.0` server comparison with 2, 32, and 100 active players on identical hardware.

## Reproduce locally

Build the release server and benchmark driver binaries:

```sh
cargo build --release --locked -p barricade-server -p barricade-proxy
```

Run the headless multi-player benchmark against a running `barricade-server`:

```sh
./target/release/barricade-proxy bench --target 127.0.0.1:16261 --clients 32 --duration-secs 15 --chunk-burst --json
```

JSON output includes `udp_datagrams_rx`, `data_datagrams_rx`, `app_frames_rx`, and `avg_frames_per_datagram` alongside packet/byte rates and join percentiles.

Measure idle startup and steady memory on Windows PowerShell:

```powershell
$tmp = Join-Path $env:TEMP "barricade-bench"
New-Item -ItemType Directory -Path $tmp -Force | Out-Null
$p = Start-Process .\target\release\barricade-server.exe `
  -ArgumentList "--bind","127.0.0.1:16911","--game-dir","<path-to-ProjectZomboid>","--save-dir",$tmp,"--log-level","info" `
  -PassThru -NoNewWindow
Start-Sleep -Seconds 3
Get-Process -Id $p.Id | Select-Object ProcessName, PrivateMemorySize64, WorkingSet64, PeakWorkingSet64
Stop-Process -Id $p.Id
Remove-Item -Recurse -Force $tmp
```

Run the side-by-side cold boot and idle benchmark against a local licensed install:

```powershell
.\tools\dev\bench-compare.ps1 `
  -GameDir "<path-to-ProjectZomboid>" `
  -JavaServerDir "<path-to-ProjectZomboidDedicatedServer>" `
  -IdleSecs 30
```

Run the local Build `42.23.0` format and item throughput tests (requires setting `PZ_GAME_DIR`):

```sh
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-formats --test muldraugh_smoke -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-server --test all_items_muldraugh -- --ignored --nocapture
```
