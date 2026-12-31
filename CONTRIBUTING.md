# Contributing to Barricade

You do not need Project Zomboid installed to contribute. The offline unit and localhost UDP integration suites run without any game files.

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

- **Zero Project Zomboid code or assets:** never paste, upload, or copy game source code, decompiled Java or Lua code, compiled `.class`/`.jar` files, `.tiles`, `.lotheader`, `.lotpack`, Lua scripts, textures, or other copyrighted game files.
- **Zero captures or secrets:** never commit `.barricadecap` files, world saves, `players.db`, auth tokens, or credentials.
- **Zero personal paths:** redact local drive or home-directory paths (use `<path-to-ProjectZomboid>` / `<sandbox-dir>`), usernames, and IP addresses in code, tests, logs, and docs.
- **Independent wire specs:** describe packet layouts, field widths, and invariants from black-box tests or clean-room documentation in [docs/protocol/README.md](docs/protocol/README.md) and [docs/PROTOCOL.md](docs/PROTOCOL.md).

PRs that include copyrighted code, game assets, or unredacted captures will be closed without review.

## Workspace layout

The workspace has six `barricade-*` crates with strict dependency boundaries:

| Crate | Responsibility |
| --- | --- |
| `barricade-core` | Pure domain types (`BuildVersion`, IDs, ticks, coordinates, delivery modes); zero I/O or async |
| `barricade-raknet` | RakNet 4 UDP transport, handshake, ACK/NACK, split reassembly, per-peer rate and size limits |
| `barricade-protocol` | Bounded Build `42.23.0` wire codecs, 16-class `InventoryItem` encoder, `PacketRegistry` |
| `barricade-formats` | `.lotheader`/`.lotpack`/`.tiles` parsers, `WorldVersion 253` chunk synthesizer, item script and Lua loot parsers |
| `barricade-proxy` | Dev-only local MITM relay, `.barricadecap` recorder, offline inspector, diffing, and Milestone 1 auditor |
| `barricade-server` | Fixed-tick authoritative game loop, session lifecycle, timed action queues, combat/zombies, `world.barricadedb` v5 storage |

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
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace --locked
cargo test --doc --workspace --locked
```

If you do not have `cargo-nextest` installed, replace the last two lines with `cargo test --workspace --locked`.

In your PR description, report the verification level accurately:
- `[UNIT-VERIFIED]`: unit tests and offline codec/format tests.
- `[E2E-VERIFIED]`: headless localhost UDP integration tests under `crates/barricade-server/tests/`.
- `[LIVE-VERIFIED]`: tested against unmodified retail Project Zomboid `42.23.0` clients in `-nosteam` mode.

Never upgrade `[E2E-VERIFIED]` or `[UNIT-VERIFIED]` to `[LIVE-VERIFIED]` without a dated playtest row in [docs/STATUS.md](docs/STATUS.md) recording the commit SHA.

## Optional local tools

- `cargo deny check` (verifies `MIT OR Apache-2.0` dependency licenses and security advisories against [deny.toml](deny.toml)).
- `korsai check --baseline .korsai-baseline.json` and `deslop-please --lang rust --allow .deslop-please.allow` (structural and anti-slop checks; fix defects rather than adding bare suppressions).
- See [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) for current P0-P3 defects, architectural hotspots, and open tasks.

## Env-gated local tests (`#[ignore]`)

Ignored tests verify real Build `42.23.0` data against your local licensed installation. They stay skipped by default so CI and contributors without the game stay green.

- `PZ_GAME_DIR`: path to your local Project Zomboid Build `42.23.0` installation directory (required for game-data ignored tests).
- `PZ_MAPS_DIR`: optional override for `media/maps` in `muldraugh_smoke`.
- `BARRICADE_SANDBOX_DIR` (or `PZ_SERVER_REF_MAP_DIR`): optional path to the local clean sandbox so `muldraugh_smoke` cross-checks synthesized chunks against `server-ref` chunks. On Windows, `tools/dev/*.ps1` also reads `BARRICADE_SANDBOX_DIR` (default: `%LOCALAPPDATA%\barricade-pz-clean`).

Example commands:

```sh
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-formats --test muldraugh_smoke -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --release --locked -p barricade-server --test all_items_muldraugh -- --ignored --nocapture
PZ_GAME_DIR="<path-to-ProjectZomboid>" cargo test --locked -p barricade-server chunks::tests::muldraugh_spawn_and_neighborhood -- --ignored --nocapture
```

For Windows two-client live playtesting without touching `%USERPROFILE%\Zomboid`, see [tools/dev/README.md](tools/dev/README.md).
