# 02. Login, Sessions, and Player Lifecycle

Build `42.23.0` (`WorldVersion 253`). The build string sent in `0x0001 Login` is `"42.23.0"`. RakNet protocol version (`6`), sandbox format (`6`), and `WorldDictionary` format (`1`) are versioned independently.

See [README.md](README.md) for primitive notation (`BE` multi-byte integers, `U` = `StringUTF`, `B` = 1-byte boolean, `list8/16/32`). Payload offsets start after the 3-byte `86 <id:u16_be>` header unless full frame bytes are shown.

Two ordering rules govern client interoperability:
1. Clients send `0x0001 Login` before any Lua checksum. When `DoLuaChecksum=true`, the `0x0000 Checksum` exchange runs during world initialization, **after `0x002B` RequestData `1..4` and before `0x002B` RequestData `5`**.
2. Removing an established remote player from other connected clients uses **`86 00 69 <onlineId:i16_be>`** (`0x0069 PlayerTimeout`, 5 bytes framed).

## 1. Session Packet Dispatch

Connected game packets carry `86 | id:u16_be | body`. Reassemble RakNet split frames before parsing the game header.

Before authentication (`username` unset), a dedicated server accepts only `0x0001 Login`, `0x0074 Ping`, `0x00BB ScoreboardUpdate`, `0x000B GoogleAuth`, and `0x000A GoogleAuthKey`; other recognized opcodes trigger disconnect. After authentication, each packet is checked against its required capability (`None` or a role capability such as `LoginOnServer`), rate limits, and handler mask (`1` server, `2` in-game client, `4` loading client).

On the client, `0x0004 LoadPlayerProfile` is dispatched immediately upon arrival, and chunk packets (`0x0028`, `0x002A`, `0x002C`) go directly to the world streamer. Before `0x0006 PlayerConnect` is sent, other packets try the loading handler and defer to an in-game queue if unhandled. A loading handler that parses a packet with a no-op loading hook consumes it without deferring (see `0x0069` in §9).

| Hex | Name | Dir | P/R/C | Mask | Capability |
|---|---|---|---:|---:|---|
| `0x0000` | `Checksum` | Both | `1/3/0` | 7 | `LoginOnServer` |
| `0x0001` | `Login` | C→S | `1/3/0` | 1 | `None` |
| `0x0002` | `LoginQueueRequest` | Both | `0/3/0` | 5 | `LoginOnServer` |
| `0x0003` | `LoginQueueDone` | Both | `0/3/0` | 5 | `LoginOnServer` |
| `0x0004` | `LoadPlayerProfile` | Both | `1/3/0` | 3 | `LoginOnServer` |
| `0x0005` | `CreatePlayer` | Both | `1/3/0` | 7 | `LoginOnServer` |
| `0x0006` | `PlayerConnect` | C→S | `1/3/0` | 1 | `LoginOnServer` |
| `0x0007` | `ConnectedPlayer` | S→C | `1/3/0` | 2 | `LoginOnServer` |
| `0x0008` / `0x0009` | `ConnectCoop` / `ConnectedCoop` | C→S / S→C | `1/2/0` | 1 / 2 | `LoginOnServer` |
| `0x000A` / `0x000B` / `0x000C` | `GoogleAuthKey` / `GoogleAuth` / `GoogleAuthRequest` | Both / C→S / S→C | `0/2/0` | 7 / 1 / 4 | `None` |
| `0x000F` | `PlayerDataRequest` | C→S | `1/2/0` | 1 | `LoginOnServer` |
| `0x002B` | `RequestData` | Both | `1/2/4` | 7 | `LoginOnServer` |
| `0x0064` | `TimeSync` | Both | `0/2/0` | 7 | `LoginOnServer` |
| `0x0066` | `AccessDenied` | S→C | `0/2/0` | 4 | `LoginOnServer` |
| `0x0069` | `PlayerTimeout` | S→C | `1/2/0` | 6 | `LoginOnServer` |
| `0x006A` | `SyncClock` | S→C | `1/2/0` | 6 | `LoginOnServer` |
| `0x006E` | `MetaData` | S→C | `1/2/0` | 6 | `None` |
| `0x0073` | `Kicked` | S→C | `0/2/0` | 6 | `LoginOnServer` |
| `0x0074` | `Ping` | Both | `0/0/0` | 7 | `None` |
| `0x0075` | `SpawnRegion` | S→C | `1/2/0` | 6 | `LoginOnServer` |
| `0x0130` | `PlayerRole` | S→C | `1/3/0` | 2 | `LoginOnServer` |

## 2. Transport Handshake and RakVoice

Non-Steam sessions use RakNet 4.x over IPv4 UDP (default port `16261`). `M` is the 16-byte offline magic (`00 ff ff 00 fe fe fe fe fd fd fd fd 12 34 56 78`). `A` is an IPv4 address record: `0x04`, four bitwise-inverted IPv4 octets, and `port:u16_be` (7 bytes).

| Step | Dir | Complete Control Payload | Typical Size |
|---|---|---|---:|
| Unconnected ping/pong | C↔S | `01 time:i64 M clientGuid:u64` → `1c time:i64 serverGuid:u64 M` (empty MOTD omits trailing length) | 33 B each |
| Open request/reply 1 | C↔S | `05 M 06 zeroPad[...]` (MTU probe) → `06 M serverGuid:u64 security:B mtu:u16` (`security=0`, `mtu=1492`) | 1464 B → 28 B |
| Open request/reply 2 | C↔S | `07 M server:A mtu:u16 clientGuid:u64` → `08 M serverGuid:u64 client:A mtu:u16 encryption:B` (`encryption=0`) | 34 B → 35 B |
| Connection request/accept | C↔S | Connected `09 clientGuid:u64 requestTime:i64 security:B` (R2) → `10 client:A sysIdx:u16 internals:A[10] requestTime:i64 replyTime:i64` (R3) | 18 B → 96 B |
| New incoming + RakVoice + Login | C→S | `13 server:A internals:A[10] requestTime:i64 replyTime:i64` (94 B), optional `2c 00 00 00 00` (5 B), then `0x0001 Login` (R3 ch 0) | 3 frames |
| RakVoice server config | S→C | `2d enabled:i32 rate:i32 period:i32 complexity:i32 buffering:i32 minDist:f32 maxDist:f32 positional:i32` (R3) | 33 B |

Clients with voice disabled omit `0x2C`, and clients with voice enabled send `0x0001 Login` immediately after `0x2C` without waiting for `0x2D`. Servers must accept `0x0001 Login` with or without `0x2C`. The four zero bytes after `0x2C` and the unit of `buffering` (`0..=32000`, default `8000`) are unverified. Valid voice rates are `8000`, `16000`, and `24000` Hz; periods `2`, `5`, `10`, `20`, `40`, `60`; complexity `0..=10`; distance bounds `0..=100000` (defaults `10.0` and `100.0`). Nonzero `enabled` and `positional` words enable voice and 3D attenuation. `0x2E` signals voice channel closure.

Native server passwords (the optional transport password separate from account passwords) are hashed with bcrypt before entering the RakNet transport layer; empty passwords stay empty. Protected transport handshakes with a nonempty server password are unverified on the wire.

Native transport status codes surfaced at the client boundary: `0x11` connection attempt failed, `0x12` already connected, `0x14` no free incoming slot, `0x17` banned, `0x18` invalid server password, `0x19` incompatible protocol version.

### Standard Session State Flow

| Phase | Wire Transitions |
|---|---|
| 1. Transport accepted | Complete RakNet `0x05..=0x13` (or Steam P2P callback). Optional `0x2C`/`0x2D` RakVoice exchange. |
| 2. Account authentication | Client sends `0x0001 Login`. Server validates build, Steam identity (if enabled), account credentials, optional 2FA (`0x000C`/`0x000B`), and capacity. Denials return `0x0066 AccessDenied` and close. |
| 3. Bootstrap push | Server reserves connection slot and pushes `0x0075 SpawnRegion` (one per region) followed by `0x002B` ID `0` (`ConnectionDetails`) and `0x006A SyncClock`. Client applies options, parses `WorldDictionary`, and echoes `86 00 2b 03 00`. |
| 4. Profile enumeration | Client queries `0x0004 LoadPlayerProfile` starting at slot `0`. Server replies `exists=1` for occupied slots and `exists=0` on the first empty slot, ending enumeration. |
| 5. Loading queue | Client sends `0x0002 LoginQueueRequest`. Server returns `ConnectionImmediate` (`1`) or periodic `PlaceInQueue` (`2`) updates until admitted. |
| 6. Resource chain | Client requests `0x002B` IDs `1 -> 2 -> 3 -> 4`. If `DoLuaChecksum=true`, client exchanges `0x0000 Checksum`, then initializes `WorldDictionary` and requests `0x002B` ID `5`. |
| 7. Character ready | Client streams initial chunks (`0x0029`/`0x0028`). New characters exchange `0x0005 CreatePlayer`; returning characters load the `0x0004` blob directly. Client sends `0x0003 LoginQueueDone`, server echoes `0x0003` with `0`. |
| 8. In world | Client sends `0x0006 PlayerConnect` (followed by `0x00D1`, `0x00D2`, `0x0064`). Server loads the profile, marks the peer fully connected, sends chat init (`0x010D..=0x0115`), `0x0007 ConnectedPlayer`, `0x0130 PlayerRole`, `0x0027 ServerMap`, weather/climate, and `0x006E MetaData`. |
| 9. Disconnect | Client sends RakNet `0x15` (or times out / is kicked). Server saves character state, broadcasts `0x0069 PlayerTimeout` to remaining in-world peers, closes any active PM chat (`0x010F`), and frees slots. |

## 3. Login, Authorization, and Errors

### `0x0001 Login`

```text
86 00 01 | username:U | credential:U | version:U | authType:i32
```

No Steam ticket, Steam ID, salt, or world version follows `authType`. Servers trim leading and trailing whitespace (`<= U+0020`) on all three strings and compare `version` against `"42.23.0"`.

For raw user passwords, clients hash nonempty input with MD5 (32 lowercase hex digits) and pass that digest through bcrypt (`$2a$12$...`, 60 ASCII bytes) before transmission; empty passwords transmit as `00 00`. Compare enrolled credentials in constant time and treat the wire string as password-equivalent secret material.

| `authType` | Account Authentication Method |
|---:|---|
| 1 | Password credential (default) |
| 2 | TOTP (Google Authenticator) second factor |
| 3 | Password credential plus TOTP second factor |

### Dedicated-Server Admission Order

1. **Version check:** mismatch returns `0x0066` `ClientVersionMismatch##<client>##<server>` and disconnects.
2. **Steam identity (when Steam mode is active):** nonpositive client Steam ID returns `0x0066` `AccessDenied`.
3. **Username syntax:** when `AllowNonAsciiUsername=false` (default), require US-ASCII (`NonAsciiCharacters`). Length must be `2..=32` UTF-16 code units after trimming. Reject blank names and characters `\0 ; @ $ , \ / . ' ? "`. Exact lowercase `admin` passes syntax validation; other case-folded `admin` prefixes fail with `InvalidUsername`.
4. **Ban checks:** non-Steam checks IP bans (exempting `127.0.0.1` and `localhost`); Steam checks client and license-owner Steam ID bans (`Banned` or `BannedReason##<reason>`).
5. **Account and method check:** case-insensitive world-scoped lookup (`LOWER(username)`). On `Open=true`, empty password for method `1` returns `UserPasswordRequired`. Method mismatch returns `WrongAuthenticationMethod`. Conflicting credential returns `InvalidUsernamePassword` (or `DuplicateAccount` when empty). Missing account requires `Open=true` or whitelist/allowed Steam ID (`UnknownUsername`).
6. **Account cap (Steam):** when `MaxAccountsPerUser > 0`, account count for the Steam ID excluding this username must stay below the limit (`MaxAccountsReached`), unless the Steam ID holds `PriorityLogin`.
7. **Duplicate active session:** compare exact username across all 4 slots of every active connection (`AlreadyConnected`).
8. **Capacity and ping:** active reserved slots (excluding roles with `HideFromSteamUserList`) must be below `MaxPlayers` (`1..=254`, default `32`), unless the role has `CanAlwaysJoinServer` (`ServerFull`). When `PingLimit > 0` and average ping exceeds it without `CantBeKickedIfTooLaggy`, deny with `Ping`.
9. **2FA or bootstrap:** if TOTP is required, issue `0x000C GoogleAuthRequest`; otherwise reserve a connection slot and begin bootstrap.

### Optional 2FA and Server-Browser Probes

- **Google Auth challenge:** S→C `0x000C GoogleAuthRequest` (empty body) → C→S `0x000B GoogleAuth` (`username:U, code:U`). Server verifies the TOTP code against the enrolled Base32 secret. Failures return `0x0066` (`GoogleSecretKeyIsAbsent`, `InvalidGoogleAuthCode`, or `AccessDenied`) and close.
- **Google Auth enrollment (`0x000A GoogleAuthKey`):** separate enrollment session. C→S `username:U, credential:U, enrollmentKey:U, version:U, authType:i32`; S→C `message:U`. Treat `enrollmentKey` as a secret; no player slot follows.
- **Server-browser ping (`0x0074 Ping`, `0/0/0`, capability `None`):** C→S `address:U`; S→C `address:U, connectionCount:i32, maxPlayers:i32` (`connectionCount` includes the probing peer; the client UI subtracts `1` and closes).

### Denial, Kick, and Shutdown Framing

| Opcode | Dir | P/R/C, Mask | Wire Bytes | Client Effect |
|---|---|---|---|---|
| `0x0066` `AccessDenied` | S→C | `0/2/0`, 4 (loading only) | `86 00 66 \| reason:U` | Splits `reason` on `##`, looks up `UI_OnConnectFailed_<part0>` with up to 3 arguments, fires `OnConnectFailed`. Ignored if already in-game. |
| `0x0073` `Kicked` | S→C | `0/2/0`, 6 (in-game + loading) | `86 00 73 \| description:U \| reason:U` | Translates `description` and optional `reason`. Displays in server chat when in-game or fires `OnConnectFailed` during loading, sets disconnected state, and closes transport. |
| `0x006C` `ServerQuit` | S→C | `0/2/0`, 2 (in-game only) | `86 00 6c` (3 bytes, empty payload) | Sets clean shutdown message and `serverDisconnected = true`. Server flushes for `5,000 ms` before closing UDP. |

Common `(description, reason)` pairs for `0x0073 Kicked`: `("AccessDenied", "no-steam-session")`, `("AccessDenied", "invalid-checksum")`, `("UI_LoadPlayerProfileError", "")`, `("UI_Policy_Kick", "UI_OnConnectFailed_Ping")`, `("UI_Policy_Kick", "UI_OnConnectFailed_AccessDenied")`, `("UI_Policy_Kick", "The server received an invalid request")`, and `("UI_Policy_KickReason", "shared map symbols could not be saved.")`.

## 4. Steam Authentication Boundary

Steam authentication operates at the transport/SDK boundary rather than inside `0x0001 Login`:

1. Dedicated servers initialize Steamworks GameServer (`mode = 3` when `SteamVAC=true`, else `2`), log on anonymously, advertise the game port and direct UDP port (`16262` default), and pump callbacks continuously.
2. Transport connection callbacks resolve two distinct 64-bit identities per connected GUID: the connecting user's `steamId` and the license owner's `ownerSteamId` (for Steam Family Sharing). Both must be checked against Steam ID bans and kept with full 64-bit precision.
3. In the Steamworks session-ticket model, clients obtain an opaque session ticket (`ISteamUser::GetAuthSessionTicket`) and servers verify it asynchronously (`ISteamGameServer::BeginAuthSession`), admitting the peer only after `ValidateAuthTicketResponse_t` reports `k_EAuthSessionResponseOK` for the bound user and license owner. Native ticket transport framing inside the ZNet transport layer is unverified.
4. Servers must fail closed if Steamworks or policy storage is unavailable, never fall back to non-Steam mode on a Steam-required endpoint, never use shared relay IPs as account identifiers, and call `EndAuthSession` plus §9 disconnect teardown on ticket revocation or peer exit. Never log or echo raw ticket bytes.

## 5. Slot Reservation, `0x0075` SpawnRegion, and `0x002B` RequestData

Each accepted connection reserves a connection slot `slot ∈ 0..=254` (maximum `255` connections). Primary and split-screen players on that connection receive server-wide IDs:

```text
onlineId = slot * 4 + localIndex    (localIndex ∈ 0..=3, onlineId ∈ 0..=1019, -1 = empty)
```

Keep RakNet `connectedGUID`, transport peer index, connection `slot`, `localIndex`, `onlineId`, and `steamId` as distinct types.

### `0x0075 SpawnRegion`

S→C (`1/2/0`, mask `6`): `index:i32, table:K` (1-based `index`, one message per region, no count or terminator). `table` is a Kahlua `K` table ([04-player-state-and-chat.md](04-player-state-and-chat.md#kahlua-table-encodings)) containing `name:U`, `file:U`, and `points:K` mapping profession names to 1-based arrays of `{posX, posY, posZ}` doubles. Validate finite coordinates and enforce table depth and entry budgets.

### `0x002B RequestData`

```text
86 00 2b | kind:u8 | id:u8 | variant_body
```

| `kind` | Name | Dir | Body after `id` |
|---:|---|---|---|
| `0` | `None` | Invalid | Rejected |
| `1` | `Request` | C→S | Empty (`id` `1..=5`; server pushes `0` unsolicited) |
| `2` | `FullData` | S→C | Raw blob (remaining bytes, no length prefix); used when `total < 1024` |
| `3` | `PartData` | S→C | `total:i32, offset:i32, size:i32, bytes[size]` (complete frame `17 + size` bytes); used when `total >= 1024` |
| `4` | `PartDataACK` | C→S | Empty (`86 00 2b 04 <id>`); advances next window |
| `2` or `3` (`id=0`) | Completion echo | C→S | Empty (`86 00 2b 03 00` or `86 00 2b 02 00`); harmless client echo, not a window ACK |

**Windowing rules:** transfers `>= 1024` bytes split into `1024`-byte chunks (`min(1024, total - offset)`). The server emits at most `200` parts (`204,800` payload bytes) per window and pauses until the client sends `kind=4` (`PartDataACK`) for that `id`. The client emits `kind=4` at every `204,800`-byte boundary (including an exact final window) and processes the blob once all `total` bytes arrive. Pending transfers expire after `60,000 ms` on disconnect cleanup; enforce a strict per-peer memory cap and validate aligned offsets (`offset % 1024 == 0`), exact part sizes, and non-conflicting overlaps. Requesting `id` `1..=5` before login queue admission triggers `0x0073 Kicked`.

| `id` | Section | Trigger | Typical Uncompressed Size |
|---:|---|---|---|
| `0` | `ConnectionDetails` | Pushed by server after `0x0075` | ~133 KiB (vanilla) |
| `1` | `ZombieOutfitDescriptors` | Client loading start | `4,010` B |
| `2` | `PlayerZombieDescriptors` | Completion of ID `1` | `2` B (when empty) |
| `3` | `RadioData` | Completion of ID `2` | ~13 KiB (352 media IDs) |
| `4` | `WorldMap` | Completion of ID `3` | `5` B (when empty) |
| `5` | `PlayerVisited` | After `WorldMap` load and optional `0x0000` | ~3.9 KiB compressed (~4.0 MiB raw) |

## 6. `0x002B` ID `0`: `ConnectionDetails`

Contiguous uncompressed record with no top-level magic or checksum:

| Order | Fields | Notes |
|---:|---|---|
| 1 | `isCoopHost:B, maxPlayers:i32, hasHost:B, ?hasHost{hostSteamId:u64, serverName:U}, connectionSlot:u8` | `hasHost=1` only for Steam co-op non-hosts. `connectionSlot = primaryOnlineId / 4`. |
| 2 | `role:Role` | Assigned login role (format below). |
| 3 | `gameMap:U` | Semicolon-delimited map list; client selects first entry. |
| 4 | `if(steamMode){ list16(workshopItemId:u64, timestamp:i64) }` | Present in Steam mode only (no flag byte; `00 00` if no Workshop items). |
| 5 | `list32(modId:U, workshopId:U, displayName:U)` | Required server mods. |
| 6 | `startX:i32, startY:i32, startZ:i32` | Initial client map preload anchor (actual character spawn is chosen separately). |
| 7 | `list32(name:U, value:U)` | Public `ServerOptions` (exclude `Password`, `RCONPort`, `RCONPassword`, and all `Discord*` tokens/channels). |
| 8 | `ASCII "SAND", worldVersion:i32(253), sandboxVersion:i32(6), list32(name:U, value:U), preset:U` | `SandboxOptions`. Client does not reset prior-session sandbox options before loading; emit full defaults (including `MuscleStrainFactor`) so values from a previous session do not leak. |
| 9 | `GameTime` | `multiplier:f32, nightsSurvived:i32, targetZombies:i32, previousTime:f32, timeOfDay:f32, day:i32, month:i32, year:i32, zero:f32, zero:f32, zero:i32, ?{modData:K}` (omits `camping`, `farming`, `trapping`; no `GMTM` file magic). |
| 10 | `ErosionConfig` (148 B) | 12 `i32` seeds (main, moisture, minerals, kudzu x 3), 4 `i32` (`tickunit, ticks, eticks, epoch`), 5 `i32` (`lat, tempMax, tempMin, tempDiff, seasonLag`), `noon:f32`, 3 `i32` season seeds A..C, 12 monthly `f32` (Jan..Dec). |
| 11 | `list8(systemName:U, ?{state:N})` | Initial `SGlobalObjects` state (`_objects` 1-based table per system). |
| 12 | `resetId:i32, poisonousBerry:U, poisonousMushroom:U` | World reset ID and randomized poison item types. |
| 13 | `dictionaryBytes:i32, dictionary[dictionaryBytes]` | `WorldDictionary` payload ending with `U("DICTIONARY_PACKET_END")`. |

### `Role` and `Capability` Wire Ordinals

```text
Role = name:U, description:U, r:f32, g:f32, b:f32, a:f32, position:i32, list8(capability:u8), readOnly:B
```

Default user role uses `position = 2000`, `capabilities = [1]` (`LoginOnServer`), `readOnly = true`. Always authorize against server-side role storage, never client-supplied role text.

Complete `Capability` ordinals (`0..=97`, ascending within each range):

| Range | Capability Names |
|---|---|
| `0..4` | `None`, `LoginOnServer`, `PriorityLogin`, `CantBeKickedIfTooLaggy`, `ToggleGodModHimself` |
| `5..9` | `ToggleInvisibleHimself`, `ToggleInvincibleHimself`, `ToggleNoclipHimself`, `SeePlayersConnected`, `TeleportToPlayer` |
| `10..14` | `TeleportToCoordinates`, `SeePublicServerOptions`, `CanOpenLockedDoors`, `CanGoInsideSafehouses`, `CanAlwaysJoinServer` |
| `15..19` | `SeesInvisiblePlayers`, `CanSeeMessageForAdmin`, `PVPLogTool`, `CanSeePlayersStats`, `CantBeKickedByAnticheat` |
| `20..24` | `CantBeKickedByUser`, `CantBeBannedByAnticheat`, `CantBeBannedByUser`, `SeeWorldMap`, `CanMedicalCheat` |
| `25..29` | `UIManagerProcessCommands`, `UseDebugContextMenu`, `ToggleGodModEveryone`, `ToggleInvisibleEveryone`, `ToggleNoclipEveryone` |
| `30..34` | `TeleportPlayerToAnotherPlayer`, `MakeEventsAlarmGunshot`, `StartStopRain`, `AddItem`, `AddXP` |
| `35..39` | `SeeNetworkUsers`, `UseLootZed`, `UseLootLog`, `CreateHorde`, `CreateStory` |
| `40..44` | `KickUser`, `DisplayServerMessage`, `CanModifyPlayerStatsInThePlayerStatsUI`, `CanModifyBodyStats`, `AdminChat` |
| `45..49` | `HideFromSteamUserList`, `ToggleWriteRoleNameAbove`, `BanUnbanUser`, `EditMapSymbols`, `ManipulateWhitelist` |
| `50..54` | `ChangeAccessLevel`, `CanSetupSafehouses`, `CanSetupNonPVPZone`, `FactionCheat`, `AnswerTickets` |
| `55..59` | `RolesRead`, `ToggleUnlimitedEndurance`, `ToggleKnowAllRecipes`, `ToggleUnlimitedAmmo`, `ToggleUnlimitedCarry` |
| `60..64` | `UseMovablesCheat`, `UseFastMoveCheat`, `UseBuildCheat`, `UseFarmingCheat`, `UseFishingCheat` |
| `65..69` | `UseHealthCheat`, `UseMechanicsCheat`, `UseTimedActionInstantCheat`, `UseZombieDontAttackCheat`, `GeneralCheats` |
| `70..74` | `ModifyNetworkUsers`, `EditItem`, `GetSteamScoreboard`, `GetStatistic`, `SandboxOptions` |
| `75..79` | `ReadUserLog`, `AddUserlog`, `WorkWithUserlog`, `ClimateManager`, `InspectPlayerInventory` |
| `80..84` | `AnimalCheats`, `DebugConsole`, `PopmanManage`, `ManipulateVehicle`, `ManipulateMods` |
| `85..89` | `ManipulateZombie`, `CanSeeAll`, `CanHearAll`, `UseBrushToolManager`, `IgnoreChatSlowMode` |
| `90..94` | `EmptyLinesInChat`, `SaveWorld`, `QuitWorld`, `ChangeAndReloadServerOptions`, `ReloadLuaFiles` |
| `95..97` | `BypassLuaChecksum`, `RolesWrite`, `ConnectWithDebug` |

### `WorldDictionary` Wire Format

Prefixed by `dictionaryBytes:i32` covering the body through the trailing `U("DICTIONARY_PACKET_END")` marker (no magic, CRC, or zlib wrapper):

1. Header: `format:i32(1), nextInfo:i16, nextObject:i8, nextSprite:i32`.
2. String tables: `modIds:list32(U)`, `modules:list32(U)` (vanilla: `["pz-vanilla"]`, `["Base"]`).
3. Info tables: `items:list32(Info)` (5,093 vanilla items), `entities:list32(Info)` (219 vanilla entities, sharing `nextInfo` namespace).
4. Name tables: `objects:list32(id:i8, name:U)`, `sprites:list32(id:i32, name:U)`.
5. Registers: `strings:list32(Register<StringEntry>)`, `scripts:list32(Register<ScriptEntry>)`.
6. End sentinel: `U("DICTIONARY_PACKET_END")`.

Record layouts:
- `Info = registryId:i16, moduleIndex:Index(modules), name:U, flags:u8, ?0x01{modIndex:Index(modIds)}, ?0x10{overrides}`. `Index(t)` is `i8` when `t.len() <= 127`, otherwise `i16`. Flags: `0x01` modded (otherwise `pz-vanilla`), `0x02` existsAsVanilla, `0x04` obsolete, `0x08` removed, `0x10` hasOverrides (1 mod index unless `0x20` sets `list8(Index(modIds))`). Reject `0x20` without `0x10`.
- `Register<E> = name:U, blockBytes:i32 (>= 6, covers nextId + entries), nextId:i16, entries:list32(E)`. Unknown registers can be skipped by `blockBytes`.
- `StringEntry = flags:u8, id:i16, text:U`.
- `ScriptEntry = flags:u8, id:i16, version:i64, name:U` (flag `0x01` restores omitted `"Base."` prefix, `0x02` loaded; `version` is the low 8 bytes of the UTF-8 SHA-256 hash interpreted little-endian, then written big-endian).

`nextInfo` allocates sequentially up to `< 32767` across items and entities and must never renumber persisted entries across restarts (see [05-items-and-transactions.md](05-items-and-transactions.md#2-worlddictionary-persistence-contract)).

## 7. Profile, Queue, and `0x002B` IDs `1..5`

### `0x0004 LoadPlayerProfile`

- **C→S:** `slot:i8` (`0..=4`).
- **S→C:** `exists:B, slot:i8`, then only when `exists == 1`: `x:f32, y:f32, z:f32, savedWorldVersion:i32, dead:B, splitUsername:U, size:i32, character[size]`.

The `character` blob is an `IsoPlayer.save` stream ([04-player-state-and-chat.md](04-player-state-and-chat.md#savedplayer-layout-0x0005-and-0x0004)) parsed using `savedWorldVersion` (do not assume older rows are `253`). Client enumeration starts at slot `0`, appends each `exists=1` reply (even if `dead=1`), and requests `slot + 1` until the first `exists=0` reply terminates enumeration (a 4-character profile terminates on slot `4` returning `00 04`).

### `0x0002 LoginQueueRequest` and `0x0003 LoginQueueDone`

- **`0x0002 LoginQueueRequest`:** C→S body is empty (`86 00 02`). S→C starts with `messageType:u8`: `0` `None`, `1` `ConnectionImmediate` (no tail), `2` `PlaceInQueue` (70-byte payload, 73 bytes framed):

| Payload Offset | Fields |
|---:|---|
| `0..2` | `type:u8(2), position:u8` (1-based) |
| `2..6` | `maxPlayers:i16, countPlayers:i16` |
| `6..38` | 8 `i32`: `zombies, zombiesKilledByFireToday, zombiesKilled, playersZombified, playersKilledByFire, playersKilledByZombies, playersKilledByPlayers, corpsesBurned` |
| `38..44` | `minute:i8, hour:i8, day:i8, month:i8, year:i16` (client adds `1` to day and month) |
| `44..68` | 6 `f32`: `baseTemp, humidity, rainIntensity, windSpeedKmh, windAngleDeg, fogIntensity` |
| `68..70` | `seasonId:i8, moonPhase:i8` |

Priority users precede regular FIFO entries. Queue updates run every ~`3,050 ms` for admission/expiry (`LoginQueueConnectTimeout`, default `60 s`, range `20..=1200 s`) and refresh positions every ~`20,000 ms`.

- **`0x0003 LoginQueueDone`:** one-shot completion handshake (never a periodic keepalive). C→S `elapsedMs:i64`; S→C `i64(0)`. Always send all 8 bytes; server replies even when the login queue is disabled.

### `0x002B` IDs `1..5` Inner Blobs

1. **ID `1` (`ZombieOutfitDescriptors`):** `ASCII "PSTZ", version:i32(1), count:i16(500), seed:i64[500]` (`4,010` B). Persist per world.
2. **ID `2` (`PlayerZombieDescriptors`):** `list16(flags:u8, descriptorId:i32, persistentOutfitId:i32, outfitName:U, HumanVisual, ItemVisuals)` at v253 (`flags`: `0x01` female, `0x02` zombie; client index `descriptorId - 1000` in `0..=32766`). Empty: `00 00`.
3. **ID `3` (`RadioData`):** `list32(mediaId:U)` preserving index order (352 vanilla entries).
4. **ID `4` (`WorldMap`):** implicit v253, symbols format `2`: `fontCount:u8, layerNames:U[fontCount], list32(Symbol)`. Empty: 5 zero bytes.
   - `Symbol = id:i32, author:U, audience:u8, ?(audience & 0x08){list8(U)}, type:u8, x:f32, y:f32, anchorX:f32, anchorY:f32, scale:f32, rotation:f32, rgba:u8[4], collide:B, flags:u8, ?(flags & 0x04){minZoom:f32}, ?(flags & 0x08){maxZoom:f32}, tail`. Audience bits: `1` everyone, `2` faction, `4` safehouse, `8` explicit usernames. Flags: `1` matchPerspective, `2` applyZoom, `4` custom minZoom, `8` custom maxZoom. Tail: type `0` Text = `text:U, translated:B, fontIndex:u8`; type `1` Texture = `symbolId:U`.
5. **ID `5` (`PlayerVisited`):** `rawLength:i32, compressedLength:i32, zlib[compressedLength]`. Absent user data emits `0, 0`. Otherwise validate exact zlib stream inflating to `rawLength = (2 * width) * height * 8` (`width = maxCellX - minCellX + 1`, `height = maxCellY - minCellY + 1`, 8x8 units per 256-tile cell, 2 bits per unit: bit `0` visited, bit `1` known).

## 8. Character Creation, World Entry, and Split-Screen Binding

Detailed binary structures for `SurvivorDesc`, `HumanVisual`, `ItemVisuals`, and `SavedPlayer` are documented in [04-player-state-and-chat.md](04-player-state-and-chat.md).

### `0x0005 CreatePlayer`

- **C→S:** `playerIndex:i8, spawnRegionName:U, SurvivorDesc, CreationWorn, HumanVisual, list16(traitResource:U)`.
- **S→C:** `playerIndex:i8, SavedPlayer` at `WorldVersion 253` (no length prefix, magic, or version word).

Server spawn resolution order: (1) split-screen `"WithPlayer<1..4>"` if permitted, (2) non-default `SpawnPoint` server option, (3) matching region profession table (falling back to `Unemployed`, converting `worldX * 300 + posX`), (4) random fallback, (5) safehouse respawn if enabled. Centers player on `(x + 0.5, y + 0.5, z)`, applies traits/recipes, saves to the player store, and replies. Returning players who loaded slot `0` via `0x0004` skip `0x0005` completely.

### `0x0006 PlayerConnect` and `0x0007 ConnectedPlayer`

- **`0x0006 PlayerConnect` (C→S, `1/3/0`):** `playerIndex:i8, chunkGridWidth:i8`. Client immediately follows with `0x00D1 SyncPerks`, `0x00D2 SyncEquippedRadioFreq`, and `0x0064 TimeSync`.
- Server clamps `chunkGridWidth` to `[12, 20]` (`relevantRange = chunkGridWidth / 2 + 2`), verifies Steam and Lua checksum gates, loads the saved character, initializes chat (`0x010D`, `0x010E`, `0x0113`, `0x0115`), marks the connection fully connected, emits `0x0007 ConnectedPlayer` (local to owner, remote to all peers, and remote for existing peers to the joiner) plus `0x0130 PlayerRole`, `0x001A VariableSync`, `0x00AA PlayerInjuries`, **`0x0027 ServerMap`**, `0x0026 HiddenAuthors`, weather/climate (`0x00BD`, `0x004B`, `0x00BF`, `0x00C0`), and **`0x006E MetaData`**.

Sending `0x0027 ServerMap` and `0x006E MetaData` on `0x0006 PlayerConnect` (not only on `0x0005 CreatePlayer`) is mandatory so returning characters who skip `0x0005` initialize `loadedCells[playerIndex]` and avoid black unloaded-chunk overlays.

**`0x0007 ConnectedPlayer` (S→C, `1/3/0`):** discriminated by the leading `i16`:
- **Local owner (`first == -1`):** `i16(-1), playerIndex:i8, onlineId:i16, GameTime, bareHandsItemId:i32, XYZ, username:U, [steamId:u64 if Steam], Safety, Cheats, Role, Cheats(extraInfoFlags), tail`.
- **Remote observer (`first != -1`):** `onlineId:i16, bareHandsItemId:i32, XYZ, username:U, SurvivorDesc, HumanVisual, list16(ItemVisual), [steamId:u64 if Steam], Safety, Cheats, Role, Cheats(extraInfoFlags), XP, tail`.
- **Shared tail:** `tagPrefix:U, tagColor:RGB, hoursSurvived:f64, zombieKills:i32, displayName:U, speakColor:RGB, showTag:B, factionPvp:B, autoDrink:B, list32(location:U, itemFullType:U, itemId:i32), remoteSneakLvl:i32, remoteStrLvl:i32, remoteFitLvl:i32`.

`0x006E MetaData` (S→C): `list32(SafeHouse), list32(NonPvpZone), list32(Faction), list32(DesignationZone)` (`16` zero bytes when empty).

### `0x000F PlayerDataRequest` and Split-Screen (`0x0008`/`0x0009`)

- **`0x000F PlayerDataRequest` (C→S, `1/2/0`):** `onlineId:i16`. Sent when movement arrives for an unknown `onlineId`. Server replies with remote `0x0007 ConnectedPlayer`, state sync, and `0x00AA PlayerInjuries` when visible and relevant (or viewer has `SeesInvisiblePlayers`).
- **`0x0008 ConnectCoop` (C→S) / `0x0009 ConnectedCoop` (S→C):** attaches split-screen slots `1..=3` to an existing connection when `AllowCoop=true`.
  - Stage 1 C→S: `stage:u8(1), playerIndex:i8, username:U, x:f32, y:f32`. S→C `0x0009`: `granted:B(1), playerIndex:i8` or `granted:B(0), playerIndex:i8, reason:U`.
  - Stage 2 C→S: `stage:u8(2), playerIndex:i8, playerIndex:i8, chunkGridWidth:i8` (`playerIndex` is written twice).

## 9. Keep-Alive, Clocks, Timeouts, and Remote Disconnect (`0x0069`)

### Clocks and Transport Liveness

- Transport liveness uses RakNet `0x00 ID_CONNECTED_PING`, `0x03 ID_CONNECTED_PONG`, and `0x04 ID_DETECT_LOST_CONNECTIONS` (polled every `1,000 ms` for RTT metrics).
- **`0x0064 TimeSync` (C↔S, `0/2/0`):** `clientNs:i64, serverNs:i64` (16 B payload). Server echoes `clientNs` with its monotonic `serverNs`. Client computes `sample = serverNs - clientRecv + rtt / 2`, applies EWMA `(sample - shift) / 100`, and retries immediately until drift is within `10 ms`.
- **`0x006A SyncClock` (S→C, `1/2/0`):** `fastForward:B, timeOfDay:f32, nightsSurvived:i32` (9 B payload). Broadcast every `10,000 ms`, every tick during fast-forward, and on midnight rollover (`timeOfDay >= 24.0`).

### Verified Timeout and Cadence Constants

| Mechanism | Value |
|---|---|
| Initial `connectionTimestamp` / post-connect grace | `+15,000 ms` |
| Pre-auth login attempt timeout | `connectionTimestamp + 5,000 ms` (`20 s` nominal) |
| Pending Google Auth timeout | `connectionTimestamp + 60,000 ms` (`75 s` nominal) |
| Post-connect ping-kick grace | `connectionTimestamp + 60,000 ms` (`75 s` nominal); `PingLimit` checks `>= 60` 1 s samples with `>= 20` over limit |
| Missing `PlayerPacket` timeout | `30,000 ms` (when alive and outside a vehicle) |
| Server silent-player movement heartbeat | `1,000 ms` poll; relays `0x000D` if silent `> 2,000 ms` |
| Client remote-player inactivity despawn | `5,000 ms` since last update (`receivePlayerTimeout` locally) |
| Combat-logout delayed disconnect | `SafetyDisconnectDelay * 2,000 ms` (default `60` → up to `120,000 ms`) |
| Client reconnect cooldown | `10,000 ms` |
| Graceful shutdown broadcast flush | `5,000 ms` after `0x006C ServerQuit` |
| Periodic server player save | `180,000 ms` (3 min) |

### Remote Player Disconnect (`0x0069 PlayerTimeout`)

- **Wire format (S→C, `1/2/0`, mask `6`):** **`86 00 69 <onlineId:i16_be>`** (exact 5 bytes framed).
- **Triggers:** graceful RakNet `0x15`, transport timeout `0x16`, or server kick (`0x0073` + disconnect). When PvP safety cooldown is active (`PVP=true`, `SafetySystem=true`, `SafetyDisconnectDelay > 0`, `cooldown + toggle > 0`), the character remains in-world and vulnerable until the delay expires or the character dies; `0x0069` is deferred until final teardown.
- **Server teardown sequence:**
  1. Release loading-queue lock or waiting position.
  2. Reject all pending timed actions (`0x007A`) and item transactions (`0x0078`) belonging to the peer's occupied slots.
  3. Persist each occupied character.
  4. Remove the player from all server chat channels. Only active whisper/PM rooms emit a wire packet: **`0x010F PlayerLeaveChat`** (`86 01 0f | chatId:i32 | chatType:i32`, 11 bytes, `1/2/0`) to the remaining PM partner.
  5. Save occupied vehicles/trailers, revert driver authority to Server, clear seat, clear zombie target authority, remove player from world and maps.
  6. Broadcast **`0x0069 PlayerTimeout`** to every remaining fully connected peer (note: loading clients ignore `0x0069` without deferring it, so send only to fully connected peers).
  7. Update safehouse occupancy, cancel medical/trading requests, release Steam presence, and free slots.
- **Client cleanup:** removes remote map marker and cached position, clears local zombie target authority, clears occupied vehicle seat and sends `0x0044 VehicleRequest` (`flag=2`), removes the remote `IsoPlayer` from world and `IDToPlayerMap`, stops looped weapon audio, and refreshes the mini scoreboard.
- **Silent-client behavior:** clients locally despawn any remote player silent for `> 5,000 ms` using the same cleanup routine; servers must relay a heartbeat `0x000D` every `~2,000 ms` for stationary players. If movement arrives later for a locally timed-out ID, the client recovers with `0x000F PlayerDataRequest`.
- **OnlineID recycling hazard:** `0x0069` is `Reliable` unordered (`R=2`) while `0x0007` is `ReliableOrdered` (`R=3`). Always broadcast `0x0069` before freeing `onlineId`, attach a monotonic 64-bit generation counter internally, and recycle `onlineId` in FIFO order rather than immediate LIFO reuse.

| Signal | Recipients | Wire / P-R-C | World Effect | Connection / `onlineId` Fate |
|---|---|---|---|---|
| `0x0069 PlayerTimeout` | Other fully connected peers | `86 00 69 <id:i16>` (5 B), `1/2/0` | Despawns remote player and updates scoreboard | Departing peer removed; `onlineId` freed |
| `0x0016 PlayerDeath` | Relevant in-game peers | `DeadPlayerPacket` + inventory, `0/3/0` | Converts player to lootable `IsoDeadBody` | Connection stays open; `onlineId` stays bound until respawn or disconnect |
| `0x0073 Kicked` | Target peer only | `desc:U, reason:U`, `0/2/0` | Target disconnects; others get `0x0069` on server teardown | Closed and freed on teardown |
| `0x006C ServerQuit` | All in-game peers | `86 00 6c` (3 B), `0/2/0` | Clean shutdown notice | All sessions terminate cleanly |
| RakNet `0x15` / `0x16` | Point-to-point / local | `15` (1 B, R3) / local timeout | Triggers server teardown → `0x0069` to others | Transport closed |
