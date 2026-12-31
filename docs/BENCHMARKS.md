# Benchmarks

The [32-bot runs](#32-bot-soak-and-wan-impairment) measure a running release server under sustained load and simulated network loss. The [RakNet 4 A/B runs](#raknet-4-mtu-coalescing) compare two earlier builds. The [relay test](#wan-simulation) checks channel ordering. The [Java comparison](#cold-boot-and-idle) covers startup and idle only. Each result belongs to the revision shown. The [154-opcode workspace](STATUS.md) has no post-merge timing run yet.

## Test host

| Field | Value |
| --- | --- |
| OS | Windows 11 Pro (`10.0.26300`, Build `26300`) |
| CPU | `Genuine Intel(R) 0000` (20 physical cores / 28 logical processors) |
| RAM | 32 GiB (`34,359,738,368` bytes) |
| Rust toolchain | `rustc 1.101.0 (4fe83d837 2026-12-22)` |
| Project Zomboid target | Build `42.23.0 bda9fe80f6` (`WorldVersion 253`) |
| Barricade commit (historical idle / formats) | `c884cab` (`target/release/barricade-server.exe`: `3.75 MiB` / `3,932,672` bytes) |
| Barricade commit (historical 2 / 32 / 100-player load) | `e9cc6bc` + `barricade-proxy bench` (`target/release/barricade-server.exe`: `4.29 MiB` / `4,495,360` bytes) |
| Barricade commits (TZ-30C RakNet 4 A/B) | `fe1a90a` (coalescing off) and `f25eeb1` (on) |
| Barricade commit (TZ-30D cold boot and idle) | `f25eeb1` (`--release`, `5.79 MiB`) |

## 32-bot soak and WAN impairment

TZ-35B (`26eba97`) ran `barricade-server` and `barricade-proxy bench` in `--release` on localhost with Build `42.23.0` data. Each run used a fresh save and 32 headless RakNet clients requesting 169 chunks each. The WAN run injected loss and jitter at the client in both directions. No retail client or external network was involved.

| Workload | Admitted | Chunks received | Join p50 / p95 | Average CPU, one logical core | Disconnects / timeouts / errors |
| --- | ---: | ---: | ---: | ---: | ---: |
| 60 s soak, 10 s samples | 32/32 | 5,408/5,408 | 30.18 / 43.62 ms | 10.04% | 0 / 0 / 0 |
| 15 s WAN, 5 s samples | 32/32 | 5,408/5,408 | 1,527.94 / 2,102.36 ms | 31.24% | 0 / 0 / 0 |

### Private memory during the 60-second soak

| Elapsed (s) | Private memory (MiB) | Working set (MiB) | Interval CPU (%) |
| ---: | ---: | ---: | ---: |
| 0.000 | 83.828 | 86.875 | 0.00 |
| 10.353 | 88.012 | 92.105 | 23.85 |
| 20.356 | 88.043 | 92.141 | 5.94 |
| 30.358 | 87.848 | 92.020 | 6.40 |
| 40.362 | 87.848 | 92.023 | 6.25 |
| 50.355 | 87.848 | 92.023 | 6.88 |
| 60.365 | 88.375 | 92.660 | 10.46 |

Private memory held at **87.848 MiB** at the three samples from 30.4 to 50.4 s (+0.000 MiB drift). From the pre-join sample through autosave and disconnect processing, the increase was +4.547 MiB. The one-hour test remains pending.

### WAN loss and jitter

The [proxy](../crates/barricade-proxy/src/bench/impairment.rs) applied a 5% drop probability and 0–40 ms jitter independently to outgoing (TX) and incoming (RX) UDP traffic. The 15 s workload took 17.877 s including admission.

| Client-side counter | TX | RX | Total |
| --- | ---: | ---: | ---: |
| Dropped datagrams | 2,587 | 8,074 | 10,661 |
| Jitter-delayed datagrams | 48,639 | 150,369 | 199,008 |

All 32 clients joined and received 100% of the requested chunks despite the drops. These counters measure injected loss and delay. They do not track retransmission of each dropped datagram. The [separate relay test](#wan-simulation) checks reliable and unreliable delivery per channel.

## Historical boot and load results

These earlier runs used different revisions and sampling windows. The TZ-05B Java sample was idle only. On Windows, ZGC maps shared heap pages more than once, inflating the working set. Private memory misses part of the shared heap. Neither counter gives exact physical savings.

| Server build and scenario | Boot time | Private memory | Working set | Peak working set | Verification |
| --- | ---: | ---: | ---: | ---: | --- |
| **Barricade `--release`, Idle (0 players, `--game-dir`)** | **194 ms** (median of 3) | **58.16 MiB** (`60.98 MB`) | 61.32 MiB (`64.30 MB`) | 61.32 MiB (`64.30 MB`) | `[MEASURED]` (`c884cab`) |
| **Barricade `--release`, 2 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **59.19 MiB** (`62.06 MB`) | 63.64 MiB (`66.73 MB`) | 63.64 MiB (`66.73 MB`) | `[MEASURED]` (TZ-24) |
| **Barricade `--release`, 32 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **60.73 MiB** (`63.68 MB`) | 64.68 MiB (`67.82 MB`) | 64.92 MiB (`68.08 MB`) | `[MEASURED]` (TZ-24) |
| **Barricade `--release`, 100 players (`--chunk-burst`, 15 s, Muldraugh)** | n/a | **63.96 MiB** (`67.06 MB`) | 68.02 MiB (`71.33 MB`) | 68.02 MiB (`71.33 MB`) | `[MEASURED]` (TZ-24) |
| Barricade `DEBUG`, 2 live stock clients in Muldraugh (TZ-11) | n/a | 38.78 MiB (`40.66 MB`) | 42.80 MiB (`44.88 MB`) | 54.08 MiB | `[HISTORICAL]` (TZ-11, pre-loot) |
| Vanilla Java `barricade_ref` (`-nosteam -Xms2g -Xmx4g`), idle (0 players) | 25.4 s | 787.7 MB (`~751.2 MiB`) | 4,827.1 MB | n/a | `[HISTORICAL]` (TZ-05B) |
| Vanilla Java `barricade_ref`, active players (2 / 32 / 100) | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` | `[PENDING]` |

TZ-11 predates the loot and item catalogs. The `c884cab` release run loaded 516 tilesets (60,779 sprites), 1,420 procedural loot tables, 1,715 room mappings, 1,004 item script files (5,093 items) and Muldraugh spawnpoints before accepting players on loopback.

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

### Historical load before coalescing (TZ-24)

Each scenario ran `target/release/barricade-server.exe` against the full Build `42.23.0` `--game-dir` (Muldraugh tilesets, loot tables, and 5,093-item catalog), a fresh temporary `--save-dir` deleted after the run, default settings (`zombies_enabled = false`), and a temporary TOML setting `max_players = 128` for the 100-client run.

`target/release/barricade-proxy.exe bench` drove `N` concurrent headless RakNet 4 UDP clients over localhost through the full handshake (`OpenConnectionRequest1/2`, `ConnectionRequest`, `NewIncomingConnection`), `0x2C`/`0x2D` RakVoice, `0x0001 Login` (`"42.23.0"`, unique `bot001..botN`), all six `0x002B` bootstrap sections (including multi-window ACKs), `0x0004`, `0x0002`, `0x0005 CreatePlayer`, `0x0003`, and `0x0006 PlayerConnect`. Upon admission (`0x0007`), each client requested all `169` Muldraugh chunks (`13x13` around `(10695, 9383)` via `0x0029`) and sent `8 Hz` reliable movement (`0x000D`) for `15 s` while ACKing incoming datagrams. Server memory was polled every `500 ms` during the live run via `Get-Process`; CPU is measured from `TotalProcessorTime` delta over wall time (`100%` = 1 full logical core).

| Clients | Admitted | Join p50 / p95 | Chunks received | S->C / C->S pkt/s | Private memory (peak) | Working set / Peak WS | Server CPU (1-core / host) | Disconnects / Timeouts / Errors |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| **2** | 2 / 2 | 3.02 / 3.19 ms | 338 / 338 (100%) | 134.7 / 42.1 | 59.19 MiB (`62,062,592 B`) | 63.64 / 63.64 MiB | 0.81% / 0.03% | 0 / 0 / 0 |
| **32** | 32 / 32 | 29.62 / 34.44 ms | 5,408 / 5,408 (100%) | 9,883.9 / 1,120.1 | 60.73 MiB (`63,684,608 B`) | 64.68 / 64.92 MiB | 14.63% / 0.52% | 0 / 0 / 0 |
| **100** | 100 / 100 | 110.25 / 155.70 ms | 16,900 / 16,900 (100%) | 84,943.0 / 8,346.1 | 63.96 MiB (`67,063,808 B`) | 68.02 / 68.02 MiB | 110.61% / 3.95% | 0 / 0 / 0 |

## RakNet 4 MTU coalescing

TZ-30C compared `fe1a90a` with `f25eeb1` in `--release` on localhost. Each run lasted 15 seconds. The bots moved together at 8 Hz near the Muldraugh spawn. In the burst runs each bot also requested 169 chunks. The steady run sent movement only. The table reports CPU both as a percentage of one logical core and as a percentage of the entire host.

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
- At 100 bots, burst join p95 rose from `159.28` to `287.15 ms`; steady join p95 fell from `304.15` to `125.34 ms`. The two-bot burst used slightly more CPU with coalescing (`1.22%` to `1.31%`).
- At `2p` and `32p`, frames arrive sparsely enough per peer on localhost that packing density stays near `1.00–1.05` frames/datagram without adding any artificial coalescing sleep.

### Scope and limits

At 100 bots the server can relay 800 movement updates per second to 99 neighbors each, about 79,200 frames/s. Spatial filtering helps when players spread out. Direct per-peer queues replaced the shared forwarder in `ae438f3`. [MTU coalescing](../crates/barricade-raknet/src/server/session.rs) packs more frames into each datagram. Both 100-bot runs stayed below one core with coalescing ([#13 closed](https://github.com/xhthc/Barricade/issues/13)). The bots did not fight, move items or operate doors. These results do not set a player limit.

The chunk scheduler sends at most 64 chunks per tick at the default 20 Hz (1,280 chunks/s). At that rate 16,900 chunks take at least 13.2 seconds. Both builds delivered all 16,900 within the 15-second window.

## WAN simulation

TZ-30D (`ad332ee`) ran a [separate UDP relay test](../crates/barricade-raknet/tests/adversarial.rs) with a deterministic 10% loss target and burst reordering. In the recorded run, the relay dropped 15 of 149 data datagrams (10.1%) and reordered 92. Four `ReliableOrdered` channels delivered 60 messages each, `240 / 240` in exact per-channel order. The receiver filtered repeated wire frames before delivery: 0 duplicate messages reached the application. The `UnreliableSequenced` channel received 107 of 120 messages; none of the 13 lost messages were retransmitted.

Split reassembly drained to zero. A [companion virtual-clock test](../crates/barricade-raknet/src/server/tests.rs) checked that final ACKs left `in_flight == 0`, no pending retries and empty reorder queues. This test did not use the 100-bot workload.

```sh
cargo test --locked -p barricade-raknet wan_10pct -- --nocapture
```

## `barricade-formats` and item-codec `--release` throughput

Measured directly on `c884cab` via the ignored local Build `42.23.0` release smoke tests (matching historical TZ-12B figures of `~50 ms` tilesets and `~13.7–15.2 ms` for 169 chunks):

| Operation (`--release`) | Dataset | Measured time | Result |
| --- | --- | ---: | --- |
| `TileDefinitions::load_from_game_dir` | `516` tilesets, `60,779` sprites | **53.34 ms** | 100% loaded |
| `NativeMapLoader` 13x13 chunk synthesis + `verify_iso_chunk_42_23` | `169` Muldraugh chunks (`23,392` tiles; `314.0 KiB` raw / `315.8 KiB` wire) | **14.08 ms** | `169 / 169` verified, `100.00%` sprites resolved |
| `NativeMapLoader::load_chunk_rooms` | `169` Muldraugh chunks (`42` chunks with `97` room entries across `12` room types) | **8.93 ms** | 100% exact per-square match |
| Full item wire roundtrip + 169-chunk loot roll + `world.barricadedb` v4 save/reload (`all_items_muldraugh`) | `5,092 / 5,092` non-`Animal` items (`12–74 B` blobs), `194 / 243` containers (`524` items, `300` types) | **0.32 s** (full test wall time) | `0` errors, `0` NPE traps, `0` re-seeded on reload |

## Cold boot and idle

[bench-compare.ps1](../tools/dev/bench-compare.ps1) ran each server in turn on the same uncontended host. Both used fresh temporary save or cache directories with no players connected. The script timed process startup to the ready log, sampled memory after 30 seconds idle and removed the temporary directories. The comparison covers only startup and idle.

| Metric | Barricade (`f25eeb1`, Rust `--release`) | Stock Java Dedicated Server (`42.23.0`) | Java / Barricade |
| --- | ---: | ---: | ---: |
| Cold boot to ready log | **342.2 ms** (`0.34 s`) | 34,322.2 ms (`34.322 s`) | 100.3× |
| Steady idle `PrivateMemorySize64` (`30 s`) | **73.72 MiB** (`77,303,808 B`) | 464.59 MiB (`487,153,664 B`) | 6.3× |
| Steady idle `WorkingSet64` (`30 s`) | **77.32 MiB** (`81,076,224 B`) | 4,191.86 MiB (`4,395,483,136 B`) | 54.2× |
| Peak `WorkingSet64` | **82.84 MiB** (`86,859,776 B`) | 4,851.30 MiB (`5,086,961,664 B`) | 58.6× |
| Release binary on disk | **5.79 MiB** (`6,075,904 B`) | n/a (full JRE + server distribution) | n/a |

**Windows ZGC caveat:** Java ran with `-XX:+UseZGC -Xms2g -Xmx4g -nosteam -servername=benchref`. The stock `StartServer64_nosteam.bat` ships with `-Xms16g -Xmx16g`. ZGC maps the same heap pages at multiple addresses, inflating the working set. Private memory excludes part of that shared heap. Neither ratio measures physical RAM savings.

The ready markers were `barricade-server listening on UDP` and `SERVER STARTED`. The script polled Barricade output every 25 ms. The older `c884cab` run used a different binary and a two-second idle sample. The measurements do not isolate the cost of individual startup changes.

## Pending benchmarks

- `[PENDING]` Barricade 32-player 1-hour soak test (tick-time p50/p95/p99, packet loss, RSS drift over 1 hour).
- `[PENDING]` Barricade 100-player load test with active zombies (`--zombies`) and simulated WAN latency/loss.
- `[PENDING]` Vanilla Java `42.23.0` server comparison with 2, 32, and 100 active players on identical hardware.

## Reproduce locally

Build the release server and benchmark driver binaries:

```sh
cargo build --release --locked -p barricade-server -p barricade-proxy
```

For the soak and WAN runs, start the server with a fresh `--save-dir` for each run. Allow at least 32 clients. Run one of these commands in a second terminal, then stop the server before switching workloads:

```sh
./target/release/barricade-server --bind 127.0.0.1:16261 --game-dir "<path-to-ProjectZomboid>" --save-dir "<fresh-save-dir>" --log-level warn
```

```sh
./target/release/barricade-proxy bench --target 127.0.0.1:16261 --clients 32 --chunk-burst --duration-secs 60 --sample-interval-secs 10 --json
./target/release/barricade-proxy bench --target 127.0.0.1:16261 --clients 32 --chunk-burst --duration-secs 15 --sample-interval-secs 5 --wan-loss-pct 5 --wan-jitter-ms 40 --json
```

For the A/B workload, run each release server on `127.0.0.1:16261` with the full `--game-dir`, a fresh `--save-dir`, `--log-level warn`, zombies off and a `--config` file containing `max_players = 128`. Use the same benchmark driver for both servers. In a separate terminal, repeat the burst command for 2, 32 and 100 clients. Omit `--chunk-burst` for the 100-client steady run.

```sh
./target/release/barricade-proxy bench --target 127.0.0.1:16261 --clients 32 --duration-secs 15 --chunk-burst --json
```

JSON output includes `udp_datagrams_rx`, `data_datagrams_rx`, `app_frames_rx`, and `avg_frames_per_datagram` alongside packet/byte rates and join percentiles.

Stop the load-test server before running the cold boot and idle comparison in Windows PowerShell. Use a licensed installation and a free UDP port. The script starts both servers itself. Pass `-BarricadeExe` to select a specific release binary.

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
