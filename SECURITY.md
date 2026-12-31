# Security Policy

> [!WARNING]
> **Pre-alpha: local `127.0.0.1` testing with `-nosteam` only.**
> Barricade cannot verify live Steam tickets. The stock `42.23.0 bda9fe80f6` protocol has no transport encryption. Keep the UDP port off untrusted networks. [Issue #1](https://github.com/xhthc/Barricade/issues/1) blocks public hosting.

## Current security posture

Local authentication and moderation passed headless UDP tests ([#2 closed](https://github.com/xhthc/Barricade/issues/2)). These checks have the following limits:

- **Loopback-only `-nosteam` bind guard:** `barricade-server` defaults to `127.0.0.1:16261`. Non-loopback `-nosteam` binds fail closed unless `--allow-insecure-nosteam-bind` is passed on the CLI (a TOML file cannot enable it). `--steam-auth-required` refuses startup with `SteamAuthNotConfigured` until a live Valve `SteamGameServer` adapter is wired; see [docs/STEAM_AUTH.md](docs/STEAM_AUTH.md).
- **Local account storage (`accounts.barricadedb`):** The server hashes the client credential with 100,000 rounds of PBKDF2-HMAC-SHA256 (16-byte salt, 32-byte digest, constant-time comparison). Treat the wire credential as a password. Protect saves, backups and packet captures. Use a disposable password for local tests.
- **Role-based moderation (`0x0130`):** Typed `0x0130 PlayerRole` (`User`, `Moderator`, `Admin`) and capability-gated `0x0071` / `0x00E7..=0x00EA` / `0x00DF` moderation actions.
- **Checksum pins (`0x0000`):** The optional check compares client-reported MD5 totals for `lua`, `script` and `animation` against configured values. It cannot prove which files the client ran.
- **Memory and parser safety:** `#![forbid(unsafe_code)]` workspace-wide, `unwrap`/`expect`/`panic` denied outside tests, and bounded RakNet/protocol/format parsing.

## Local administrators

There is no default administrator. `Open` admits guests for unenrolled names. `--admin-users dev1` promotes a named account only after successful credential verification. The role persists in `accounts.barricadedb` even after you remove the flag.

For a disposable local test, use a fresh save on a machine you control. Put these top-level settings in `local.toml` outside the repository:

```toml
auth_mode = "AutoCreate"
allow_empty_password = false
```

Add `--config "<path-to-local.toml>" --admin-users dev1` to the [server command](README.md#quick-start). Join as `dev1` with a nonempty test password. `AutoCreate` enrolls the first login for a name, so keep the server on loopback and control who can connect. For an existing installation, use `Whitelist` with preapproved accounts.

To revoke access, remove the name from `--admin-users` and `admin_users`, stop the server, then run `barricade-server --save-dir "<save-dir>" account role dev1 user` against the same save. The offline `account create` command reads the client's opaque wire credential from redirected standard input. Use `AutoCreate` to enroll through the stock password field.

The [playtest on `149b428`](docs/STATUS.md) confirmed NoClip, invisibility, God Mode and climate controls in the Admin Panel. The server checks privileges for each supported command. Steam identity and ticket revocation remain unverified.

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
- Unencrypted stock Build `42.23.0` `-nosteam` traffic. Keep tests on loopback.
- Missing movement collision/speed bounds and extended admin UI sub-commands outside the verified subset.
- Issues caused by third-party Workshop or local client mods.
