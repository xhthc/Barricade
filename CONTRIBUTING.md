# Contributing to Barricade

The 621 default tests run without Project Zomboid. Another 47 `#[ignore]` tests use local game and reference data. Both suites passed at the [668-test checkpoint](docs/STATUS.md).

```sh
git clone https://github.com/xhthc/Barricade.git
cd Barricade
cargo nextest run --workspace --locked
cargo test --doc --workspace --locked
```

Without `cargo-nextest`, run `cargo test --workspace --locked`.

Requires Rust `1.101` or newer (edition `2024`). Target game protocol: Project Zomboid **Build 42.23.0** (`bda9fe80f6`, `WorldVersion 253`).

## Clean-room rule

Barricade is an independent clean-room implementation. Every PR and issue must obey these rules:

- Keep game files out of the repository. Never paste, upload or copy game source, decompiled code, `.class`/`.jar` files, `.tiles`, `.lotheader`, `.lotpack`, Lua scripts or textures. The [existing screenshots](assets/screenshots/README.md) document interoperability and are subject to removal at the rights holder’s request.
- Never commit `.barricadecap` files, account databases, world saves, `players.db`, auth tokens or credentials.
- Redact personal paths, usernames and IP addresses in code, tests, logs and docs. Use `<path-to-ProjectZomboid>` and `<sandbox-dir>` for local paths.
- **Independent wire specs:** describe packet layouts, field widths, and invariants from black-box tests or clean-room documentation in [docs/protocol/README.md](docs/protocol/README.md) and [docs/PROTOCOL.md](docs/PROTOCOL.md).

PRs that include copyrighted code, game assets, or unredacted captures will be closed without review.

## Workspace layout

The workspace has six `barricade-*` crates with strict dependency boundaries:

| Crate | Responsibility |
| --- | --- |
| `barricade-core` | Pure domain types (`BuildVersion`, IDs, ticks, coordinates, delivery modes); zero I/O or async |
| `barricade-raknet` | UDP transport, MTU coalescing and per-peer reliability in `src/server/session.rs` |
| `barricade-protocol` | Bounded codecs, `154 / 306` top-level opcodes (50.3%) and typed handlers for 53 `NetTimedAction` names |
| `barricade-formats` | v253 map synthesis, sandbox presets, item, outfit, character, recipe, entity, zone, vehicle, radio and fluid catalogs |
| `barricade-proxy` | Local capture, offline inspection, comparisons, M1 audit, soak telemetry and WAN impairment |
| `barricade-server` | Accounts, sessions, timed actions, combat, population, crafting, vehicles, safehouses, factions, trading, construction, character stats and `world.barricadedb` v5 |

Keep crate boundaries intact: `barricade-protocol` does not depend on `barricade-formats` or I/O, and `barricade-server` does not depend on `barricade-proxy`. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the data flow.

## Code and safety standards

- **No `unsafe`:** every crate inherits `unsafe_code = "forbid"` from the workspace `Cargo.toml`.
- **No panics in production code:** `clippy::unwrap_used`, `clippy::expect_used`, and `clippy::panic` are denied outside tests (`clippy.toml` permits them in tests only).
- **Bounded untrusted input:** treat every network byte as hostile. Check byte lengths, collection counts, float finiteness, `z` bounds (`-32..=31`), container ownership, and interaction reach before allocating or mutating world state.
- **Test every codec and invariant:** add encode/decode roundtrip tests and truncated/oversized/malformed input tests for every new wire packet or format parser.
- **Minimal dependencies:** avoid adding external crates unless the workspace cannot cover the need cleanly.

## Required checks before opening a PR

Run these checks and fix every warning or error:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo clippy --workspace --lib --bins --locked -- -D warnings -D clippy::unwrap_used -D clippy::expect_used -D clippy::panic -F unsafe_code
cargo nextest run --workspace --locked
cargo test --doc --workspace --locked
```

If you do not have `cargo-nextest` installed, replace the last two lines with `cargo test --workspace --locked`.

In your PR description, report the verification level accurately:
- `[UNIT-VERIFIED]`: unit tests and offline codec/format tests.
- `[E2E-VERIFIED]`: headless integration tests over localhost UDP, including the server and RakNet suites.
- `[LIVE-VERIFIED]`: tested against unmodified retail Project Zomboid `42.23.0` clients in `-nosteam` mode.

Never upgrade `[E2E-VERIFIED]` or `[UNIT-VERIFIED]` to `[LIVE-VERIFIED]` without a dated playtest row in [docs/STATUS.md](docs/STATUS.md) recording the commit SHA.

Count unique top-level registry IDs separately from the two RakVoice frames, nested `0x0099..=0x009E` targets and timed actions. For example, `ISMoveablesAction` shares `0x007A`; `BuildAction` adds its own opcode (`0x007B`). The [UDP scenarios](crates/barricade-server/tests/common/scenarios/tz35) exercise game behavior. The [radio and fluid smoke test](crates/barricade-formats/tests/radio_fluids_smoke.rs) checks installed definitions. For load tests, record the commit, workload, sampling interval and loss settings with the [benchmark results](docs/BENCHMARKS.md#32-bot-soak-and-wan-impairment).

## Optional local tools

- `cargo deny check` (verifies `MIT OR Apache-2.0` dependency licenses and security advisories against [deny.toml](deny.toml)).
- `korsai check --baseline .korsai-baseline.json --format json`: 347 baseline entries, 0 new findings, 0 notes.
- `deslop-please --lang rust --allow .deslop-please.allow`: 30 allowed entries, `ok`. The six crates have no `unsafe` blocks, crate or module cycles, `long-file` or `wide-directory` findings. Explain any proposed exception in the PR.
- See [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) for current P0-P3 defects, architectural hotspots, and open tasks.

## Env-gated local tests (`#[ignore]`)

To run all 47 native checks, use a licensed Build `42.23.0` installation and a populated clean sandbox with reference saves and the M1 capture. Run them serially. CI skips this suite.

- `PZ_GAME_DIR`: path to your local Project Zomboid Build `42.23.0` installation directory (required for game-data ignored tests).
- `PZ_MAPS_DIR`: optional override for `media/maps` in `muldraugh_smoke`.
- `BARRICADE_SANDBOX_DIR`: root of the local test sandbox. The Windows launchers default to `%LOCALAPPDATA%\barricade-pz-clean`. `PZ_SERVER_REF_MAP_DIR` overrides the reference map path for `muldraugh_smoke` only.

```sh
PZ_GAME_DIR="<path-to-ProjectZomboid>" BARRICADE_SANDBOX_DIR="<sandbox-dir>" \
  cargo nextest run --workspace --locked --run-ignored only --test-threads 1
```

For individual checks:

```sh
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-formats --test muldraugh_smoke -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-server --test all_items_muldraugh -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --locked -p barricade-server chunks::tests::muldraugh_spawn_and_neighborhood -- --ignored --nocapture
```

For Windows two-client live playtesting without touching `%USERPROFILE%\Zomboid`, see [tools/dev/README.md](tools/dev/README.md).
