# Steam authentication in Build 42.23.0

Live `SteamGameServer` ticket verification and revocation remain a P0 blocker for public hosting ([#1](https://github.com/xhthc/Barricade/issues/1)). The direct UDP listener defaults to `127.0.0.1:16261`. `--steam-auth-required` or `steam_auth_required = true` stops startup with `SteamAuthNotConfigured` before the server opens a socket.

`[E2E-VERIFIED]` Local accounts, `0x0000` checksum pins, `0x0130` roles and the loopback guard passed headless checks on the Build `42.23.0` protocol ([#2 closed](https://github.com/xhthc/Barricade/issues/2)). Even an authenticated [local administrator](../SECURITY.md#local-administrators) has no verified Steam identity. The stock UDP traffic is unencrypted.

## NoSteam binds

Loopback IPv4 and IPv6 work without an override. A LAN, public or wildcard address requires `--allow-insecure-nosteam-bind` and prints a warning. A TOML file cannot enable this switch. It cannot bypass `--steam-auth-required`. Keep local tests on loopback.

## Where identity comes from

The stock server looks up both the player and license owner by **connected transport GUID**. [Login `0x0001`](protocol/02-login-and-sessions.md) contains a username, account credential, game version and account authentication method. There is no ticket or Steam ID in that packet. The native ticket exchange has not been verified; the Rust server does not define a replacement packet. A player name, IP address or GUID alone proves nothing about ownership.

## Provider contract

`auth::steam::AuthProvider` binds each session to its peer, GUID, endpoint and server-assigned generation. `NoSteamLoopbackAuth` produces no Steam identity. `SteamTicketAuth::new` calls `SteamTicketVerifier::initialize` before accepting a session. The shipped adapter returns `SteamAuthNotConfigured`; it does not open a socket or read account data. To connect a real adapter:

1. Get the user claim and opaque ticket from a compatible authenticated transport handshake. Call `begin_auth_session` once. The provider accepts 1–4096 bytes, a public-universe individual user ID and at most 254 active sessions. These are server limits, not game packet lengths. An accepted submission is still **pending**: do not run account login, reserve a playable character or grant permissions.
2. Poll `poll_auth_result` with the same connection key and current account store. `Verified` requires a positive backend result for the **expected user** and a valid license owner. Different IDs are normal under family sharing. The ban check covers both IDs without binding the account to the owner. If the store cannot answer, reject the session. A pending session expires after 15 seconds. The adapter must keep its own queues bounded.
3. Keep polling after admission. `poll_peer_session` translates an initial denial to `0x0066 AccessDenied` and a later revocation, ban or verifier failure to `0x0073 Kicked`, then requests disconnect. On peer exit call `end_auth_session`. Never deliver a delayed callback to a newer connection with the same user or GUID. The adapter must fence old callbacks even if its native API identifies them only by user ID.

### Valve SDK adapter

For [Steam session tickets](https://partner.steamgames.com/doc/features/auth), use a client ticket for this server and the correct app. Call [`ISteamGameServer::BeginAuthSession`](https://partner.steamgames.com/doc/api/ISteamGameServer#BeginAuthSession), pump callbacks, and map `ValidateAuthTicketResponse_t` to the stored connection. Only `k_EAuthSessionResponseOK` confirms the user; use `m_SteamID` and `m_OwnerSteamID` from that callback. Reject later negative responses. End each begun SDK session exactly once; the issuing client cancels its ticket. A lost verifier connection is an error, not a reason to admit a pending user.

### Web API adapter

This is a different ticket flow. A compatible client requests `GetAuthTicketForWebApi` for the expected service identity. A trusted server calls [`ISteamUserAuth/AuthenticateUserTicket`](https://partner.steamgames.com/doc/webapi/ISteamUserAuth#AuthenticateUserTicket) with that identity and app ID. Never ship a publisher key to clients or log keys, tickets or request URLs that contain them. A one-off HTTP success does not deliver SDK revocation callbacks. Do not enable this transport until owner lookup, session validity and mid-session revocation are covered and tested for the chosen integration.

No live Steam SDK, Web API, relay or stock Steam ticket exchange is wired into the UDP listener. Tests exercise the Rust boundary with an injected verifier; they do not certify Steam interoperability.
