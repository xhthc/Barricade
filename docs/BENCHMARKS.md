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
| Barricade commit (2 / 32 / 100-player load) | `e9cc6bc` + `barricade-proxy bench` (`target/release/barricade-server.exe`: `4.29 MiB` / `4,495,360` bytes) |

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
./target/release/barricade-proxy bench --target 127.0.0.1:16261 --clients 32 --duration-secs 15 --chunk-burst
```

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

Run the local Build `42.23.0` format and item throughput tests (requires setting `PZ_GAME_DIR`):

```sh
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-formats --test muldraugh_smoke -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-server --test all_items_muldraugh -- --ignored --nocapture
```
