# 03. World, Chunks, and Objects

Build `42.23.0` (`WorldVersion 253`). Multi-byte fields in `0x00C5` and `IsoChunk` streams are big-endian; static map files (`.tiles`, `.lotheader`, `.lotpack`) use little-endian integers.

See [README.md](README.md) for primitive notation (`B` = 1-byte bool, `S` = `StringUTF`, `Tile`/`xyZ` = `i32 x, i32 y, i8 z`, `Item` = length-prefixed `InventoryItem.saveWithSize`) and [Shared GameEntity Component Records](README.md#shared-gameentity-component-records).

## 1. `0x00C5 SyncIsoObject`

Priority `1`, reliability `2` (Reliable), channel `3`, capability `LoginOnServer`, bidirectional. Synchronizes a single world object per packet. Payload offsets start after `86 00 c5`:

| Offset | Type | Field |
|---:|---|---|
| `0, 4, 8` | `i32` x 3 | Absolute `x, y, z` (signed basement `z`) |
| `12` | `i8` | Zero-based index in the square's `objects` list (`0..=127`, `< objects.size()`) |
| `13` | `i8` | `exist`: only `1` dispatches; other values stop after the 16-byte prefix |
| `14` | `i8` | `state`: class-dependent (`1` = true for boolean states) |
| `15` | `i8` | `classId`: object factory class ID (`0..=41`) |
| `16` | variable | Class-specific body below |

Missing squares, out-of-range indices, or mismatched `classId` drop the update. Indices always refer to the square's primary `objects` list (not `specialObjects` or `worldObjects`). Validate reach, authority, and the complete payload before mutating world state.

### Class Sync Bodies

`G` denotes the generic `IsoObject` body below. Sizes include the 16-byte prefix.

| Class ID / Name | `state` | Body (Wire Order) | Semantics |
|---|---:|---|---|
| Default (`0`, `23`, `28`, `41`, etc.) | `0` | `G` | Water, fluid, durability, health, sheet rope, unplug state. Window frames carry no window tail. |
| `6` `WorldInventoryItem` | `1` | `f32 xoff, yoff, zoff; FluidSync` | Placement offsets and fluid update; no item or item ID here. |
| `8` `Curtain` | `open` | Empty (`16` B) | Toggles open/closed sprite and refreshes visibility and lighting. Server broadcasts including sender. |
| `16` `Stove` | `activated` | `i32 secondsTimer, f32 maxTemperature` (`24` B) | Applies timer and temperature cap before activation and updates generator draw. Server excludes sender. |
| `17` `Door` | `0` | Door body below (`28` B single/double; `29 + 12*N` B garage) | Replaces `G` completely. |
| `18` `Thumpable` | `0` | `G; B open, locked, lockedByKey, lockedByPadlock; i32 keyId, health; i16 lastPlayerOnlineId; B triedBarricaded, triedLocked` | 16 bytes after `G` (`health` appears in both `G` and tail). No garage part list. |
| `21` `IsoCarBatteryCharger` | `0` | `B hasBattery ? Item; B activated; f32 chargeRate` | Client applies; server skips client body and can resend authoritative state. |
| `22` `IsoGenerator` | `0` | `f32 fuel; i32 condition; B activated, connected` (`26` B) | Updates surrounding electricity, fridge state, and sound on power change. |
| `26` `Window` | `0` | `B open, destroyed, locked, permaLocked, glassRemoved; i32 health` (`25` B) | Updates open/closed/smashed/removed-glass sprite and recalculates square paths. |
| `27` `Barricade` | `0` | `G; i32 metalHealth, metalBarHealth, plankHealth[4]` | 24 bytes after `G`. Remote clients apply; server resends authoritative values. |
| `29` `LightSwitch` | `activated` | Empty (`16` B) | Toggles switch and updates room lighting. |
| `38` `IsoHutch` | `0` | `B open, openEggHatch; f32 hutchDirt, nestBoxDirt; i8 boxCount; boxCount * (i8 eggCount, Item[eggCount])` | Updates hutch doors, dirt, and nest-box eggs. |
| `40` `ButcherHook` | `0` | `G; B hasAnimal ? f32 currentBlood; B removingBlood ? f32 bloodAtStart; B hasUser ? i16 onlineId` | Three independent presence gates; false `hasAnimal` clears reference. |

**Generic body `G`:** `f32 reserveWaterAmount`, `FluidSync`, `if(hasDurability){Durability}`, `if(IHasHealth){i32 health}`, `if(isSheetRope){f32 sheetRopeHealth}`, `if(canUnplug){B unplugged}`. Only `FluidSync` has an inline presence byte (`B present ? FluidContainer`); sender and receiver must agree on the object's components and sprite traits. A bare generic object is `21` bytes total. Server-side sheet-rope health decreases must lie in `[5.0, 15.0)` with an owned zombie on the same level within distance `1.5`.

- `Durability` (`u16` mask): `0x0001 f32 currentHP` (`1.0`), `0x0002 f32 maxHP` (`1.0`), `0x0004 S material` (`"Default"`).
- `FluidContainer` (`u16` mask): `0x0001 f32 capacity` (`1.0`), `0x0002` fluids (`0x0004` = single inline `FluidInstance`, else `i8 count` + instances), `0x0008 FluidFilter whitelist`, `0x0010 FluidFilter blacklist`, `0x0020` `inputLocked`, `0x0040` `canPlayerEmpty`, `0x0080 S containerName`, `0x0100` `hiddenAmount`, `0x0200 f32 rainCatcher`. See [06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#gameentity-componenttype-and-fluidcontainer) for `FluidInstance` and `FluidFilter` layouts.

### Door Wire Layout and Multi-Part Rules

`IsoDoor` (`classId = 17`) body offsets after `86 00 c5`:

| Offset | Type | Field |
|---:|---|---|
| `16` | `B` | `open` |
| `17` | `B` | `locked` |
| `18` | `B` | `lockedByKey` |
| `19` | `B` | `wasTryingToggleLockedDoor` (transient attempt feedback, not a persistent lock) |
| `20` | `B` | `wasTryingToggleBarricadedDoor` (transient attempt feedback, not destroyed state) |
| `21` | `i32` | `health` |
| `25` | `i16` | `lastPlayerOnlineId` (`-1` = none) |
| `27` | `B` | `hasParts` (`0` for single and double doors; `1` for garage doors) |
| `28` | `i8` | If `hasParts == 1`: `partCount` followed by `partCount` `NetObject` entries |

`NetObject` is `i8 kind`: `0` = null (1 byte), `1` = `i16 objectIndex, i32 x, i32 y, i8 z` (12 bytes total).

- **Single door:** `28` B payload (`31` B framed), `hasParts = 0`.
- **Double door:** `28` B payload (`31` B framed), `hasParts = 0`. Sent on hinge `1` (or `4` if `1` is absent); receiver toggles all four segments together.
- **Garage door:** `29 + 12 * N` B payload (`65` B / `68` B framed for 3 parts; `77` B / `80` B framed for 4 parts), `hasParts = 1`. Wire order: initiating part, successive previous parts, successive next parts.

**Double door geometry (`DoubleDoor` sprite property `1..=4` closed, `5..=8` open):**

| Orientation | Closed Offsets (`1, 2, 3, 4`) | Open Offsets (`1, 2, 3, 4`) | Open Sprite Suffix Deltas |
|---|---|---|---|
| North | `(0,0) (1,0) (2,0) (3,0)` | `(0,0) (0,1) (3,1) (3,0)` | `+5, +3, +4, +4` |
| West | `(0,0) (0,-1) (0,-2) (0,-3)` | `(0,0) (1,0) (1,-3) (0,-3)` | `+4, +4, +5, +3` |

Reverse the suffix deltas when closing. Hinges `1` and `4` stay in place; inner parts `2` and `3` relocate to the open/closed coordinates. Validate all destinations before moving any part. Destroying a hinge destroys its paired inner leaf (`1<->2`, `3<->4`).

**Garage door geometry (`GarageDoor` sprite property `1..=3` closed, `4..=6` open):** previous segment step is `(-1, 0)` north or `(0, +1)` west; next step is `(+1, 0)` north or `(0, -1)` west. Segments toggle in place and swap sprites. Closing checks vehicle intersection across the edge; opening bypasses vehicle obstruction checks.

**Barricade placement:** north edges place the owner-side barricade facing `N` on `(x, y)` and the opposite-side barricade facing `S` on `(x, y - 1)`. West edges place `W` on `(x, y)` and `E` on `(x - 1, y)`.

## 2. `WorldVersion 253` `IsoChunk` Format

Uncompressed body used both in chunk saves and inside zlib-compressed `0x0028 SentChunk` transfers (`8x8` tiles per chunk, absolute tile `(8*wx + lx, 8*wy + ly, z)`).

| Offset | Field | Notes |
|---:|---|---|
| `0` | `B debugSave` | Always `0` in normal streams; reject `1` unless parsing debug markers (`CRPS`, class strings, per-object sizes). |
| `1` | `i32 worldVersion` | `253` for Build `42.23.0`. |
| `5` | `i32 totalLength` | Total uncompressed bytes including this 17-byte header. |
| `9` | `i64 crc32` | Unsigned IEEE CRC-32 of bytes `[17, totalLength)`, zero-extended to `i64`. |
| `17` | `B blendingDoneFull` | Full edge-blending complete flag. |
| `18` | `u8 blendingModified, B blendingDonePartial` | Low 4 bits of `blendingModified`: `N, S, W, E`. If `blendingDonePartial != 0` **and** `(blendingModified & 0x0F) != 0x0F`, append `i8[4]` blending depths (`N, S, W, E`). |
| `20` or `24` | `B attachmentsDoneFull, u8 attachmentsState, i16 partialCount, partialCount * (i32 x, i32 y, i32 z)` | `attachmentsState` uses low 5 bits. |
| variable | `i32 maxLevel, i32 minLevel` | Inclusive vertical bounds (`-32..=31`; note `maxLevel` precedes `minLevel`). |
| variable | `i32 bloodCount, FloorBloodSplat[bloodCount]` | Capped at `1000`. With no depths/partial coords, columns begin at `36 + 9 * bloodCount`. |
| variable | `64` column records | **Outer loop `lx = 0..7`, inner loop `ly = 0..7`.** Each column: `u64 levelMask`, followed by squares in ascending `z` where bit `(z + 32)` is set. |
| variable | Chunk footer | Erosion chunk header, generator refs, vehicle count (`0`), loot hour, spawned room IDs. |

- **`IsoFloorBloodSplat` (9 B):** `u8 localX, u8 localY, u8 localZ` (quantized `floor(v * 255 / 8)` clamped `0..=255`; basement `z` saturates to `0`), `i8 type`, `f32 worldAgeHours`, `i8 index`.
- **Column bitmask:** bit `31` is `z = -1`, bit `32` is `z = 0`. Reject `maxLevel < minLevel` or any bit set outside `[minLevel, maxLevel]`.
- **Footer:**
  1. `ErosionData.Chunk`: `B init`; if `1`, append `i32 eTickStamp, i32 epoch, f32 moisture, f32 minerals, i8 soil` (18 B total, else 1 B).
  2. `i16 generatorCount`, then `generatorCount * Tile` (`x:i32, y:i32, z:i8`) for generators touching this chunk.
  3. `i16 vehicleCount` (`0` in Build `42.23.0`; vehicles persist separately).
  4. `i32 lootRespawnHour`, `i16 spawnedRoomCount`, `i64 roomId[spawnedRoomCount]`. Network client chunk loaders stop reading after step 2, but writers emit steps 3 and 4; strict validators should verify the full footer to EOF.

### Square Erosion

Each square begins with `ErosionData.Square`: `u8 flags` (`0` = no erosion data).

- `0x01`: initialized (`i8 compactNoiseMain, i8 soil, i8 compactMagicNum`).
- `0x02`: `doNothing`.
- Category count selector (mutually exclusive): `0x04` → `1`, `0x08` → `2`, `0x10` → `3`, `0x20` → `4`, `0x40` → following `i8 count` (`> 4`), none → `0`. (`0x80` unused.)

Each category entry starts with `i8 region, i8 category, i8 displaySeason, u8 catFlags` (`0x01` doNothing, `0x02` hasSpawned, `0x04` displayBloom; stage `0x08/0x10/0x20/0x40` → stages `1..4`, `0x80` → extra `i8 stage > 4`, none → `0`), followed by a category tail:

| `(region, category)` | Tail |
|---|---|
| `(0, 0)` NatureTrees, `(0, 1)` NatureBush | `i8 gameObj, i8 maxStage, i16 spawnTime` |
| `(0, 2)` NaturePlants | `i8 gameObj, i16 spawnTime` |
| `(0, 3)` NatureGeneric | `i8 gameObj, i8 maxStage, i16 spawnTime, B notGrass` |
| `(1, 0)` StreetCracks | `i8 gameObj, i8 maxStage, i16 spawnTime, i32 curId, B hasGrass` |
| `(2, 0)` WallVines | `i8 gameObj, i8 maxStage, i16 spawnTime, i32 curId, B hasTop ? (i8 gameObj, i16 spawnTime, i32 curId)` |
| `(2, 1)` WallCracks | `i8 gameObj, i16 spawnTime, i32 curId, f32 alpha, B hasTop ? (i8 gameObj, i16 spawnTime, i32 curId, f32 alpha)` |
| `(3, 0)` Flowerbed | `i8 gameObj` |

### Square Header, Objects, and Visibility

After erosion, each square writes `u8 sqFlags`, its selected payloads, and **one unconditional `u8 visibility` byte** (low 4 bits = seen by local players `0..3`; `0` in multiplayer).

| `sqFlags` Bit | Meaning |
|---|---|
| `0x01` | Objects present (1 object unless modified by `0x02`/`0x04`/`0x08`) |
| `0x02`, `0x04`, `0x08` | Exclusive count modifiers: `0x02` → 2, `0x04` → 3, `0x08` → explicit `i16 count` (`>= 4`) |
| `0x10`, `0x20` | `overlayDone`, `haveRoof` (no payload) |
| `0x40` | Secondary `u8 extFlags` follows the object list |

Each object in the square starts with `u8 membership` (`0x02` special object, `0x04` world inventory object) followed by `B serialize` (`0` = absent, no class ID) and, when `1`, `i8 classId` plus the class payload in §3.

**Secondary square `extFlags` (when `sqFlags & 0x40` is set, before `visibility`):**
- `0x01`: `i16 deadBodyCount` + `DeadBody[deadBodyCount]` (no `membership` byte; each starts with `B serialize, i8 classId(11)`).
- `0x02`: `KahluaTable` (`K` format).
- `0x04`: `burntOut` (flag only).
- `0x08`: `i32 trapX, i32 trapY, i32 trapZ`.
- `0x10`: `haveSheetRope` (flag only).

### Ordinary `IsoObject` Body (`O`)

Most factory classes start with `O`: `i32 spriteId` (`-1` absent), `u8 primaryMask`, selected fields, and optional `u16 extMask` fields:

| `primaryMask` | Payload |
|---|---|
| `0x01` | Attached sprite list (`0x02` = single entry with no count, else `u8 count`). Per sprite: `i32 spriteId, u8 aFlags` (`0x02`: `f32 offX, offY, offZ` + 3 packed RGB bytes; `0x04` flip; `0x08` copyTargetAlpha; `0x10` multiplyObjectAlpha + `f32 alpha`). |
| `0x02` | Single attached sprite modifier (paired with `0x01`). |
| `0x04` | `u8 nameFlags`: name (`0x02` implicit `"Grass"`, `0x04` `i8` WorldDictionary object name ID, `0x08` literal `S`) and sprite name (`0x10` `i32` dictionary ID, `0x20` literal `S`). |
| `0x08` | Custom compact RGB (3 bytes). |
| `0x10`, `0x20` | `doNotSync`, `outlineOnMouseover` (flags only). |
| `0x40` | `u16 extMask` and extended fields below. |

| `extMask` | Payload |
|---|---|
| `0x0001` | `i8 wallSplatCount` (`<= 32`), each `f32 worldAge, i32 spriteId` |
| `0x0002` | `i8 containerCount`, `ItemContainer[containerCount]` (primary then secondaries) |
| `0x0004` | `KahluaTable` (`K` format, `objectModData`) |
| `0x0008` | `specialTooltip` (flag only) |
| `0x0010` | `i32 keyId` (default `-1`) |
| `0x0020` | `usesExternalWaterSource` (flag only) |
| `0x0040` | `sheetRope`, `f32 sheetRopeHealth` |
| `0x0080` | `f32 renderYOffset` |
| `0x0100` | Overlay sprite: `i32` dictionary ID (or `S` literal if `0x0200` set); `0x0400` adds 4 compact RGBA bytes |
| `0x0800` | `movedThumpable` (flag only) |
| `0x1000` | `GameEntity` component block list ([README.md](README.md#shared-gameentity-component-records)) |
| `0x2000` | `S spriteModelName` |
| `0x4000` | `unplugged` (flag only) |

## 3. Factory Index (`0..=41`) and v253 Class Tails

Layouts start immediately after `B serialize(1), i8 classId`. `M` (`IsoMovingObject`) = `f32 offsetX, offsetY, x, y, z; i32 direction (0..7 = N, NW, W, SW, S, SE, E, NE); B hasTable ? KahluaTable`. `P` = `B present ? i32 spriteId`. `Worn` = `i8 count (<= 127), (S location, i16 savedItemIndex)[count]`.

| ID | Factory Class | Layout (After `serialize`, `classId`) |
|---:|---|---|
| 0 | `IsoObject` | `O` |
| 1 | `Player` | `IsoGameCharacter` + `IsoPlayer` ([04-player-state-and-chat.md](04-player-state-and-chat.md#savedplayer-layout-0x0005-and-0x0004)) |
| 2 | `Survivor` | `IsoGameCharacter` |
| 3 | `Zombie` | `IsoGameCharacter; i32(1), i32 timeSinceSeenFlesh, i32 state; Worn` |
| 4 | `Pushable` | `M; i32 spriteId; B hasContainer ? ItemContainer` |
| 5 | `WheelieBin` | `M; B hasContainer ? ItemContainer` |
| 6 | `WorldInventoryItem` | **No `O`**: `f32 xoff, yoff, zoff, offsetX, offsetY; Item; f64 dropTime; u8 mask` (`0x01` ignoreRemoveSandbox, `0x02` `GameEntity`, `0x04` extendedPlacement) |
| 7 | `Jukebox` | `O` |
| 8 | `Curtain` | `O; B open, north; i32 health, barricadeStrength, oppositeSpriteId` (`14` B tail) |
| 9 | `Radio` | `O; B hasDevice ? DeviceData` |
| 10 | `Television` | `O; B hasDevice ? DeviceData` |
| 11 | `DeadBody` | `M; DeadBody` ([06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#death-corpses-and-deadbody-persistence)) |
| 12 | `Barbecue` | `O; B hasPropaneTank; i32 fuelMinutes; B lit; f32 lastUpdateTime; i32 minutesSinceExtinguished; P normalSprite; P noTankSprite` |
| 13 | `ClothingDryer` | `O; B activated` |
| 14 | `ClothingWasher` | `O; B activated, f32 lastUpdate` |
| 15 | `Fireplace` | `O; i32 fuelMinutes; B lit; f32 lastUpdateTime; i32 minutesSinceExtinguished` |
| 16 | `Stove` | `O; B activated; i32 secondsTimer; f32 maxTemperature; B firstTurnOn, broken` (`11` B tail) |
| 17 | `Door` | `O; B open, locked, north; i32 health, maxHealth, closedSprite, openSprite, keyId; B lockedByKey; u8 curtainMask` (`0x01` present, `0x02` open, `0x04` inside; `25` B tail) |
| 18 | `Thumpable` | `O; u64 bitmask` + conditional fields (below) |
| 19 | `IsoTrap` | `O; i32 sensorRange, fireStartingChance, fireStartingEnergy, fireRange, explosionPower, explosionRange, explosionDuration; f32 explosionStartTime; i32 smokeRange, noiseRange, noiseDuration; f32 noiseStartTime, extraDamage; i32 remoteControlId, timerBeforeExplosion; S countDownSound, explosionSound; B hasWeapon ? Item` |
| 20 | `IsoBrokenGlass` | `O` |
| 21 | `IsoCarBatteryCharger` | `O; B hasItem ? Item; B hasBattery ? Item; B activated; f32 lastUpdate, chargeRate` |
| 22 | `IsoGenerator` | `O` (`modData.totalPowerDraw:f64`); `B connected, activated; f32 fuel; i32 condition, lastHour` |
| 23 | `IsoCompost` | `O; f32 compost, lastUpdated; i32 health, maxHealth` |
| 24 | `Mannequin` | `O` (primary container withheld); `i8 dir; B init, female, zombie, skeleton; S scriptName, pose; HumanVisual; B hasContainer ? (i32 containerId, ItemContainer, Worn)` |
| 25 | *(unassigned)* | No factory |
| 26 | `Window` | `O; B open, north; i32 health; B locked, permaLocked, destroyed, glassRemoved; P open, P closed, P smashed, P glassRemoved; i32 maxHealth` (`18..=34` B tail) |
| 27 | `Barricade` | **No `O`**: `i8 dir, i8 count(4), i16 plankHealth[count], i16 metalHealth, i16 metalBarHealth` (`14` B tail) |
| 28 | `Tree` | `O; i8 logYield, i8 damageDiv10` |
| 29 | `LightSwitch` | `O; B lightRoom; i64 roomId; B activated; B canBeModified ? (B useBattery, hasBattery, B hasBulb ? S bulbItem, f32 power, delta, r, g, b); i64 lastMinuteStamp; i32 bulbBurnMinutes` |
| 30 | `ZombieGiblets` | Transient (`Serialize = false`) |
| 31 | `MolotovCocktail` | `M` |
| 32 | `Fire` | `O` (no attached anims); `i32 life, spreadDelay, lifeStageMinus1, lifeStageTimer, lifeStageDuration, energy, numFlameParticles, spreadTimer, age; B permanent; u8 lightRadius; B smoke; i64 calendarMs` |
| 33 | `Vehicle` | `M; VehicleSave253` ([06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#vehiclesave253-and-vehiclepart)) |
| 34 | `CombinationWasherDryer` | `O; i8 mode (0 washer, 1 dryer); Washer; Dryer` |
| 35 | `StackedWasherDryer` | `O; Washer; Dryer` |
| 36 | `Animal` | **No `O`/`M`**: `IsoAnimal` ([06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#animal-protocol-authority-and-persistence)) |
| 37 | `FeedingTrough` | `O; list32(S feedingType, f32 amount); f32 water; B isSlave ? (i32 linkedX, linkedY); B north` |
| 38 | `IsoHutch` | `O; i32 linkedX, linkedY, linkedZ`; master (`!(linkedX > 0 && linkedY > 0)`) adds `S spriteName, B open, eggHatchOpen, i32 savedX, savedY, savedZ, i32 animalBlockBytes, animalBlock, f32 hutchDirt, nestBoxDirt, list8(list8(Item egg), B occupied ? IsoAnimal)` |
| 39 | `IsoAnimalTrack` | `O; S animalType, trackType; i32 x, y; B hasDir ? i32 dir; i64 addedTime; B addedToWorld` |
| 40 | `ButcherHook` | `O` |
| 41 | `IsoWindowFrame` | `O; B north` |

**DoubleDoor and GarageDoor in v253 chunks:** neither has a separate class ID. Map-placed segments serialize independently on their tiles as class `17` (`Door`, `membership = 0x02`), and player-built segments serialize as class `18` (`Thumpable`, `membership = 0x02`). Multi-part groups are reconstructed from sprite properties (`DoubleDoor=1..8`, `GarageDoor=1..6`), class match, orientation, and tile offsets.

**`IsoThumpable` (`classId = 18`) `u64` bitmask (bits `0..=42`, ascending; unannotated bits are flags only):**
- `0..2`: `open`, `locked`, `north`.
- `3..7`: `i32 maxHealth (500)`, `i32 health (maxHealth)`, `i32 closedSpriteId`, `i32 openSpriteId`, `i32 thumpDmg (8)`. (`8` unused.)
- `9..19`: `door`, `doorFrame`, `corner`, `stairs`, `container`, `floor`, `canBarricade`, `canPassThrough`, `dismantable`, `canBePlastered`, `paintable`.
- `20..25`: `f32 crossSpeed (1.0)`, `KahluaTable table`, `KahluaTable modData`, `blockAllTheSquare`, `thumpable`, `hoppable`.
- `26..33`: `i32 lightLife (-1)`, `i32 lightRadius (-1)`, `i32 lightX (0)`, `i32 lightY (0)`, `i16 fuelRegistryId`, `f32 lifeDelta`, `f32 lifeLeft (-1)`, `i32 keyId (-1)`.
- `34..42`: `lockedByKey`, `lockedByPadlock`, `canLockByPadlock`, `i32 lockedByCode`, `S thumpSound`, `f32 lastUpdateHours (-1)`, `haveFuel`, `lightSourceOn`, `KahluaTable buildMaterials`.

## 4. Static Map Formats (`.tiles`, `.lotheader`, `.lotpack`)

All three static map formats use **little-endian `i32`** unless specified. A map cell spans `256 x 256` tiles (`32 x 32` chunks); cell coordinate `(cx, cy) = (floor(wx / 32), floor(wy / 32))`.

### Tile Definitions (`media/tile_definitions/*.tiles`)

1. Header: 4-byte ASCII magic `"tdef"`, `version:i32(1)`, `sheetCount:i32`.
2. Per sheet: LF-terminated `sheetName` and `imageName` (trimmed, no CR), `columns:i32, rows:i32, tilesetNumber:i32 (1-based), tileCount:i32`.
3. Per tile (`ordinal = 0..tileCount-1`): `propCount:i32`, then `propCount` pairs of LF-terminated `key` and `value` lines. Sprite name is `<sheetName>_<ordinal>`.

Numeric sprite ID assignment uses the loader's external `fileNumber`:
- File `1` (`newtiledefinitions.tiles`): `(tilesetNumber - 1) * 1024 + ordinal` (max 1024 sheets x 1024 tiles).
- Other `.tiles` files: `1_048_576 + (fileNumber - 2) * 262_144 + (tilesetNumber - 1) * 512 + ordinal` (max 512 sheets x 512 tiles).
- Vanilla load order: `1` `newtiledefinitions`, `2` `tiledefinitions_erosion`, `4` `tiledefinitions_overlays`, `5` `tiledefinitions_b42chunkcaching`, `-1` `tiledefinitions_noiseworks.patch` (patches existing sprites by name), `6` `jumbo_trees_big`, `8` `jumbo_trees`, plus synthetic placeholder `jumbo_tree_01_0` at `7 * 262_144 + 6144` (`0x001C1800`, replaced by seasonal `IsoTree` sprites during chunk synthesis).

### Cell Header (`<cx>_<cy>.lotheader`)

1. Optional 4-byte magic `"LOTH"` followed by `version:i32` (`0` or `1`; v0 may omit magic).
2. `tileNameCount:i32`, then `tileNameCount` LF-terminated tile names (trimmed). Version `0` reads one extra reserved byte.
3. `width:i32(8), height:i32(8)`. Version `1`: inclusive `minLevel:i32, maxLevel:i32`; version `0`: `levelCount:i32` (`min = 0, max = levelCount - 1`).
4. `roomCount:i32`. Per room: `name` line, `z:i32`, `rectCount:i32` + `(localX, localY, w, h):i32[4]`, `metaObjCount:i32` + `(type, x, y):i32[3]`. Room ID packs `((cellY << 16) | cellX)` in the high 32 bits and accumulated room index in the low 32 bits.
5. `buildingCount:i32`. Per building: `roomCount:i32`, then `roomCount` indices into this header's room list.
6. `1024` bytes of `zombieIntensity`, indexed `localChunkX * 32 + localChunkY`.

### Chunk Pack (`world_<cx>_<cy>.lotpack`)

Version `1` header: 4-byte magic `"LOTP"`, `version:i32(1)`, `chunkCount:i32(1024)`, followed by `1024` 8-byte little-endian offset entries at `12 + (localChunkX * 32 + localChunkY) * 8` (version `0` omits magic/chunkCount and starts offsets at byte `4`).

Chunk RLE stream expands in **`z` outer (`minLevel..=maxLevel` clipped to `-32..=31`), `localX` middle (`0..7`), `localY` inner (`0..7`)** order:
- `count == -1`: read `skip:i32` (`> 0`); skip `skip` empty squares including the current slot.
- `count == 0` or `1`: advance one empty square.
- `count > 1`: read one `i32` room/metadata word, then `count - 1` `i32` indices into the cell header's tile-name table in stack order.

### Tile Stack to Ordered `IsoObject` Rules

Square object ordering matches `0x00C5` `objectIndex` resolution:
- Opaque diamond floors replace a prior diamond floor. Countertops, wall/floor overlays, and cut-wall window frames attach to their parent object's attached sprite list.
- Wall objects inserted at the end move before matching doors on the same square so walls precede doors.
- `doorN`/`doorW` instantiate `Door` (`17`) with relative open-sprite offsets `+2` (single), `+4` (double), `+8` (garage).
- Lowercase `windowN`/`windowW` instantiate `Window` (`26`); uppercase `WindowN`/`WindowW` instantiate `IsoWindowFrame` (`41`).
- Appliance container properties dispatch `Barbecue` (`12`), `Fireplace` (`15`), `ClothingDryer` (`13`), `ClothingWasher` (`14`), `Stove` (`16`), `CombinationWasherDryer` (`34`), `Radio` (`9`), `Television` (`10`), and `LightSwitch` (`29`). Ordinary containers default to capacity `50` (`Freezer` defaults to `15`).
- Natural trees require a blend floor and instantiate `Tree` (`28`) with size `1..=8` (default `4`), log yield `[1, 1, 2, 3, 4, 5, 6, 8]`, and damage `max(40, 80 * (yield - 1))`.
- Squares below any `solidfloor` or `BlockRain` tile through `minLevel` receive the `haveRoof` (`0x20`) bit in `sqFlags`.
