# Local Project Zomboid 42.23.0 tests on Windows

Run the scripts from the repository root in Windows PowerShell 5.1 or PowerShell 7+. They use separate profiles for Build `42.23.0 bda9fe80f6` (`WorldVersion 253`). Keep `-nosteam` tests on loopback. The server cannot verify Steam tickets ([#1](https://github.com/xhthc/Barricade/issues/1)).

## Headless checks

The [668 tests](../../docs/STATUS.md) run without opening game windows. The first command runs 621 tests without game files. The other 47 need a licensed installation, the reference saves and the M1 capture in the [test sandbox](../../CONTRIBUTING.md).

```powershell
cargo nextest run --workspace --locked
$env:PZ_GAME_DIR = "<path-to-ProjectZomboid>"
$env:BARRICADE_SANDBOX_DIR = "<sandbox-dir>"
cargo nextest run --workspace --locked --run-ignored only --test-threads 1
```

For cold boot and 30 seconds idle with no players, see [bench-compare.ps1 and the results](../../docs/BENCHMARKS.md). Windows ZGC maps shared heap pages more than once, inflating the working set while excluding part of the heap from private memory. The [32-bot soak and WAN runs](../../docs/BENCHMARKS.md#32-bot-soak-and-wan-impairment) use `barricade-proxy bench` on localhost.

## Start the server and clients

`play-barricade.ps1` builds the server, starts it in a separate console and opens the requested number of stock clients. The default is one client. For two:

```powershell
.\tools\dev\play-barricade.ps1 -Players 2
```

Other common modes:

```powershell
# Single-player quick test
.\tools\dev\play-barricade.ps1

# Mute both clients for this session
.\tools\dev\play-barricade.ps1 -Players 2 -NoSound

# Release build with zombies enabled
.\tools\dev\play-barricade.ps1 -Players 2 -Release -Zombies

# Release build with zombies, Outbreak sandbox preset, and a fresh world
.\tools\dev\play-barricade.ps1 -Players 2 -Release -Zombies -SandboxPreset Outbreak -ResetWorld

# Use a previously enrolled local account in this sandbox
.\tools\dev\play-barricade.ps1 -Players 1 -Release -Zombies -SandboxPreset Outbreak -AdminUsers dev1

# Wipe only <SandboxDir>\barricade-world\world.barricadedb* and start a fresh Muldraugh world
.\tools\dev\play-barricade.ps1 -Players 2 -ResetWorld
```

- **Connect in-game:** `JOIN -> IP: 127.0.0.1 | Port: 16261 | Username: dev1` (and `dev2` in Slot 2).
- **Test restart persistence:** Press `Ctrl+C` in the `barricade-server` window (flushes `world.barricadedb`), then re-run `.\tools\dev\play-barricade.ps1 -Players 2` **without** `-ResetWorld` and reconnect.
- If `<SandboxDir>\env.json` does not exist yet, `play-barricade.ps1` automatically runs `setup-clean-pz.ps1` first.
- `-AdminUsers dev1` passes `--admin-users dev1`. Only credential-verified accounts can receive the persistent role. A guest in `Open` mode gets no privileges. Follow [local administrator setup](../../SECURITY.md#local-administrators) using the same save directory. The launcher rewrites `barricade.toml` on startup.
- `-SandboxPreset` selects one of the five installed presets (`Apocalypse` by default). `-Zombies` opts into population simulation. Vehicles load by default with the game catalog; `-NoVehicles` disables them without deleting saved vehicles.
- Stop the server before `-ResetWorld`. The play launcher removes `world.barricadedb*`, leaving `accounts.barricadedb` intact. Back up the sandbox before changing server versions. Older binaries cannot read `VEH6` saves.

### Client audio

`play-barricade.ps1` calls `start-client.ps1`. Each unmuted Slot 1 launch sets effects, music, ambience, vehicle engines and jump scares to **10/10** in `<SandboxDir>\client-p1\options.ini`. This overrides the quiet setup defaults (`soundVolume=2`, `musicVolume=0`) and any later changes to those levels. Voice and display preferences stay intact.

Slot 2 always starts muted to avoid duplicate audio. Use `-NoSound` with `play-barricade.ps1` or `start-client.ps1 -Slot 1` to mute Slot 1 too. Muted clients use the game's `-nosound` flag for that session and skip the volume update. [This flag can also affect voice chat.](https://pzwiki.net/wiki/Startup_parameters)

## Sandbox paths

- Use a dedicated directory outside the repository and `%USERPROFILE%\Zomboid`. The scripts look for `-SandboxDir`, then `$env:BARRICADE_SANDBOX_DIR`, then `%LOCALAPPDATA%\barricade-pz-clean`. Client profiles, reference saves, logs and `.barricadecap` captures go there. Keep captures private.
- `play-barricade.ps1` stores the Rust world and accounts in `<SandboxDir>\barricade-world`. The separate `start-barricade.ps1` launcher runs from the repository root without `--save-dir`, so it uses `data/world`. Its `-SandboxDir` only helps locate the game installation. Use the [direct server command](../../README.md#quick-start) to choose a different save.
- The launchers read your Steam installation and leave Workshop files in place.
- If your Steam client `ProjectZomboid64.json` has injected mod VM arguments (such as `-agentlib:zbNative` or `-javaagent:`), `setup-clean-pz.ps1` generates a sanitized copy at `<SandboxDir>\ProjectZomboid64.clean.json` and `start-client.ps1` passes it via `-pzexeconfig` while leaving your Steam install intact.

---

## One-Time Setup

Run from the repository root:

```powershell
.\tools\dev\setup-clean-pz.ps1
```

To wipe only the reference server's world (`server-ref\Saves`) and reset `barricade_ref.ini` to clean defaults:

```powershell
.\tools\dev\setup-clean-pz.ps1 -ResetWorld
```

---

## Scenario A: Record stock 42.23.0 traffic

Open separate PowerShell terminals from the repository root:

1. **Terminal 1: stock reference server** (4 GiB maximum heap, localhost `127.0.0.1:16261` / UDP `16262`):
   ```powershell
   .\tools\dev\start-ref-server.ps1
   ```
   Wait until the server console logs `SERVER STARTED`. (To stop later, type `quit` and press Enter.)

2. **Terminal 2 - Transparent Capture Proxy** (`127.0.0.1:16265` -> `127.0.0.1:16261`, aux `16266` -> `16262`):
   ```powershell
   .\tools\dev\start-proxy.ps1 -Name b4223_handshake
   ```

3. **Terminal 3 - Clean Vanilla Client (Slot 1)**:
   ```powershell
   .\tools\dev\start-client.ps1 -Slot 1
   ```
   In the game window: click **JOIN**, enter IP `127.0.0.1`, Port `16265` (Direct/UDP Port `16266` if prompted), and any username (e.g. `dev1`).

4. **Stop proxy and inspect the capture**:
   Press `Ctrl+C` in Terminal 2 to flush the `.barricadecap` file, then run:
   ```powershell
   .\tools\dev\inspect-latest.ps1
   ```
   Optional detailed views:
   ```powershell
   .\tools\dev\inspect-latest.ps1 -Timeline
   .\tools\dev\inspect-latest.ps1 -Timeline -Hex -PacketId 0x10
   ```

---

## Scenario B: Start Barricade and two clients separately

1. **Terminal 1 - Start `barricade-server`** (binds `127.0.0.1:16261` and automatically reads `GameDir`/`clientDir` from `<SandboxDir>\env.json` to pass `--game-dir`):
   ```powershell
   .\tools\dev\start-barricade.ps1
   ```
   Optional overrides:
   ```powershell
   .\tools\dev\start-barricade.ps1 -NoGameDir
   .\tools\dev\start-barricade.ps1 -Zombies -NoVehicles -SandboxPreset Outbreak
   .\tools\dev\start-barricade.ps1 -AdminUsers dev1 -SandboxDir "<sandbox-dir>" -Bind 127.0.0.1:16261
   ```

2. **Terminal 2 & Terminal 3 - Launch 2 Clean Vanilla Clients**:
   ```powershell
   .\tools\dev\start-client.ps1 -Slot 1
   .\tools\dev\start-client.ps1 -Slot 2
   ```
   In each clean windowed client (`1280x720`), click **JOIN**, enter IP `127.0.0.1`, Port `16261`, and distinct usernames (`dev1`, `dev2`).

---

## Scenario C: 2-Player Reference Proxy Capture & Java-vs-Rust Wire Diff

1. **Record Reference (Java) Traffic Through `barricade-proxy`**:
   - Start `.\tools\dev\start-ref-server.ps1` (Terminal 1, listens on `127.0.0.1:16261`).
   - Start `.\tools\dev\start-proxy.ps1 -Name ref_2p_m1` (Terminal 2, listens on `127.0.0.1:16265` -> `127.0.0.1:16261`).
   - Start two clients:
     ```powershell
     .\tools\dev\start-client.ps1 -Slot 1
     .\tools\dev\start-client.ps1 -Slot 2
     ```
     Join `127.0.0.1` Port `16265` (with distinct usernames `dev1`, `dev2`), walk, open doors, and move container items, then stop the proxy (`Ctrl+C`).

2. **Record Candidate (Rust `barricade-server`) Traffic Through `barricade-proxy`**:
   - Stop the Java reference server (`quit`) and start `.\tools\dev\start-barricade.ps1` (Terminal 1, listens on `127.0.0.1:16261`).
   - Start `.\tools\dev\start-proxy.ps1 -Name rust_2p_m1` (Terminal 2, listens on `127.0.0.1:16265` -> `127.0.0.1:16261`).
   - Re-run the same client join/gameplay steps and press `Ctrl+C` on the proxy.

3. **Compare Reference vs Candidate Captures (`barricade-proxy diff`)**:
   ```powershell
   .\tools\dev\diff-captures.ps1 `
        "<SandboxDir>\captures\<ref>_ref_2p_m1.barricadecap" `
        "<SandboxDir>\captures\<cand>_rust_2p_m1.barricadecap" `
       -Direction both -Limit 50 -Redact
   ```
   The Markdown diff report highlights handshake parity (`protocol_version`, MTU, `0x2c`/`0x2d`), missing/extra `0x86` packet IDs, and the exact first sequence divergence step.

---

## Script Reference

| Script | Purpose | Key Parameters |
| --- | --- | --- |
| `play-barricade.ps1` | **One-click launcher:** auto-setup sandbox, build & launch `barricade-server` in its own window, wait for UDP bind, and launch 1-2 clean clients | `-Players` (`1` or `2`), `-Port` (`16261`), `-ResetWorld`, `-Release`, `-Zombies`, `-NoVehicles`, `-NoSound`, `-AdminUsers`, `-SandboxPreset` (`Apocalypse`, `Extinction`, `Outbreak`, `Rising`, `SixMonthsLater`), `-SandboxDir`, `-LogLevel` |
| `bench-compare.ps1` | Cold boot and steady idle RAM comparison (`barricade-server --release` vs stock Java Dedicated Server) using disposable temp directories | `-GameDir` (`PZ_GAME_DIR`), `-JavaServerDir` (`PZ_SERVER_DIR`), `-IdleSecs` (`30`), `-Port` (`16261`), `-JavaRamGb` (`4`), `-Json` |
| `setup-clean-pz.ps1` | Detect Steam PZ installs, create isolated sandbox, sanitize client JSON if modded | `-SandboxDir`, `-GameDir`, `-ServerDir`, `-ResetWorld` |
| `start-ref-server.ps1` | Start clean vanilla Java PZ server (`-nosteam`, localhost, zero mods) | `-SandboxDir`, `-RamGb` (default `4`) |
| `start-proxy.ps1` | Start `barricade-proxy` relay and record `.barricadecap` files into `<SandboxDir>\captures` | `-Name`, `-SandboxDir`, `-Listen`, `-Upstream`, `-AuxListen`, `-AuxUpstream` |
| `start-client.ps1` | Start clean windowed PZ client in Slot 1 or 2 (`-nosteam`, isolated `-cachedir`) | `-Slot` (`1` or `2`), `-SandboxDir`, `-DirectConnect`, `-NoSound` |
| `start-barricade.ps1` | Run Rust `barricade-server` with auto `--game-dir` from `env.json` | `-Bind`, `-LogLevel`, `-SandboxDir`, `-GameDir`, `-NoGameDir`, `-Zombies`, `-NoVehicles`, `-AdminUsers`, `-SandboxPreset` |
| `inspect-latest.ps1` | Inspect the newest `.barricadecap` capture in `<SandboxDir>\captures` | `-SandboxDir`, `-Timeline`, `-Hex`, `-PacketId` |
| `diff-captures.ps1` | Compare Reference vs Candidate `.barricadecap` captures via `barricade-proxy diff` | `Reference`, `Candidate`, `-Direction`, `-Limit`, `-Redact` |

Both `--no-vehicles` (`9754341`) and `--admin-users` (`f2b4eda`) are on `main`. Omit these flags when reproducing the `f25eeb1` benchmarks with the older binary.
