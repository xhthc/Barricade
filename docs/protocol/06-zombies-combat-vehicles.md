# 06. Zombies, Combat, Vehicles, and World Systems

Build `42.23.0` (`WorldVersion 253`). Multi-byte fields are big-endian without padding; offsets start after `86 <id:u16_be>`.

Primitive shorthand (see [README.md](README.md)): `i8/16/32/64`, `u8/16/32`, `f` (`f32`), `d` (`f64`), `b` (`bool`), `s` (`StringUTF`), `N8/16/32(T)` (signed count + `T[count]`), `?T` (presence byte + `T`), `P` (`f x, y, z`), `Fall` (`P, f direction`), `Tile` (`i32 x, i32 y, i8 z`), `CP`/`OP` (`i16` connection/online player ID), `Z`/`V` (`i16` zombie/vehicle runtime ID), `CID` (`i16 onlineId, u8 kind`: `0` unknown, `1` player, `2` zombie, `3` animal), `BodyID` (`i16 id, u8 4`), `MO` (`u8 type, i16 id`, plus `Tile` for types `1, 6, 7`: `0` null, `1` square object, `2` player, `3` zombie, `4` animal, `5` vehicle, `6` static moving, `7` moving), `NetObject` (`u8 type`: `0` none, `1` `i16 objectIndex, Tile`), `SizedItem` (`i32 len, rawItem[len]`).

## 1. Zombies (`0x002D..=0x0039`) and Corpses

### Authority and Ownership Rules

- Server assigns runtime zombie IDs `Z` (`i16`, skipping `-1` and active IDs) and owns simulation authority assignment per zombie.
- Ownership re-evaluates every `2,000 ms` (or immediately if unowned): prefers a fully connected grappler, then targeted player within `(relevantRange - 2) * 10`, else nearest living player with **`1.618034x` hysteresis** (switch owner only when `currentOwnerDist > 1.618034 * candidateDist`). Passengers in vehicles moving at 2D speed `> 2` redirect ownership to the driver.
- Servers push each peer's full owned set via `0x002D ZombieList` whenever the ordered set changes and refresh nonempty lists every `3,000 ms`. Reject `0x002E`/`0x002F` simulation updates from non-owners.
- Clients send owned zombies every `200 ms` when nearby neighbors exist (else `4,000 ms`), capped at `300` snapshots per normal batch. Servers drain up to `300` requested snapshots (`0x0033`) per peer per tick before appending changed remote zombies.

### Zombie Packet Bodies

| Hex | Name | Dir, P/R | Payload and Semantics |
|---|---|---|---|
| `0x002D` | `ZombieList` | S, `1/0` | `N16(Z)`. Full owned authority set for the receiving peer. |
| `0x002E` / `0x002F` | `ZombieSimulationUnreliable` / `Reliable` | C, `2/0`, `0/2` | `N16(ZombiePacket)`. Owner-simulated updates (up to `300`/batch). |
| `0x0030` / `0x0031` | `ZombieSynchronizationUnreliable` / `Reliable` | S, `2/0`, `0/2` | `neighbor:b, N16(ZombiePacket)`. `neighbor=1` sets client cadence to `200 ms` (else `4,000 ms`). |
| `0x0032` | `ZombieDeleteOnClient` | S, `1/2` | `N16(Z)`. Removes zombies on client. |
| `0x0033` | `ZombieRequest` | C, `1/2` | `N16(Z)`. Requests full snapshots for unknown IDs (answered via `0x0030`/`0x0031`). |
| `0x0034` | `ZombieStagger` | Both, `0/3` | `Z, Fall`. Owner only; reject squared XY distance `> 15`. |
| `0x0035` | `ZombieDeath` | S, `0/3` | `Death (32 B), InventoryLinks`. |
| `0x0036` | `SlowFactor` | S, `1/2` | `CP, f slowTimer, f slowFactor`. |
| `0x0037` | `ZombieControl` | S, `0/2` | `Z, CP`. Assigns target player and resets sight timer. |
| `0x0038` | `Thump` | Both, `1/2` | `Z, u8 thumpType (0 none, 1 door, 2 claw, 3 bang), MO` (`6` B or `15` B payload). Animation/target only; damage uses `0x00A3`. |
| `0x0039` | `ZombieFall` | Both, `0/3` | `Z, b fallOnFront`. Updates corpse pose by former character ID. |

### `ZombiePacket` Record (Non-Numeric Flag Order)

Minimum `26` bytes; no per-record length prefix. Absent bits reset to their defaults:

| Condition | Fields | Defaults / Notes |
|---|---|---|
| Always | `Z, u8 mask, f x, f y, i32 outfit, i16 healthScaled1000, u8 walkType` | `walkType`: `0..4` normal, `5..9` sprint, `10..12` slow |
| `mask & 0x08` | `u16 variables` | `0`. Bits `0..13`: fakeDead, lunger, running, crawling, sitAgainstWall, reanimatedPlayer, onFire, useless, onFloor, reanimatedForGrapple, canWalk, skeleton, fallOnFront, animRecording |
| `mask & 0x40` | `i8 z` | `0` |
| `mask & 0x02` | `i16 targetOnlineId, i16 timeSinceSeenFlesh, i16 targetAngleScaled1000` | `-1, 0, 0` |
| Always | `f facingRadians` | |
| `mask & 0x04` | `i16 speedModScaled1000, i8 prediction, f realX, f realY, i8 realZ` | `1000, 0, predicted XYZ` (`prediction`: `0` stationary, `1` extrap, `2` path, `3` thump, `4` climb, `5/6` lunge, `7/8` walk) |
| `mask & 0x01` | `u8 state` | `0` (`Idle`; `ZombieState` ordinals `0..=40`) |
| `mask & 0x20` | `BodyID` | `-1` (reanimation link) |
| `mask & 0x10` | `u8 goal`, tail | `0` none, `1` character → `OP`, `2` location / `3` sound → `P`, `4..8` no tail |
| `mask & 0x80` | `OP grappler, s sharedGrappleType` | `-1, ""` |
| Always | `i32 skinTextureIndex` | Final field |

### Death, Corpses, and `DeadBody` Persistence

- **`Death` (32 B):** `P, BodyID, CID victim, CID killer, f angle, b fallOnFront, f reanimateTime, i16 staticMovingIndex`.
- **`InventoryLinks`:** `ItemContainer.save`, `N8(s location, i16 savedIndex)` (worn), `N8(s location, i16 savedIndex)` (attached). Appended to `0x0035 ZombieDeath` and `0x0016 PlayerDeath` (omitted on `0x0040 AnimalDeath`).
- **`0x005C BurnCorpse` (C, `2/2`):** `CP, BodyID` (planar distance `<= 1.8`).
- **`0x0083 AddCorpseToMap` (S, `1/3`):** `BodyID, i16 formerOnlineId, Tile, DeadBody, i32 x, i32 y, i32 z, i32 objectIndex, b special, b world`.
- **`0x0085 RemoveCorpseFromMap` (Both, `1/2`):** `BodyID, CID` (server checks `ManipulateZombie` / `AnimalCheats` / `ConnectWithDebug`).
- **`DeadBody` (`WorldVersion 253`):** `MovingSave(11)` (`b(1), u8(11), f offX, offY, P, i32 dir, ?KahluaTable`), `b female, b wasZombie, b animal`, `[if animal: s type, f size, N8(AnimalGene), N8(s disorder), s customName, corpseItem, f weight, s invIcon, f shadowBM, shadowFM, shadowW]`, `BodyID, b multiplayer, i32 persistentOutfit, ?SurvivorDesc, u8 visualType (0 HumanVisual, 1 AnimalVisual), visual, b hasContainer ? (i32 containerId, InventoryLinks), f deathTime, f reanimateTime, u8 flags (0x01 front, 0x02 killedByFall), b skeleton, f angle, u8 zombieRot, u8 animalRot, s rottenTexture, s skelInvIcon, b crawling, b fakeDead, b ragdoll`, `[if ragdoll: N32(i32 boneIdx, f trans[3], f rot[4], f scale[3]), 0..=256 bones]`.

## 2. Combat and PvP (`0x0098..=0x00B3`)

### `0x0098 PlayerHit` Envelope (Both, `0/3`)

```text
CP | i32 weaponItemId | N8(i32 subPacketId, PlayerHitBase, <subtype tail>)
```

Sub-packets `0x0099..=0x009E` have handler mask `0` and travel only inside `0x0098` (with 4-byte `i32` sub-packet ordinal and no inner byte length):

- `HitInfo = MO, NetObject window, P, f dot, f distanceSquared, i32 chance`.
- `AttackVars = u8 mask (0x01 bareHands, 0x02 floor, 0x04 closeKill, 0x08 shove, 0x10 grapple), MO groundTarget, f useChargeDelta, i32 recoilDelay, N8(HitInfo) standing, N8(HitInfo) prone` (max `100` each).
- `Character = CID, u16 flags (0x01 dead, 0x02 closeKilled, 0x04 behind, 0x08 fallFront, 0x10 knockedDown, 0x20 onFloor), s charReaction, s playerReaction, s zombieReaction`.
- `HitPlayer = Character, u16 flags (0x01 floor, 0x02 shove, 0x04 behind, 0x08 crit, 0x10 grapple, 0x20 dragDown, 0x40 shoveStomp), f charge, f perkAiming, f combatSpeed, u8 attackType (0..=15), AttackVars, N8(HitInfo)`.
- `HitZombie = Character, u16 flags (0x01 staggerBack, 0x02 fakeDead, 0x04 becomeCrawler, 0x08 crawling, 0x10 knifeDeath, 0x20 jawStab, 0x40 didDamage), s attackOutcome, s attackPosition`.
- `Hit` (21 B) = `f force, f dirX, f dirY, i8 head, b legs, b ignoreDamage, b miss, b removeKnife, f damage`.
- `TracerInfo = b hasEnd, b hasSquare, f range, [if hasEnd: P], [if hasSquare: Tile]`.
- `PlayerHitBase = HitPlayer wielder, i32 weaponItemId, N8(Hit), N8(TracerInfo)` (max `100` each).
- `Thumpable = P, i32 objectIndex`. `Bite = u16 flags (0x01 eatBody, 0x02 damaged, 0x04 defended, 0x08 scratch, 0x10 laceration), f dir, s reaction, i8 bodyPart`. `VehicleDamage = Hit, b fromBehind, b staggerBack, b knockedDown`. `AnimalDamage = b ignore, f damage`.

| Inner ID | Name | Tail after `PlayerHitBase` | Server Validation Checks |
|---|---|---|---|
| `0x0099` | `PlayerHitSquare` | `P` | Long distance (`<= relevantRange * 8 * 1.2`) |
| `0x009A` | `PlayerHitObject` | `Thumpable` | Long distance, weapon range (`max(0, dist - 5) <= maxRange`) and ammo |
| `0x009B` | `PlayerHitVehicle` | `V` | Long distance |
| `0x009C` | `PlayerHitZombie` | `HitZombie, Fall` | Long distance, weapon; client-rolled damage accepted only in `0..=200` |
| `0x009D` | `PlayerHitPlayer` | `HitPlayer, Fall` | Long distance, weapon, PvP safety, non-PvP zone, target alive |
| `0x009E` | `PlayerHitAnimal` | `i16 animalId` | Long distance, weapon |

### Other Combat, Sound, and Weapon Packets

| Hex | Name | Dir, P/R | Payload |
|---|---|---|---|
| `0x009F` | `ZombieHitPlayer` | Both, `0/3` | `HitZombie, HitPlayer, Bite` (requires zombie owner, short distance `<= 10`, target on sender) |
| `0x00A0..=0x00A2` | `AnimalHitPlayer` / `Animal` / `Thumpable` | S, `0/3` | `i16 animalId` + (`HitPlayer, AnimalDamage` \| `i16 animalId, AnimalDamage` \| `Thumpable`) |
| `0x00A3` | `ZombieHitThumpable` | Both, `0/3` | `N16(Z, Thumpable)` (damage path separate from `0x0038`) |
| `0x00A4..=0x00A6` | `VehicleHitZombie` / `Player` / `Animal` | Both / C, `0/3` | `HitPlayer driver, V`, (`HitZombie` \| `HitPlayer` \| `i16 animalId`), `VehicleDamage`, `[Fall for zombie/player]` |
| `0x00AD` | `AttackCollisionCheckPacket` | C, `0/3` | `CP, i32 weaponId, i32 hitCount, u16 mask (0x01 floor, 0x02 shove)` |
| `0x00AE` | `PlayerEmptyShot` | Both, `2/0` ch 5 | `CP` |
| `0x00AF` | `PlayerSteppedOnGlass` | C, `2/2` | `CP` |
| `0x00B0` | `HitStatistic` | S, `2/2` | `f bulletsChanceHit, f bulletsChanceMissed, f bulletsDamageIgnored` |
| `0x00B2` | `RangedWeaponSound` | Both, `1/2` | `s sound, f x, y, i8 z, OP, f inside, f roomSize` |
| `0x00B3` | `LoopedRangedWeaponSound` | Both, `1/2` | `b stop, OP`, if `stop` `b cancelPrevious`, else `s sound, f x, y, i8 z, f inside, f roomSize` |
| `0x0017` | `ChangeSafety` | Both, `1/2` | `CP, b enabled, b last, f cooldown, f toggle` |
| `0x0097` | `SyncHandWeaponFields` | S, `1/2` ch 1 | `CP, ContainerID, i32 itemId, ammo, b chambered, containsClip, i32 spentCount, b spentChambered, jammed, f maxRange, minRanged, i32 clipSize, reloadTime, recoilDelay, aimingTime, hitChance, f minAngle, minDamage, maxDamage, N8(raw WeaponPart), ?KahluaTable` |
| `0x00E5` | `PVPEvents` | Both, `2/2` | `b clear, N32(s timestamp, s wielder, s target, P)` (`PVPLogTool` capability) |

## 3. Vehicles (`0x0044..=0x0056`)

Runtime vehicle IDs `V` occupy `0..=32766` (`-1` empty), distinct from persistent vehicle IDs. Physics authorization modes (`Auth = i32 mode, OP player`): `0` Server, `1` LocalCollide, `2` RemoteCollide, `3` Local, `4` Remote. Seat `0` is the driver; entering/running transfers authority from Server to driver, and leaving reverts to Server.

Shared records: `VH = V, P` (`z` is physics height), `Passengers = OP[maxSeats]` (no count), `Wheel = f steering, f rotation, f skid, f suspensionLength`, `Pose = P, f quat[4], f vel[3], f engineSpeed, f throttle`, `Frame(T) = i16 len, T, u8(0xFF)`, `Interp = Frame(i64 timeMs, Pose, N16(Wheel))` (`58 + 16*wheels` B).

| Hex | Name | Dir, P/R | Payload |
|---|---|---|---|
| `0x0044` | `VehicleRequest` | C, `1/2` | `N16(V, u16 mask)` (`0x0001` full, `0x0002` position, `0x4000` relevance check → `0x004C` if irrelevant) |
| `0x0045` | `VehicleFullUpdate` | S, `1/3` | `VH, VehicleSave253, Auth, Interp, Passengers` (no outer length or `0xFF`) |
| `0x0046` | `VehicleUpdate` | S, `1/3` | `VH, u16 mask, Frame(<masked delta fields in table below>)` |
| `0x0047` / `0x0048` | `VehiclePhysicsReliable` / `Unreliable` | Both, `1/2`, `2/0` ch 8 | `V, i64 timeMs, f force, Pose, u8 gear (0 rev, 1 N, 2..9 gears 1..8), N16(Wheel), f speedKmH` (`69 + 16*wheels` B; server requires monotonic `timeMs` within `1000 ms` of server time) |
| `0x0049` / `0x004A` | `VehicleTowingAttach` / `Detach` | S, `1/3` | Attach: `V towing, V towed, s attA, s attB`; Detach: `V a, V b` |
| `0x004B` | `VehicleTowingState` | S, `1/2` | `N32(V towing, V towed)` |
| `0x004C` | `VehicleRemove` | S, `1/3` | `V` |
| `0x004D` | `VehicleCollide` | C, `1/2` | `V, OP, b isColliding` |
| `0x004E` | `VehiclePassengerPosition` | Both, `1/2` | `V, i32 seat, s position` |
| `0x004F` / `0x0050` | `VehiclePassengerRequest` / `Response` | C / S, `1/2` | Req: `i32 playerSlot, i32 wx, wy, i64 loaded`; Resp: `V, i32 seat, i32 wx, wy, i64 loaded` (7x7 chunk bitmask) |
| `0x0051..=0x0053` | `VehicleEnter` / `Exit` / `SwitchSeat` | Both, `1/3` | `V, CP, i32 to` / `i32 from` / `i32 from, i32 to` |
| `0x0054..=0x0056` | `VehicleSoundAdd` / `Remove` / `Update` | S, `2/2` ch 8 | Sound-only telemetry (`Add` all fields, `Remove` `V`, `Update` `V, u16 mask` for `0x0001..0x1000`) |

### `0x0046 VehicleUpdate` Field Order (Non-Numeric Mask Order)

`Parts(T) = u8 count, u16 byteLen, (u8 partIdx, T)[count], u8(0xFF)`. `Block16(T) = u16 byteLen, T`:

| Mask | Payload (Emit in This Exact Row Order) |
|---|---|
| `0x0002` | `Interp` |
| `0x0004` | `u8 engineState (0..7), i32 quality, loudness, power`, `[u8 reason if state is 4 or 7]` |
| `0x1000` | `b hotwired, hotwireBroken, f regulatorSpeed, b entered, keysInIgnition, i32 keysContainerId, b keyOnDoor, ?SizedItem key, f rust, f blood[4], f hsv[3], i32 skin, b alarmed` |
| `0x0008` | `b headlights, stoplights, u8 lightCount, b active[lightCount]` |
| `0x0400` | `u8 flags (0x01 alarmSound, 0x02 alarmActive, 0x04 horn, 0x08 reverse), [if 0x02: d alarmStart], i8 lightbarMode, i8 sirenMode` |
| `0x0800` | `Parts(i32 condition)` (signed `i8` count and `i16` byteLen) |
| `0x0010` | `Parts(Block16(KahluaTable))` |
| `0x0020` | `Parts(f usedDelta)` |
| `0x0080` | Repeated `(u8 partIdx, ?SizedItem)` terminated by `0xFF` |
| `0x0200` | `Parts(Block16(Door))` (`b open, b locked, b brokenLock`) |
| `0x0100` | Repeated `(u8 partIdx, Window)` (`i8 condition, b open`) terminated by `0xFF` |
| `0x0040` | `N8(i8 partIdx, i8 modelIdx)` |
| `0x2000` | `Auth` |
| `0x4000` | `Passengers` |

### `VehicleSave253` and `VehiclePart`

Embedded verbatim inside `0x0045` (no outer world-version prefix):
1. `MovingSave(33)`, `f physicsZ, f quat[4], s script, i32 skin, b engineRunning`.
2. `i32 frontMax, rearMax, frontCur, rearCur, loudness, quality, keyId, i8 keySpawned, b headlights, created, horn, reverseSound, i8 lightbarMode, sirenMode, N16(VehiclePart)`.
3. `b keyOnDoor, hotwired, hotwireBroken, keysInIgnition, f rust, f hsv[3], i32 enginePower, i16 runtimeV, i32 mechanicalId, b alarmed, d alarmStart, s chosenSound, d sirenStart, ?SizedItem key`.
4. `N8(s bloodLoc, i8 intensity), b hasTow ? (i32 towingId, s attSelf, s attOther, f zOffset), i32 towedById (-1), f regulatorSpeed, b entered, b moved, b attemptedKeyDrop`.
5. `i32 animalBlockBytes` (covers `b hasAnimals` and optional `N32(IsoAnimal without class header)`; empty = length `1` + byte `0`).

**`VehiclePart`:** `s partId, b created, f lastUpdated, ?SizedItem item, ?ItemContainer, ?KahluaTable, ?DeviceData, ?(b active, f offX, offY, intensity, dist, i32 focus), ?(b open, locked, brokenLock), ?(i8 cond, b open), i32 condition, f wheelFriction, i32 installerSkill, f suspCompression, f suspDamping, ?GameEntity`.

## 4. Barricades, Construction, and Timed Actions

`Action` header: `i8 id, u8 state (0 Reject, 1 Request, 2 Accept, 3 Done), CP`, appending `i64 durationMs` when `state == 2`.

| Hex | Name | Dir, P/R, Ch | Payload |
|---|---|---|---|
| `0x0059` | `SmashWindow` | Both, `1/2` ch 0 | `NetObject, u8 action (0 smash, 1 removeGlass)` |
| `0x0079` | `GeneralAction` | C, `1/3` ch 1 | `Action` header (`state=0` cancels active timed action) |
| `0x007A` | `NetTimedAction` | Both, `1/3` ch 1 | `Action` header; C `Request` adds `s type, s name, P table(actionArgs)`. Server duration = `adjustMaxTime(getDuration) * 20` ms (or `-1` looped). |
| `0x007B` | `BuildAction` | Both, `1/3` ch 1 | `Action` header; C `Request` adds `P, b north, s spriteName, P table({Type, Name?, Arguments})`. Duration = `(200 - Woodwork*5 - (Handy ? 50 : 0)) * 20` ms. |
| `0x0082` | `AddObjectToMap` | Both, `1/3` ch 1 | `P, s spriteName` (`AddItem` capability) |
| `0x0089` | `AddBrokenGlass` | Both, `1/2` ch 0 | `Tile` |
| `0x008B` | `SledgehammerDestroy` | Both, `1/2` ch 0 | `Tile, i16 objectIndex` (`UseDebugContextMenu` capability; checks `AllowDestructionBySledgehammer`) |
| `0x00C1` / `0x00C2` | `IsoRegionServerPacket` / `RequestFullUpdate` | S / C, `1/2` ch 0 | S `i64 serverNs, regionChunkData`; C empty |
| `0x00C4` | `SyncThumpable` | Both, `1/2` ch 0 | `NetObject, i32 lockedByCode, b lockedByPadlock, i32 keyId` |
| `0x00C8` | `ObjectChange` | S, `1/3` ch 0 | `u8 targetType (0 sq+objIdx, 1 CP, 2 V, 3 sq+worldItemId, 4 sq+staticMovingIdx), u8 changeId, body` |
| `0x00D7` / `0x00D8` | `ChunkObjectStateResponse` / `Request` | S / C, `1/2` ch 3 | `0x00D8`: `N32(i16 wx, i16 wy)` (count = `2 * chunks`); `0x00D7`: `i16 wx, i16 wy, (i16 sqIdx, i16 objIdx, i32 nameHash, i16 len, bytes[len])*` |
| `0x00F2` | `ConstructedZone` | Both, `1/2` ch 0 | `i32 x, i32 y, i32 z` |

`IsoBarricade` (`classId = 27`) holds mutually exclusive states: 1..4 planks (`1000` HP each), metal bars (`3000` HP), or metal sheet (`5000` HP, damaged `< 2500`). Syncs via `0x00C5` (base tail + `i32 metalHealth, metalBarHealth, plankHealth[4]`), `0x00C8` `STATE`, and `0x0084` on destruction.

## 5. Electricity, Water, and World Utilities

- **World age:** `worldAgeHours = nightsSurvived * 24 + (timeOfDay >= 7 ? timeOfDay - 7 : timeOfDay + 17)`; `worldAgeDays = worldAgeHours / 24.0 + (TimeSinceApo - 1) * 30`.
- **Grid power:** active when `!square.isNoPower && worldAgeDays <= elecShutModifier` (inclusive). Appliances check `haveElectricity() || hasGridPower()`.
- **Grid water:** infinite on `WATER_AMOUNT >= 9999` tiles; indoor piped fixtures active while `worldAgeDays < waterShutModifier` (strict `<`).
- **`IsoGenerator` (`classId = 22`):** fuel stored in liters `0.0..=10.0`, default horizontal radius `20` tiles, vertical `+/- 3` levels. Active generators record their `Tile` in each touched chunk's footer ([03-world-and-objects.md](03-world-and-objects.md#2-worldversion-253-isochunk-format)). Syncs via `0x00C5` (`f fuel, i32 condition, b activated, b connected`, 26 B total). Indoor running generators broadcast **`0x00DB ToxicBuilding`** (S, `1/2`): `i32 centerX, i32 centerY, b toxic`.
- **Lights and plumbing:** room switches update `0x006F MetaGrid`; modifiable lamps sync via **`0x00D6 SyncCustomLightSettings`** (Both, `1/2`): `NetObject, b activated, canBeModified, useBattery, hasBattery, ?s bulbItem, f power, delta, r, g, b`. Plumbed fixtures inspect `(x, y, z+1)` and its 8 neighbors for `IsoThumpable` fluid collectors and replicate via `0x00C8 USES_EXTERNAL_WATER_SOURCE`. Rain collectors add `0.005 * precipIntensity * (snow ? 0.5 : 1.0) * rainCatcher * gameSeconds` L per tick and sync via `0x00C5`.
- Live sandbox/weather updates use `0x006B SandboxOptions` (`SandboxOptions` capability) and `0x00BF ClimateManagerPacket` (`ClimateManager` capability).

## 6. Farming (`0x0090 GlobalObjects`)

Farming runs as Lua global object system `"farming"` over **`0x0090 GlobalObjects`** (Both, `1/2` ch 0), with asymmetric framing:

| Dir & `subType` | Wire Body |
|---|---|
| C→S `2` (`ClientCommand`) | `i8 playerSlot (-1 any), u8(2), s systemName, s command, ?N(args)` |
| S→C `1` (`ServerCommand`) | `u8(1), s systemName, s command, ?N(args)` |
| S→C `3` / `5` (`New` / `UpdateLuaObjectAt`) | `u8(3\|5), s systemName, Tile, N(syncedModData)` |
| S→C `4` (`RemoveLuaObjectAt`) | `u8(4), s systemName, Tile` |

Global object save files (`gos_<name>.bin`) start with ASCII `"GLOS"`, `i32 worldVersion(253)`, `?K(systemModData)`, `N32(Tile, ?K(objectModData))`. Farming commands (`plow, seed, water, fertilize, cureMildew, cureFlies, cureAphids, cureSlugs, harvest, removePlant, kill, destroy, cheat`) arrive via `0x007A` / `0x0090`; plot tiles replicate via `0x0081`, `0x0084`, `0x00C8`, and `0x00C7`.

## 7. Animals (`0x003A..=0x0043`), `GameEntity`, and Fluids

### Animal Protocol, Authority, and Persistence

Animals are server-authoritative (`i16` IDs `0..=32766`). Updates travel on channel `7` (`800 ms` within half relevance distance, `1,000 ms` at full relevance, reliable every `2,000 ms`, capped at `150` animals per packet).

| Hex | Name | Dir, P/R, Ch | Payload |
|---|---|---|---|
| `0x003A` | `AnimalCommand` | Both (`AnimalCheats`), `1/3` ch 1 | `u8 type (0..=15), u8 flags, i16 animalId`; `type == 14` (`UpdateGenome`) adds `N32(AnimalGene)`, else `CP, V, NetObject, BodyID, i32 x, y, z, i32 itemId, [SizedItem if itemId != -1]` |
| `0x003B` | `AnimalOwnership` | S, `0/3` ch 7 | `N32(i16 owned), N32(i16 deleted)` (unused by reference server) |
| `0x003C` | `AnimalPacket` | Both, `2/0` ch 7 | Embedded state record below |
| `0x003D` / `0x003E` | `AnimalUpdateReliable` / `Unreliable` | Both, `0/2` / `2/0` ch 7 | `N32(i16 deletedId)` (C→S requires `AnimalCheats`), `N32(requested)` (C: `i16 animalId`; S: `i16 animalId, i32 saveLen, AnimalPacket(flags=6), IsoAnimal(serialize=false)`), plus S→C `N32(i16 animalId, AnimalPacket)` |
| `0x003F` | `AnimalEvent` | Both, `2/2` ch 7 | `u8 eventId (0 Alerted, 1 ClimbFence, 2 Eating, 3 Unknown), i16 animalId, i16 alertedId, P, s param, b isAlerted` |
| `0x0040` | `AnimalDeath` | S, `0/3` ch 0 | `Death` (32 B, no inventory links) |
| `0x0041` | `AnimalTracks` | Both, `1/2` ch 0 | C: `CP`; S: `CP, AnimalTracks, [i32 itemId if isItem]` |
| `0x0042` | `AddTrack` | S, `1/2` ch 0 | `Tile, AnimalTracks` |
| `0x0043` | `ManageAnimalTrackOnWorldMap` | S (`AnimalCheats`), `2/2` ch 7 | `b isAdded`: if `1` `AnimalTracks`, else `i32 x, i32 y` |

**`AnimalPacket` (non-numeric flag order):**
1. Always: `u16 flags, u8 vars (0x01 onFloor, 0x02 dead, 0x04 running, 0x08 attacking), u8 realState, u8 location (0 world, 1 hutch, 2 trailer, 3 inv, 4 hook)`, if `location == 2` `V`, else if `location == 1` `i8 nestBox, i8 hutchPos`.
2. Always: `Prediction` (`u8 type, P, f dir, f moveDir, f speed, i8 dist`, plus `f pathX, f pathY` when `type == 2`).
3. `0x0002` `s idleAction`; `0x0004` `s type, s breed`; `(flags & 0x0006) != 0` `Tile`. (`0x0008` writes no wire field.)
4. Only when `location != 4`: `0x0020` `f milkQty, i64 lastMilked`; `0x0040` `f woolQty`; `0x0080` `i8 acceptance`; **`0x0010`** `i32 pregnantTime` (out of numeric order); `0x0100` `s customName`; `0x0200` `i16 motherId`; `0x0400` `f maxMilkActual`; `0x0800` `i32 fertilizedTime`; `0x1000` `i8 lastImpregnateTime`; then always `i32 age, f weight, i8 stress, i8 thirst, i8 hunger, i8 health` (last three scaled x100).

**`IsoAnimal` (`WorldVersion 253`):** optional `(u8(1), u8(36))` when `serialize=true`, then `i64 zoneUuid[2], P, i32 dir, Stats (24 f), s type, s breed, s customName, K modData, i32 itemId, b female, i32 animalId, N32(AnimalGene), ?(i32 treeX, treeY), i32 age, d hoursSurvived, i64 calTimeMs, f size, i32 attachBackToMother, ?i32 motherId, ?i32 pregnantTime, b canHaveMilk, f milkQty, f maxMilkActual, i32 milkRemoved, i8 preferredHutchPos, [f woolQty if breed has wool and maxWool > 0], i32 fertilizedTime, b fertilized, [i32 eggsToday if eggsPerDay > 0], f stress, N32(i16 playerId, f acceptance), f weight, i64 lastPregnancyTime, i64 lastMilkTimer, i32 lastImpregnateTime, f health, d virtualId, s migrationGroup, i32 clutchSize, ?(i32 hookX, hookY, hookZ), f petTimer, b wild, i16 onlineId`.

Unloaded population cells persist in `apop/apop_<cellX>_<cellY>.bin`: `i32 worldVersion(253)` followed by `1024` `AnimalChunk` records (`N16(VirtualAnimal), N16(AnimalTracks)`).

### `GameEntity`, `ComponentType`, and `FluidContainer`

World `IsoObject` entities compute `entityNetId:i64 = ((i64)objectIndex << 40) + ((i64)z << 32) + ((i64)y << 16) + (i64)x`; `InventoryItem` entities use `(i64)item.id`. See [README.md](README.md#shared-gameentity-component-records) for the complete 27-slot `ComponentType` table.

- **`0x012D GameEntity` (Both, `1/3` ch 0):** `i64 entityNetId, i16 ownerOnlineId (-1 unless player-owned item), i16 componentId (-1 for entity-level), i16 entityPacketType (1000..=1011), payload`:
  - `1000 UpdateUsingPlayer`: `?(s username, i16 onlineId)`.
  - `1001 SyncGameEntity` (S): `?i16 usingPlayerOnlineId, N8(i16 componentId, componentSyncData)`.
  - `1002 RequestSyncGameEntity` (C): empty.
  - `1003`/`1004` `CraftLogicSync` / `Full`; `1005` `CraftLogicStartRequest` (`CP` + `s recipeName` on `CraftLogic`, `CP` only on `FurnaceLogic`/`DryingLogic`); `1006` `CraftLogicStopRequest` (`CP`).
  - `1007..=1010`: `MashingLogic` sync/start/stop (`CP`). `1011`: `ResourcesSync` (unhandled in Build `42.23.0`).
- **`0x012E SyncEntityResource` (S, `1/3` ch 0):** `i64 entityNetId, s resourceId`, then `s id, u8 resourceType (0 Any, 1 Item, 2 Fluid, 3 Energy), u8 resourceIO (1 Input, 2 Output, 3 Any), u8 flags (0x01 locked, 0x02 d progress, 0x04 u8 channel, 0x08 flags)`, plus subclass payload (`ResourceFluid` appends `FluidContainer`).

**`FluidContainer` wire format:**
- `u16 mask`: `0x0001 f capacity (1.0)`, `0x0002` fluids (`0x0004` = single inline `FluidInstance`, else `N8(FluidInstance)`), `0x0008 FluidFilter whitelist`, `0x0010 FluidFilter blacklist`, `0x0020` `inputLocked`, `0x0040` `canPlayerEmpty`, `0x0080 s containerName`, `0x0100` `hiddenAmount`, `0x0200 f rainCatcher`.
- `FluidInstance`: `u8 mask` (`0x01 i8 fluidTypeId`, `0x02 s moddedFluidName`, `0x04` 3 packed RGB bytes), `f amount`.
- `FluidFilter`: `b isWhitelist, N8(i8 fluidTypeId), N8(s fluidName), N8(i8 fluidCategoryId)`.
- **`FluidType` IDs:** `1` Water, `2` Petrol, `3` RubbingAlcohol, `4` TaintedWater, `5` Beer, `6` Whiskey, `7` SodaPop, `8` Coffee, `9` Tea, `10` Wine, `11` Bleach, `12` Blood, `14` Honey, `15` Mead, `16` Acid, `17` SpiffoJuice, `18` SecretFlavoring, `19` CarbonatedWater, `20` CowMilk, `21` SheepMilk, `22` CleaningLiquid, `23` AnimalBlood, `24` AnimalGrease, `64` Dye, `65` HairDye, `66` Paint, `70..73` Poison (`Weak/Normal/Strong/Potent`), `74` AnimalMilk, `127` Modded, `-1` None.
- **`FluidCategory` IDs (`1..=12`):** `Beverage, Alcoholic, Hazardous, Medical, Industrial, Colors, Dyes, HairDyes, Paint, Fuel, Poisons, Water`.
- **Invariants:** at most `8` distinct fluids per container (`MAX_FLUIDS = 8`), `MIN_UNIT = 1e-4` L, `MIN_CONTAINER_CAPACITY = 0.05` L. Reject nonfinite or negative fluid capacities and amounts.
