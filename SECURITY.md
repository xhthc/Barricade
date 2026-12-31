# Security Policy

> [!WARNING]
> **Early Pre-Alpha: local `127.0.0.1` `-nosteam` testing only.**
> Barricade does not verify live Steam tickets yet, and the stock Build `42.23.0` wire protocol has no transport encryption. **Do not expose `barricade-server` to the public internet or untrusted networks.**

## Current security posture

What is implemented today (`main` / `0.1.x` Pre-Alpha):

- **Loopback-only `-nosteam` bind guard:** `barricade-server` defaults to `127.0.0.1:16261`. Non-loopback `-nosteam` binds fail closed unless `--allow-insecure-nosteam-bind` is passed on the CLI (a TOML file cannot enable it). `--steam-auth-required` refuses startup with `SteamAuthNotConfigured` until a live Valve `SteamGameServer` adapter is wired; see [docs/STEAM_AUTH.md](docs/STEAM_AUTH.md).
- **Local account storage (`accounts.barricadedb`):** Pure-Rust `100,000`-round PBKDF2-HMAC-SHA256 credential hashing (16-byte salt, 32-byte digest, constant-time comparison) with `Open`, `AutoCreate`, and `Whitelist` modes, name bans, whitelists, and offline `account` CLI management. No default administrator exists.
- **Role-based moderation (`0x0130`):** Typed `0x0130 PlayerRole` (`User`, `Moderator`, `Admin`) and capability-gated `0x0071` / `0x00E7..=0x00EA` / `0x00DF` moderation actions.
- **Checksum pins (`0x0000`):** Optional server-configured MD5 totals for `lua`, `script`, and `animation` content digests (legacy compatibility check, not remote attestation).
- **Memory and parser safety:** `#![forbid(unsafe_code)]` workspace-wide, `unwrap`/`expect`/`panic` denied outside tests, and bounded RakNet/protocol/format parsing.

## Supported versions

| Version / Branch | Security fixes | Public-internet deployment |
| --- | --- | --- |
| `main` (`0.1.x` Pre-Alpha) | Yes (best effort) | Unsupported until live Steam auth and remaining P0 checks land |
| `archive/b42.22-proto` | No (archived) | Unsupported |

## Reporting a vulnerability

Report security bugs privately through GitHub Security Advisories instead of opening a public issue:

- **Private report:** <https://github.com/xhthc/Barricade/security/advisories/new>

Include:
- The affected crate and commit (`git rev-parse --short HEAD`).
- Exact reproduction steps, a minimal byte payload, or a failing unit/UDP test.
- Expected impact (remote panic, unbounded memory allocation, infinite loop, state corruption, credential leak, or authority bypass).

Never include copyrighted Project Zomboid files, decompiled code, real Steam or account credentials, private captures, or personal machine paths in a report.

## Scope

### In scope

We accept reports for defects in `barricade-raknet`, `barricade-protocol`, `barricade-formats`, `barricade-server`, and `barricade-proxy`:

- Remote panics or aborts reachable from untrusted UDP datagrams or malformed game packets.
- Memory exhaustion, unbounded `Vec`/`String` allocations, or decompression bombs from crafted wire input or map files.
- Infinite loops, CPU exhaustion, or UDP amplification vectors in RakNet framing, split reassembly, ACK/NACK decoding, or rate limiting.
- Packet auth-stage bypasses (`PreAuthAllowed` / `AuthenticatedOnly` / `InWorldOnly`), direction bypasses, RBAC/account bypasses, or server-authority bypasses (item duplication, container ownership bypass, out-of-range edits, chat author spoofing).
- Path traversal or snapshot corruption in `world.barricadedb` or `accounts.barricadedb` persistence.

### Out of scope (known Pre-Alpha gaps)

The following gaps are tracked in [docs/KNOWN_ISSUES.md](docs/KNOWN_ISSUES.md) and [docs/ROADMAP.md](docs/ROADMAP.md) and are not reportable as vulnerabilities yet:

- Missing live Valve `SteamGameServer` ticket verification and mid-session revocation adapter (`#1`, [docs/STEAM_AUTH.md](docs/STEAM_AUTH.md)).
- Cleartext stock Build `42.23.0` `-nosteam` wire protocol traffic (use loopback or a private encrypted tunnel for tests).
- Missing movement collision/speed bounds and extended admin UI sub-commands outside the verified subset.
- Issues caused by third-party Workshop or local client mods.
