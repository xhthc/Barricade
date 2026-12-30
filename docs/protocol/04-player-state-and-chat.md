# 04. Player State, Chat, and Shared Data

Build `42.23.0` (`WorldVersion 253`). Multi-byte values are big-endian without padding. Offsets start at payload byte `0` after `86 <id:u16_be>` unless noted.

Primitive shorthand in this document (see [README.md](README.md) for full rules): `b` = `i8`, `u` = `u8`, `?` = 1-byte bool, `s` = `i16`, `i` = `i32`, `l` = `i64`, `f` = `f32`, `d` = `f64`, `T` = `StringUTF`, `n[X]` = signed count of type `n` followed by `X` records, `?{X}` = presence byte + `X`, `CP` = `ConnectionPlayer` (`s`: C→S local slot `0..=3`, S→C `onlineId`), `OP` = `OnlinePlayer` (`s`: `onlineId` both directions), `Char` = `s onlineId, u kind` (`0` unknown, `1` player, `2` zombie, `3` animal), `XYZ` = `f x, y, z`, `RGB`/`RGBA` = 3/4 `f`, `rgb8` = 3 `u`.

## 1. Character Creation, Persistence, and World Entry

| Hex | Name | Dir | Payload |
|---|---|---|---|
| `0x0004` | `LoadPlayerProfile` | C→S | `b slot` (`0..=4`) |
| `0x0004` | `LoadPlayerProfile` | S→C | `? exists, b slot, if(exists){XYZ, i worldVersion, ? dead, T splitUsername, i[byte] savedPlayer}` |
| `0x0005` | `CreatePlayer` | C→S | `b slot, T spawnRegion, Desc, CreationWorn, Human, s[T traitResource]` |
| `0x0005` | `CreatePlayer` | S→C | `b slot, SavedPlayer` (v253; no blob length, magic, or version word) |
| `0x0006` | `PlayerConnect` | C→S | `b slot, b chunkGridWidth` |
| `0x0007` | `ConnectedPlayer` | S→C | Local owner or remote observer layout (below) |
| `0x000F` | `PlayerDataRequest` | C→S | `s onlineId` (server replies remote `0x0007`, state sync, `0x00AA`) |

There is no `SavePlayer` game packet; dedicated servers persist characters periodically (every `180,000 ms`) and on disconnect directly from authoritative server state.

### Shared Appearance and Inventory Structures

| Record | Wire Layout |
|---|---|
| `Desc` (`SurvivorDesc`) | `i descriptorId, T forename, T surname, T torso, i female(0/1), T professionResource, i hasExtra, if(hasExtra==1){i[T extra]}, i[T perkId, i boost], T voicePrefix, f voicePitch, i voiceType` |
| `CreationWorn` | `s[T bodyLocation, T itemType, T textureName, RGBA color, i baseTexture, i textureChoice, RGBA tint]` |
| `Human` (`HumanVisual`) | `u mask`, optional `0x04 hair rgb8`, `0x02 beard rgb8`, `0x08 skin rgb8`; unconditional `b bodyHair, b skinTexture, b zombieRotStage`; optional `0x40 T skinTextureName`, `0x10 T beardModel`, `0x20 T hairModel`; `b[u] blood, b[u] dirt, b[u] holes, b[IV] bodyVisuals, T nonAttachedHair, u naturalMask`, optional `0x04 naturalHair rgb8`, `0x02 naturalBeard rgb8` |
| `IV` (`ItemVisual`) | `u mask, T fullType, T alternateModelName, T clothingItemName`, optional `0x01 tint rgb8`, `0x02 b baseTexture`, `0x04 b textureChoice`, `0x08 f hue`, `0x10 T decal`; six `b[u]` arrays: `blood, dirt, holes, basicPatches, denimPatches, leatherPatches` |
| `Item` | `i byteLength` (excluding itself), then `s registryId, b -1, i itemId, ...` ([05-items-and-transactions.md](05-items-and-transactions.md)) |
| `Inventory` | `T containerType, ? explored, s[i copies, Item, (copies - 1) * i duplicateItemId], ? looted, i capacity` |
| `Cheats` | `i[u CheatTypeOrdinal]` |
| `Role` | `T name, T description, RGBA, i position, b[u CapabilityOrdinal], ? readOnly` |

### `SavedPlayer` Layout (`0x0005` and `0x0004`)

Concatenate in order (starts at byte `0` of the `0x0004` blob or byte `1` of `0x0005` S→C after `b slot`):

| Section | Fields |
|---|---|
| Object prefix | `? serialize(1), b classId(1), f offsetX, f offsetY, XYZ, i forwardDirection (0..7), ?{K objectModData}` |
| Character core | `?{Desc}, Human, Inventory, ? asleep, f forceWakeUpTime` |
| Living state | `Stats (96 B), BodyDamage, XP, i primaryInvIndex (-1), i secondaryInvIndex (-1)` |
| Effects | `? onFire, f depressEffect, depressFirstTakeTime, betaEffect, betaDelta, painEffect, painDelta, sleepingTabletEffect, sleepingTabletDelta` |
| Progress | `i[T bookFullType, i pages], f reduceInfectionPower, i[T knownRecipe], i lastHourSleeped, f timeSinceLastSmoke, f beardGrowTiming, f hairGrowTiming` |
| Status flags | `15 * ?`: `unlimitedCarry, buildCheat, healthCheat, mechanicsCheat, movablesCheat, farmingCheat, fishingCheat, brushTool, fastMove, timedActionInstant, unlimitedEndurance, unlimitedAmmo, knowAllRecipes, sneaking, deathDragDown` |
| History | `i[T literatureTitle, i day], i[T printMediaId], l lastAnimalPet, Cheats` |
| Player fields | `d hoursSurvived, i zombieKills, b[T bodyLocation, s savedItemIndex] (<= 127), s savedPrimary (-1), s savedSecondary (-1), i survivorKills, Nutrition (20 B)` |
| Identity | `? allChatMuted, T tagPrefix, RGB tagColor, T displayName, ? showTag, ? factionPvP, ? autoDrink, Cheats extraInfoFlags` (`i32` count + `u8[]`) |
| Vehicle & Fitness | `?{f vehicleX, f vehicleY, b seat, ? engineRunning}, i[l mechanicsItemId, l value], Fitness` |
| Trailer | `s[s readBookRegistryId], s[T knownMediaLineGUID], b voiceType (1 byte i8), i[i[u16] craftType, i count, d lastCraftTime]` |

- **`XP`:** `i[T traitResource], f totalXP, i level, i lastLevel, i[T perkId, f xp], i[T perkId, i level], i[T perkId, f multiplier, b minLevel, b maxLevel]`.
- **`Fitness`:** `i[T bodyGroup, f pendingStiffness], i[T bodyGroup, i stiffnessTimer], i[T exercise, f regularity], i[T groupToIncrease], i[T exercise, l timer]`. Active muscle strain lives in each `BodyPart.stiffness`, not in `Fitness`.

### `0x0007 ConnectedPlayer`

Read `s first`. If `first == -1` (local owner), read `b slot, s onlineId, GameTime` (without `GMTM` header); otherwise `first` is the remote `onlineId`. Then:
1. `i bareHandsItemId, XYZ, T username`.
2. Remote only: `Desc, Human, s[IV]`.
3. Steam mode only (session-gated, no presence byte): `l steamId`.
4. `? safetyEnabled, ? safetyLast, f safetyCooldown, f safetyToggle, Cheats, Role, Cheats extraInfoFlags`.
5. Remote only: `XP`.
6. `T tagPrefix, RGB tagColor, d hoursSurvived, i zombieKills, T displayName, RGB speakColor, ? showTag, ? factionPvP, ? autoDrink, i[T attachedLocation, T fullType, i itemId], i sneakLevel, i strengthLevel, i fitnessLevel`.

## 2. Stats, `BodyDamage`, and Health Packets

**`Stats` (96 bytes, no count):** 24 consecutive `f32` values in `CharacterStat` order (offset `4 * index`):

| Indices | Stat Names (Wire Order) |
|---|---|
| `0..5` | `anger, boredom, discomfort, endurance, fatigue, fitness` |
| `6..11` | `foodSickness, hunger, idleness, intoxication, morale, nicotineWithdrawal` |
| `12..17` | `pain, panic, poison, sanity, sickness, stress` |
| `18..23` | `temperature, thirst, unhappiness, wetness, zombieFever, zombieInfection` |

Ranges: `0..1` for indices `0, 3, 4, 7, 8, 10, 15, 16, 17, 19`; `-1..1` for `5` (`fitness`); `0..0.51` for `11`; `20..40` for `18` (`temperature`); `0..100` for all others. Fresh defaults are `1.0` at `3, 10, 15`, `37.0` at `18`, and `0.0` elsewhere.

**`Nutrition` (20 bytes):** `f calories, f proteins, f lipids, f carbohydrates, f weight`.

**`BodyDamage`:** `17` consecutive `BodyPart` records (no count/ID), `Main` (38 B), and `?{Thermoregulator}`. `BodyPartType` order `0..=16`: `Hand_L, Hand_R, ForeArm_L, ForeArm_R, UpperArm_L, UpperArm_R, Torso_Upper, Torso_Lower, Head, Neck, Groin, UpperLeg_L, UpperLeg_R, LowerLeg_L, LowerLeg_R, Foot_L, Foot_R`. (Clothing `BloodBodyPartType` adds `Back` at `17`.)

### `BodyPart` Wire Offsets

Let `B = 4` if `bandaged` else `0`, `I = 4` if `infectedWound` else `0`, `S = 4` if `splint` else `0`, `D = B + I`, `E = D + S`. Let `L` and `M` be the UTF-8 byte lengths of `splintItem` and `bandageType` (excluding their 2-byte length prefixes), and `A = E + L + M`. Each v253 part is `93 + A` bytes (fresh uninjured part = `93` B):

| Relative Offset | Type | Field |
|---:|---|---|
| `0..7` | `8 * ?` | `cut, bitten, scratched, bandaged, bleeding, deepWounded, fakeInfected, infected` |
| `8` | `f` | `health` (`0..=100`) |
| `12` | `if(bandaged) f` | `bandageLife` |
| `12 + B` | `?` | `infectedWound` (independent of byte `7`) |
| `13 + B` | `if(infectedWound) f` | `woundInfectionLevel` |
| `13 + D .. 28 + D` | `4 * f` | `cutTime, biteTime, scratchTime, bleedingTime` |
| `29 + D .. 40 + D` | `3 * f` | `alcoholLevel, additionalPain (raw, excluding stiffness), deepWoundTime` |
| `41 + D .. 43 + D` | `3 * ?` | `haveGlass, getBandageXp, stitched` |
| `44 + D` | `f` | `stitchTime` |
| `48 + D .. 49 + D` | `2 * ?` | `getStitchXp, getSplintXp` |
| `50 + D` | `f` | `fractureTime` |
| `54 + D` | `?` | `splint` |
| `55 + D` | `if(splint) f` | `splintFactor` |
| `55 + E` | `?` | `haveBullet` |
| `56 + E` | `f` | `burnTime` |
| `60 + E` | `?` | `needBurnWash` |
| `61 + E` | `f` | `lastTimeBurnWash` |
| `65 + E`, `67 + E + L` | `T, T` | `splintItem, bandageType` (both length prefixes always present) |
| `69 + A`, `73 + A` | `2 * f` | `cutTime` (duplicate; reader overwrites first), `wetness` |
| `77 + A` | `f` | **`stiffness` (Muscle Strain, `0..=100`)** |
| `81 + A .. 92 + A` | `3 * f` | `comfreyFactor, garlicFactor, plantainFactor` |

Muscle strain has no separate moodle enum; `stiffness / 3.5` adds to effective pain (`MoodleType.PAIN` thresholds `> 10 / 20 / 50 / 75`) and scales with sandbox option `MuscleStrainFactor` (`0.0..=10.0`, default `1.0`). Do not bake `stiffness / 3.5` into serialized `additionalPain`.

**`Main` (38 bytes):** `0 f catchACold, 4 ? hasACold, 5 f coldStrength, 9 i timeToSneezeOrCough, 13 ? reduceFakeInfection, 14 f healthFromFoodTimer, 18 f painReduction, 22 f coldReduction, 26 f infectionTime, 30 f infectionMortalityDuration, 34 f coldDamageStage`. (`healthFromFoodTimer > 0` drives the "Well Fed" moodle.)

**`Thermoregulator` (when presence byte is `1`):** 9 `f32` (`setPoint, metabolicRate, metabolicRateReal, metabolicTarget, bodyHeatDelta, coreHeatDelta, thermalDamage, damageCounter, thermalDuration`), `i nodeCount` (`17`), then per node `i bodyPartIndex` + 9 `f32` (`celcius, skinCelcius, heatDelta, primaryDelta, secondaryDelta, insulation, windresist, bodyWetness, clothingWetness`). Fresh `BodyDamage` total = `17 * 93 + 38 + 1 + 40 + 17 * 40 = 2,340` bytes.

### Periodic Health and Delta Packets

| Hex | Name | Dir / Cadence / Channel | Payload |
|---|---|---|---|
| `0x00A7` | `PlayerDamage` | S, `2000 ms`, ch 10 | `CP, i maxWeight, f corpseSicknessRate, BodyDamage` (`2,350` B fresh) |
| `0x00A8` | `PlayerStats` | S, `1000 ms`, ch 12 | `CP, Stats (96 B), Nutrition (20 B), f timeSinceLastSmoke, Main (38 B)` (`160` B) |
| `0x00A9` | `PlayerHealth` | S, `500 ms`, ch 14 | `CP, 17 * f health` (`70` B) |
| `0x00AA` | `PlayerInjuries` | S, `2000 ms` / on join, ch 9 | `CP, f idleSpeed, strafeSpeed, walkInjury, walkSpeed, runSpeed` (`22` B) |
| `0x00AB` | `PlayerEffects` | S, `1000 ms`, ch 13 | `CP, f sleepEffect, sleepDelta, i pillsTaken, f betaEffect, betaDelta, depressEffect, depressDelta, painEffect, painDelta` (`38` B) |
| `0x00AC` | `PlayerXp` | S `1000 ms` / C privileged, ch 11 | `OP, XP` |
| `0x001B` | `SyncPlayerStats` | Both (`CanModifyBodyStats` C) | `OP, i mask` (`-1` → `Nutrition`, else 1 `f32` per set bit `0..=23` in `Stats` order) |
| `0x001C` | `SyncPlayerFields` | S | `CP, u mask`: bit `0` `i[T knownRecipe]`, `1` `i[T traitResource]`, `2` `i[T readBook]`, `3` `Main`, `4` `? reading`, `5` `Fitness`, `6` `i[T craftType, i count, d lastCraftTime]` |
| `0x012A` | `BodyPartSync` | S | `CP, b part, l mask` (ascending set bits `0..=40`; field ID = `bit + 1`, bit `40` = `stiffness`) |
| `0x0018` | `BodyDamageUpdate` | Both, ch 5 | `u op (0 start, 1 stop, 2 update), CP requester, OP subject`; `op == 2` appends delta stream: optional `50` + `(f overallHealth, b painLevel, ? fakeInfected, f zombieInfection)`, zero or more `(64, b part, (u fieldId, value)*, 65)`, terminating `65` |

Shared `0x012A` / `0x0018` decimal field IDs `1..=41`:
- `1..11`: `f health, ? bandaged, ? bitten, ? bleeding, ? bleedingStemmed, ? cauterized, ? scratched, ? stitched, ? deepWounded, ? infected, ? fakeInfected`
- `12..24`: `f bandageLife, f scratchTime, f biteTime, ? alcoholicBandage, f woundInfectionLevel, ? infectedWound, f bleedingTime, f deepWoundTime, ? haveGlass, f stitchTime, f alcoholLevel, f additionalPain, T bandageType`
- `25..38`: `? getBandageXp, ? getStitchXp, ? getSplintXp, f fractureTime, ? splint, f splintFactor, ? haveBullet, f burnTime, ? needBurnWash, f lastTimeBurnWash, T splintItem, f plantainFactor, f comfreyFactor, f garlicFactor`
- `39..41`: `? cut, f cutTime, f stiffness`

## 3. Movement, Visuals, Equipment, and States

### `0x000D PlayerUpdateReliable` and `0x000E PlayerUpdateUnreliable`

Both share the same payload on ordering channel `5` (`0x000D`: P/R `1/3`; `0x000E`: P/R `2/1`). Payload length is **`34 + q + 5*n`** (`q = 8` when `predictionType == 2`, else `0`; `n ∈ 0..=2`):

| Offset | Field |
|---:|---|
| `0` | `CP` |
| `2` | `b predictionType` (`0` stationary, `1` moving, `2` pathfinding, `9` climb up, `10` climb down, `11` ladder up, `12` ladder down) |
| `3, 7, 11` | `XYZ` (climbing modes `9..12` carry fractional `z`; normal modes carry floored `z`) |
| `15, 19, 23` | `f facingRadians, f moveRadians, f speed` |
| `27` | `b distanceEighths` (`remainingSec = distanceEighths / (8 * speed)` when positive) |
| `28` | If `predictionType == 2`: `f pathNextX, f pathNextY` (`q = 8`) |
| `28 + q` | `s flags` (bitmask below) |
| `30 + q` | `b n` (`0..=2`), then `n * (u variableId, f value)` |
| `31 + q + 5n` | `? disconnected` |
| `32 + q + 5n` | `s hitVehicleId` (`-1` none) |

`flags` bits `0..=15`: `0` sneaking, `1` onFire, `2` asleep, `3` running, `4` sprinting, `5` charging, `6` chargingLT, `7` doShove, `8` hasDeferredMovement, `9` onFloor, `10` cheatMode (status only), `11` debugMode (status only), `12` doGrapple, `13` doContinueGrapple, `14` autoDrink, `15` performingAction.

`variableId` ordinals `0..=13`: `IdleSpeed, WalkInjury, WalkSpeed, DeltaX, DeltaY, AttackVariationX, AttackVariationY, targetDist, autoShootVarX, autoShootVarY, recoilVarX, recoilVarY, ShoveAimX, ShoveAimY`.

`0x00DF Teleport` (Both, `TeleportToCoordinates` C→S): `OP, XYZ` (`14` B).

### Visuals, Equipment, and `0x0057 State`

`Patches` = `b[b bloodPart (0..17), b tailorLevel, b fabric (1 cotton, 2 denim, 3 leather), ? hadHole]`. `Vars` = `i[T key, T value]`.

| Hex | Name | Dir | Payload |
|---|---|---|---|
| `0x0010` | `HumanVisual` | Both | `CP, Human` (emitted on dirt/blood/visual sync and hair/beard growth; **not** climb/vault) |
| `0x0011` | `SyncClothing` | Both | `CP, b[i itemId, T fullType, T bodyLocation, i textureChoice, i baseTexture, RGBA tint, Patches]` (full worn set; receiving client removes any currently worn non-bandage item absent from the list) |
| `0x0012` | `SyncVisuals` | Both | `CP, b[18 * (? basic, ? denim, ? leather, ? hole, f dirt, f blood), Patches, ?{f dirtiness, f bloodLevel, i condition}], ?{i primaryWeaponId, f bloodLevel}` |
| `0x0013` | `Equip` | C→S | `CP, i primaryId, i secondaryId` (`-1` empty; equal nonnegative IDs = two-handed) |
| `0x0013` | `Equip` | S→C | `CP, Hand primary, Hand secondary`; `Hand = u status` (`0` empty, `1` `Item, ?{IV}`, `2` same as primary) |
| `0x0014` | `AddXPMultiplier` | S→C | `CP, b perkIndex, f multiplier, i minLevel, i maxLevel` |
| `0x0019` | `GameCharacterAttachedItem` | Both | `Moving, T location`, then C `Container, i itemId` or S `?{Item}` |
| `0x001A` | `VariableSync` | Both | `CP, T key, u type (0 T, 1 ?, 2 f), value` |
| `0x0022` | `ClothingWetness` | S→C | `CP, b[i itemId, f wetness]` |
| `0x0057` | `State` | Both | `XYZ, Char, T stateClassName, ? isSubState, P params, Vars events, i stage (0 Enter, 1 Execute, 2 Exit)` |
| `0x00BB` | `ScoreboardUpdate` | Both | C empty; S `i[T username, T displayName, if(Steam){l steamId}, s ping]` |
| `0x00D5` | `ChangeTextColor` | Both | `CP, RGB` |

**Climb and vault replication:** uses `0x0057 State` with state classes `zombie.ai.states.{ClimbOverFenceState, ClimbOverWallState, ClimbThroughWindowState, ClimbState, ClimbDownState}` paired with `0x000D` prediction types `9..=12`. (Build `42.23.0` unifies sheet ropes and ladders under `ClimbState` and `ClimbDownState`.)

## 4. Live Chat and Radio Text

Chat control and message packets (`0x010D..=0x0116`) use P/R/C `1/2/0`. Servers assign integer `chatId` values on join (vanilla order: general `0`, say `1`, shout `2`, radio `3`, admin `4`, server `5`; dynamic IDs for factions, safehouses, and PMs).

| Hex | Name | Dir | Payload |
|---|---|---|---|
| `0x010D` | `InitPlayerChat` | S→C | `s[s tabId, T titleTranslationId]` (tab `0` main, tab `1` admin) |
| `0x010E` | `PlayerJoinChat` | S→C | `i chatType, s tabId, i chatId, ?{Settings}`, plus `T player1, T player2` when `chatType == 1` (Whisper) |
| `0x010F` | `PlayerLeaveChat` | S→C | `i chatId, i chatType` |
| `0x0110` | `ChatMessageFromPlayer` | C→S | `i chatId, T author, T text, <type tail>` |
| `0x0111` | `ChatMessageToPlayer` | S→C | `i chatId, T author, T text, <type tail>` |
| `0x0112` | `PlayerStartPMChat` | C→S | `T author, T destination` (creates 2-member whisper via `0x010E`, or replies `0x0116`) |
| `0x0113` | `AddChatTab` | S→C | `s tabId` |
| `0x0114` | `RemoveChatTab` | S→C | `s tabId` |
| `0x0115` | `PlayerConnectedToChat` | S→C | Empty (marks chat UI ready) |
| `0x0116` | `PlayerNotFound` | S→C | `T destination` |

`Settings` = `? unique, RGBA fontColor, T font, ? bold, ? allowImages, ? allowChatIcons, ? allowColors, ? allowFonts, ? allowBBCode, ? equalizeLineHeights, ? showAuthor, ? showTimestamp, ? showChatTitle, f range, ?{f zombieAttractionRange}`. When `hasSettings == 0`, clients install the built-in default settings for each `chatType`.

| `chatType` / Stream | Channel | Tail after `(chatId, author, text)` | Default RGB & Range |
|---|---|---|---|
| `0` / `all` | General | `? fromDiscord` | `(255, 165, 0)`, global |
| `1` / `w` | Whisper (PM) | Empty | `(85, 26, 139)`, 2 members |
| `2` / `s` | Say | Empty | `(255, 255, 255)`, XY `< 30` (attraction `15`) |
| `3` / `y` | Shout | Empty | `(255, 51, 51)`, XY `< 60` |
| `4` / `f` | Faction | Empty | `(22, 113, 20)`, members |
| `5` / `sh` | Safehouse | Empty | `(55, 148, 53)`, members |
| `6` / `r` | Radio tab | `i channel, ? overheadSpeech, ? showInChat, ? shouldAttractZombies` | `(0.7, 0.7, 0.7)`, device range |
| `7` / `a` | Admin | Empty | `(255, 255, 255)`, admin members |
| `8` | Server (S→C only) | `? serverAlert, ? serverAuthor` | `(0, 128, 255)`, global |

- **Radio device transmissions** normally use **`0x0124 WaveSignal`** (Both): `i sourceX, i sourceY, i channel, ?{T message}, ?{T guid}, ?{T codes}, RGB, i signalStrength, ? isTV` (minimum 32 B). Channel subscriptions use **`0x0125 PlayerListensChannel`** (C→S): `i channel, ? listenMode, ? isTV`.
- **`0x00B4 WorldSoundPacket`** (Both): `i x, y, z, radius, volume, ? stressHumans, f zombieIgnoreDist, f stressMod, ? sourceIsZombie, ? repeating, ? stressAnimals, ? stressZombies, Char source`.
- **`0x006D MessageForAdmin`** (S→C): `T message, i x, y, z`.
- **`0x0070 WorldMessage`** (`T username, T message`) declares server-only handler mask `1`; stock clients drop inbound S→C `0x0070`. Use `0x0111` type `0` or `8` for visible chat messages.

## 5. Commands, Mod Data, and Kahlua Table Encodings

- **`0x00C6 ClientCommand`** (Both, no subtype byte): C→S `b slot (-1 any, else 0..3), T module, T command, ?{N args}`; S→C `T module, T command, ?{N args}`.
- **`0x00D0 GetModData`** (C→S): empty payload.
- **`0x0091 ReceiveModData`** (Both): `Tile, K squareData`.
- **`0x0092 ReceiveContainerModData`** (Both): `Container, K parentData`.
- **`0x0093 GlobalModData`** (Both): `T tag, ?{K data}` (`0x0094 GlobalModDataRequest` C→S = `T tag`).
- **`0x0096 SyncItemModData`** (S→C): `Container, i itemId, K data`.
- **`0x00C7 ObjectModData`** (Both): `Moving, ?{K data}` (`0` clears data).

### Kahlua Table Encodings

All three table codecs encode `i pairCount` followed by `pairCount * (u keyTag, key, u valTag, val)` with no per-pair byte length (reject nesting depth `>= 256` and enforce total entry budgets):

- **`K` (`KahluaTableImpl`):** keys `0` `T`, `1` `d`; values `0` `T`, `1` `d`, `2` nested `K`, `3` `?`.
- **`N` (`TableNetworkUtils`):** same keys and values `0..3` (value `2` nests **`N`**), plus `4` `Item` (`saveWithSize`), `5` `u IsoDirections (0..7)`, `6` `DeadID` (`s id, u 4`).
- **`P` (`PZNetKahluaTableImpl`, used by `0x0057` and `0x007A`):** keys `0` `i`, `1` `T`, `2` `d`. Value tags:

| `P` Tag | Wire Value |
|---|---|
| `0, 1, 2` | `i`, `T`, `d` |
| `3, 4, 5` | `K`, `P`, `?` |
| `6` | `Container, i itemId` (inventory item reference) |
| `7` | `NetObject` (`u kind`: `0` none; `1` `s objectIndex, Tile`) |
| `8` | `PlayerID` (`s onlineId, b localSlot`) |
| `9` | `Container` ([05-items-and-transactions.md](05-items-and-transactions.md#1-containerid-tags-0x000x09)) |
| `10` | `PlayerID, i bodyPartIndex` |
| `11, 12` | Vehicle part `s vehicleId, T partId`; vehicle `s vehicleId` |
| `13, 14, 15` | `Tile`; `T recipeFullType`; `i bloodBodyPartIndex` |
| `16, 17, 18` | `DeadID (s id, u 4)`; `s animalId`; `T spriteObjectInfoName` |
| `19, 20` | `l entityNetId, T resourceId`; `i nestBoxIndex` |
| `22` | `T evolvedRecipeFullType` (`21` unused/invalid) |
| `23` | Fluid container: `u ownerTag (6 or 7)` + payload of tag `6` or `7` |
| `24, 25` | Vehicle window `s vehicleId, T partId`; `T craftRecipeFullType` |
| `26` | `i[u elementTag, elementPayload]` (homogeneous array) |
| `27` | Null (0 bytes) |
| `28, 29, 30, 31` | `f`, `l`, `s`, `b` |
| `32, 33` | `i IsoDirections`; `T stateClassName` |
| `34` | Window climb: `i startX, startY, endX, endY, b z, i oppX, oppY, u dir, u flags` (bits `0..4`: canClimb, scratch, counter, floor, sheetRope) |
| `35, 36` | `s zombieId`; craft bench `l entityNetId, s componentId(19)` |
| `37, 38, 39` | `i stage (0..2)`; `Vars`; `i ladderDirection (0 UP, 1 DOWN, 2 IDLE)` |
| `40` | `i exposedEnumClassId, i ordinal` (runtime-bound enum registry) |

`Moving` = `u kind, s id` + `Tile` for kinds `1, 6, 7` (`0` none, `1` IsoObject, `2` player, `3` zombie, `4` animal, `5` vehicle, `6` dead body, `7` moving object).

## 6. Factions, Safehouses, Trading, and Roles

`Group = T title, T owner, s[T member]`. `Tag = ?{T tag, i packedABGR}`. `FID = T factionName`. `HID = i safehouseOnlineId` (`(x + y) * (x + y + 1) / 2 + x` in 32-bit signed arithmetic).

- **Factions (`0x00F5..=0x00FE`):** `0x00F5` Invite (`FID, T host, T invited`), `0x00F6` Accept (`+ ? accepted`), `0x00F7` RemoveMember (`FID, T user`), `0x00F8` ChangeOwner (`FID, T user`), `0x00F9` ChangeTag (`FID, Tag`), `0x00FA` ChangeTitle (`FID, T newTitle`), `0x00FB` Disband (`FID`), `0x00FC` Create (`T title, T user`), `0x00FD` Sync (`Group, Tag`), `0x00FE` Stats (`CP, ? showTag, ? factionPvP`).
- **Safehouses (`0x0117..=0x0120`):** `0x0117` Invite (`HID, T invited, T owner`), `0x0118` Accept (`+ ? accepted`), `0x0119` ChangeMember (`HID, T user`), `0x011A` ChangeOwner (`HID, T user`), `0x011B` ChangeRespawn (`HID, T user, ? enabled`), `0x011C` ChangeTitle (`HID, T title`), `0x011D` Release (`HID`), `0x011E` Claim (`CP, T title, XYZ`), `0x011F` SafezoneClaim (`OP, T title, i x, y, w, h`), `0x0120` Sync (`Group, i x, y, w, h, hitPoints, s[T respawnMember]`).
- **Trading (`0x0105..=0x010A`):** all begin `CP sender, OP destination`. `0x0105` RequestTrading, `0x0106` AcceptTrading, `0x0107` RejectTrading (empty tail, R2); `0x0108` TradingUIAddItem (C `i itemId`, S `Item`, R3); `0x0109` TradingUIRemoveItem (`i itemId`, R3); `0x010A` TradingUIUpdateState (`u state`: `0` closed, `1` sealed, `2` unsealed, `3` finalized, R3).

### Admin and Role Packets

`RolesBlock = b[Role]` + 9 default role names (`T`): `Banned, NewUser, User, PriorityUser, Observer, GM, Overseer, Moderator, Admin`. `Action = u operation, T username, T argument`.

| Hex | Name | Dir & Capability | Payload |
|---|---|---|---|
| `0x0071` | `ReceiveCommand` | C (`LoginOnServer` + command rights) | `T slashCommand` (includes leading `/`) |
| `0x00DE` | `Cheats` | Both (per-cheat capability) | `CP, Cheats` |
| `0x00E3` | `ChangePlayerStats` | Both (`CanSeePlayersStats` / `CanModifyPlayerStats...`) | `OP, T displayName, forename, surname, profession, tagPrefix, u flags (bits 0..2 muted, showTag, factionPvP), i tagABGR` |
| `0x00E4` / `0x00E6` | `NetworkUsers` / `RequestNetworkUsers` | S / C (`SeeNetworkUsers`) | S `RolesBlock, i[NetworkUser]`; C empty |
| `0x00E7` | `NetworkUserAction` | C (`ModifyNetworkUsers`) | `Action` (`0..5`: add, delete, reset TOTP, reset pwd, set pwd, set role) |
| `0x00E8` | `BanUnbanUserAction` | C (`BanUnbanUser` / `KickUser`) | `Action` (`0..7`: kick, ban, unban, ban IP, unban IP, unban IP only, ban SteamID, unban SteamID) |
| `0x00E9` / `0x00EA` | `TeleportUserAction` / `TeleportToHimUserAction` | C (`Teleport*`) | `Action` (op `0`) |
| `0x00EB` / `0x00EC` | `Roles` / `RequestRoles` | S / C (`RolesRead`) | S `RolesBlock`; C empty |
| `0x00ED` | `RolesEdit` | C (`RolesWrite`) | `u op`: `0` Add (`T name`), `1` Delete (`T name`), `2` Setup (`T name, desc, RGBA, s[T capName]`), `3` SetDefault (`T defaultId, T name`), `4` Move (`b dir, T name`) |
| `0x00EE..=0x00F1` | `RequestUserLog` / `AddUserlog` / `RemoveUserlog` / `AddWarningPoint` | Both / C (`*Userlog`) | `T username` (S `0x00EE` adds `i[T user, type, text, issuedBy, lastUpdate, i amount], i[T checkName, i points]`); `0x00EF`/`0x00F0` add `T type, T text`; `0x00F1` adds `T reason, i amount` |
| `0x012F` / `0x0130` | `ExtraInfo` / `PlayerRole` | S | `OP, Cheats` / `OP, Role` |

`NetworkUser = T world, username, lastConnection, roleName, u authType (0 pwd, 1 google_auth, 2 two_factor), T steamId, displayName, ? online, u connType (0 off, 1 UDP, 2 Steam), i warnings, suspicions, kicks, ? inWhitelist, T ipBanned, steamIdBanned, s ping`.
