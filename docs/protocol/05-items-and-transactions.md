# 05. Items, Inventory, Transactions, and Loot

Build `42.23.0` (`WorldVersion 253`). Multi-byte fields are big-endian with no alignment padding. Offsets start after `86 <id:u16_be>`.

Primitive shorthand (see [README.md](README.md)): `b` = `i8`, `u8` = unsigned byte, `bool` = 1-byte `0`/`1`, `s` = `i16`, `i` = `i32`, `l` = `i64`, `f` = `f32`, `d` = `f64`, `str` = `StringUTF` (`s len, utf8[len]`), `list8/16/32(T)` = signed count + `T[count]`, `presence(T)` = `bool` + `T` when true, `R` = `i16` `WorldDictionary` item registry ID, `P` = `ConnectionPlayer` (`s`: C→S local slot `0..=3`, S→C `onlineId`), `Q` = `Tile` (`i x, i y, b z`, 9 B), `C` = `ContainerID`.

## 1. `ContainerID` Tags (`0x00..=0x09`)

`ContainerID` begins with `u8 tag` (`0x00..=0x09`). Byte totals include the tag byte:

| Tag | Name | Fields after Tag | Wire Bytes | Target Lookup |
|---:|---|---|---:|---|
| `0x00` | `Undefined` | None | `1` | Null endpoint (e.g., moveable scrap) |
| `0x01` | `DeadBody` | `Q, s staticMovingIndex` | `12` | `square.staticMovingObjects[index]` corpse inventory |
| `0x02` | `WorldObject` | `Q, i worldItemId` | `14` | Matches item ID in `square.worldObjects` (bag contents or single-item ground view) |
| `0x03` | `IsoObject` | `Q, s objectIndex` | `12` | `square.objects[index]` (moveable endpoint; `-1` placement sentinel) |
| `0x04` | `ObjectContainer` | `Q, s objectIndex, s containerIndex` | `14` | `square.objects[objectIndex].getContainerByIndex(containerIndex)` (primary `0`, secondaries `1..N`) |
| `0x05` | `ObjectInVehicle` | `Q, s vehicleId, s partIndex, i worldItemId` | `18` | Direct `InventoryContainer` item inside a vehicle part container |
| `0x06` | `Vehicle` | `Q, s vehicleId, s partIndex` | `14` | Indexed vehicle part container |
| `0x07` | `PlayerInventory` | `P` | `3` | Player root inventory |
| `0x08` | `InventoryContainer` | `P, i worldItemId` | `7` | Recursive `InventoryContainer` bag inside player inventory |
| `0x09` | `Floor` | `Q, list8((i x, i y))` | `11 + 8*n` | Temporary floor view; `n == 0` uses `Q`, `n > 0` (`1..=127`) visits listed squares at `Q.z` |

Validate square reach, subscription, bounds, non-duplicate `0x09` coordinates (`0..=127`), and ownership at both request and commit time.

## 2. `WorldDictionary` Persistence Contract

Item scripts in Build `42.23.0` define `5,093` distinct `Base.*` item names across 15 active `ItemType` values (plus legacy `KeyRing`).

### Fresh ID Assignment vs Persistent Mapping

On a new world without a saved `WorldDictionary`, the reference server inserts loaded script items into a Java `HashMap` (`capacity = 8192` for `5,093` items, bucket index `(h ^ (h >>> 16)) & 8191` where `h = String.hashCode(fullType)`) and iterates buckets `0..8191` assigning sequential `i16` IDs from `0` (`Base.Axe = 4360`, `Base.Bandage = 2689`).

Clients unconditionally adopt the server's `WorldDictionary` transmitted in `0x002B` ID `0` (`ConnectionDetails`, [02-login-and-sessions.md](02-login-and-sessions.md#worlddictionary-wire-format)). Any deterministic server-side numbering works within a single session provided `0x002B/0` and all item records share the same map.

### Restarts and Mod Updates

Across restarts and mod/content updates, servers must preserve `full_type <-> i16` stability:

1. Persist the complete dictionary table (`nextInfoId`, `registryId`, `module`, `name`, `modId`, `flags` = `modded`, `existsAsVanilla`, `obsolete`, `removed`, `overrides`) in world storage.
2. Keep every previously assigned `registryId` permanently. Append newly added non-obsolete items at `nextInfoId++` (shared with entity registrations, hard limit `< 32767`). Never re-sort or renumber existing IDs.
3. Mark uninstalled or missing items with `removed` (`0x08`) while keeping their `registryId` reserved so old containers, weapon attachments, and `extraItems` ingredient lists skip removed entries without colliding with new items.
4. Keep runtime item instance IDs (`i32`) completely independent of `registryId` (`i16`).

## 3. `InventoryItem` Framing and `CompressIdenticalItems`

| Context | Wire Layout |
|---|---|
| Raw item (`InventoryItem.save`) | `R (i16), b reserved(-1), i instanceId, u8 H, <H fields>, <subclass tail>` (minimum `8` B) |
| Sized item (`saveWithSize`) | `i byteLength` (excluding itself), `rawItem[byteLength]` |
| `PlayerItem` | `presence(rawItem)` (no outer byte length) |
| `CompressIdenticalItems` | `list16(group)`, where `group = i multiplicity (>= 1), sizedItem, i extraInstanceId[multiplicity - 1]` |
| `ItemContainer.save` | `str containerType, bool explored, CompressIdenticalItems, bool hasBeenLooted, i capacity` |

Each copy inside a `CompressIdenticalItems` group is a distinct item instance with its own `instanceId` (not a uses counter). Non-empty containers cannot merge into a multi-copy group. Readers must enforce `multiplicity >= 1`, `extraIds` fitting remaining bytes, and a cumulative decoded size budget (reference cap: `64 MiB` per call).

### Base Masks (`H` and `E`) at `WorldVersion 253`

`u8 H` is always present (defaults shown in parentheses are omitted when equal):

| `H` Bit | Field |
|---|---|
| `0x01` | `i currentUses` (default `1`) |
| `0x02` | `customColor` flag only |
| `0x04` | `b condition` (signed `i8`, `-128..=127`; omitted when equal to `conditionMax`) |
| `0x08` | `ItemVisual` (omitted when null/default; if emitted for `AllowRandomTint` clothing/bags, set `ItemVisual` mask `0x01` with valid `rgb8` tint to prevent null-tint dereference on clients) |
| `0x10` | `4` packed unit bytes (`RGBA` custom color, non-white) |
| `0x20` | `f itemCapacity` (`-1.0`) |
| `0x40` | `i E` extended mask and selected fields below (only when `E != 0`) |

Extended mask `i32 E` (ascending bit order):

| `E` Bit | Field |
|---|---|
| `0x00000001` | `KahluaTable` (`K` format, nonempty `modData`) |
| `0x00000002` | `activated` flag only |
| `0x00000004` | `s haveBeenRepaired` (`0`) |
| `0x00000008` | `str name` (when different from `originalName`) |
| `0x00000010` | `list32(u8) byteData` |
| `0x00000020` | `list32(R) extraItems` (nonempty ingredient registry IDs) |
| `0x00000040` | `customName` flag only |
| `0x00000080` | `f actualWeight` (custom weight) |
| `0x00000100` | `i keyId` (`-1`) |
| `0x00000400` | `i remoteControlId, i remoteRange` (`-1, 0`) |
| `0x00000800` | `3` packed unit RGB bytes (`colorRed/Green/Blue` when any `!= 1.0`) |
| `0x00001000` | `str worker` |
| `0x00002000` | `f wetCooldown` (`-1.0`) |
| `0x00004000` | `favorite` flag only |
| `0x00008000` | `str stashMap` |
| `0x00010000` | `infected` flag only |
| `0x00020000` | `i currentAmmoCount` (`0`) |
| `0x00040000` | `i attachedSlot` (`-1`) |
| `0x00080000` | `str attachedSlotType` |
| `0x00100000` | `str attachedToModel` |
| `0x00200000` | `i maxCapacity` (`-1`) |
| `0x00400000` | `s recordedMediaIndex` |
| `0x00800000` | Legacy flag only (0 bytes at v253) |
| `0x01000000` | `f worldScale` (`1.0`) |
| `0x02000000` | `initialised` flag only |
| `0x04000000` | `GameEntity` component block list ([README.md](README.md#shared-gameentity-component-records)); when clear, script-initialized components are preserved, whereas when set, any component omitted from the list is removed |
| `0x08000000` | `AnimalTracks` (`str animalType, str trackType, i x, i y, presence(i dir), l addedTime, bool addedToWorld`) |
| `0x10000000` | `str customTextureName` |
| `0x20000000` | `i modelIndex` (`>= 0`) |
| `0x40000000` | `f worldXRotation, f worldYRotation, f worldZRotation` (`0, 0, -1`) |

Bits `0x00000200` and `0x80000000` are unused.

- **`ItemVisual`:** `u8 mask, str fullType, str alternateModelName, str clothingItemName`, optional `0x01 rgb8 tint`, `0x02 b baseTexture`, `0x04 b textureChoice`, `0x08 f hue`, `0x10 str decal`, followed by six `list8(u8)` arrays (`blood, dirt, holes, basicPatches, denimPatches, leatherPatches`, max `18` `BloodBodyPartType` entries).
- **`Attributes` component (`ComponentType = 1`):** `b mode`: `0` empty; `1` `list8(l bitset)` + values for set bits; `8` or `16` `list16(id:b|s, value)` with types resolved by attribute ID.
- **`FluidContainer` (`2`) and `Durability` (`21`):** see [06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#gameentity-componenttype-and-fluidcontainer).

## 4. Subclass Tails (All 16 Item Types)

Appended immediately after the base `InventoryItem` fields:

| `ItemType` | Vanilla Count | Runtime Class | Tail Summary |
|---|---:|---|---|
| `normal` | 1,099 | `ComboItem` | Empty (`0` B) |
| `drainable` | 150 | `DrainableComboItem` | Empty (`0` B; integer uses live in base `H 0x01`; default `UseDelta = 0.03125`, `maxUses = floor(1.0 / useDelta)`) |
| `weaponpart` | 11 | `WeaponPart` | Empty (`0` B; implements `Drainable` for battery parts via `H 0x01`) |
| `keyring` | 0 | `KeyRing` | Empty (`0` B; vanilla key-ring scripts declare `ItemType = container`) |
| `food` | 722 | `Food` | `f age, f lastAged, u8 F`, optional `F` fields and `i32 G` extension |
| `weapon` | 409 | `HandWeapon` | `i32 W` + weapon fields |
| `clothing` | 1,395 | `Clothing` | `u8 mask` + clothing fields and patches |
| `alarmclock` | 2 | `AlarmClock` | 17-byte alarm record |
| `alarmclockclothing` | 16 | `AlarmClockClothing` | Full `Clothing` tail + 17-byte `AlarmClock` record |
| `container` | 308 | `InventoryContainer` | `i containerId, i weightReduction, ItemContainer.save` |
| `key` | 6 | `Key` | `i keyId, b numberOfKey` (`5` B) |
| `literature` | 562 | `Literature` | `s mask` + page/recipe/custom-page fields |
| `moveable` | 393 | `Moveable` | `str worldSprite, bool isLight`, optional light fields |
| `radio` | 17 | `Radio` | Full `Moveable` tail + `presence(DeviceData)` |
| `map` | 15 | `MapItem` | `str mapId, s symbolsVersion(2), u8 fontCount, str[fontCount], list32(Symbol)` |
| `animal` | 1 | `AnimalInventoryItem` | Full `IsoAnimal.save(serialize=false)` (`>= 259` B) |

### `Food` Tail

Always `f age, f lastAged, u8 F` (`lastAged = -1.0` resets to current world age hours on server load).

`u8 F`: `0x01` `4 * f` (`calories, proteins, lipids, carbohydrates`), `0x02` `f hungChange`, `0x04` `f baseHunger`, `0x08` `f unhappyChange`, `0x10` `f boredomChange`, `0x20` `f thirstChange`, `0x40` `i32 G` + extension below. (`0x80` unused.)

`i32 G`: `0x00000001 f heat (1.0)`, `0x00000002 i lastCookMinute`, `0x00000004 f cookingTime`, `0x00000008` cooked, `0x00000010` burnt, `0x00000020` cookable, `0x00000040` dangerousUncooked, `0x00000080 b poisonDetectionLevel (-1)`, `0x00000100 list8(str) spices`, `0x00000200 b poisonPower`, `0x00000400 str chef`, `0x00000800 i offAge (1e9)`, `0x00001000 i offAgeMax (1e9)`, `0x00002000 f painReduction`, `0x00004000 i fluReduction`, `0x00008000 i foodSicknessChange`, `0x00010000` poison, `0x00020000 s useForPoison`, `0x00040000 f freezingTime`, `0x00080000` frozen, `0x00100000 f lastFrozenUpdate`, `0x00200000 f rottenTime`, `0x00400000 f compostTime`, `0x00800000` cookedInMicrowave, `0x01000000 f fatigueChange`, `0x02000000 f endChange`, `0x04000000` (`i milkQty, str milkType`), `0x08000000` fertilized (`i timeToHatch, i fertilizedTime, str animalHatch, str animalHatchBreed, list32(AnimalGene), i motherId`), `0x10000000 f stressChange`.

`AnimalGene = i id, str name, allele1, allele2`; `AnimalAllele = str name, f currentValue, f trueRatioValue, u8 flags (0x01 dominant, 0x02 used), str geneticDisorder`.

### `HandWeapon` Tail

Always `i32 W` (loader resets all 16 fields to defaults before reading `W`, so script stats that differ from loader defaults must be emitted):

- `0x00000001 f maxRange (1.0)`, `0x00000002 f minRangeRanged (0.0)`, `0x00000004 i clipSize (0)`, `0x00000008 f minDamage (0.4)`, `0x00000010 f maxDamage (1.5)`.
- `0x00000020 i recoilDelay (0)`, `0x00000040 i aimingTime (0)`, `0x00000080 i reloadTime (0)`, `0x00000100 i hitChance (0)`, `0x00000200 f minAngle (0.5)`.
- `0x00000400 list8(raw WeaponPart)` (unsized raw `InventoryItem` records including `R`, `-1`, `id`, `H`), `0x00000800 str fireMode`, `0x00001000 f cyclicRateMultiplier`.
- `0x00010000 i explosionTimer (0)`, `0x00020000 f maxAngle (1.0)`, `0x00040000 f bloodLevel (0.0)`.
- `0x00080000` containsClip, `0x00100000` roundChambered, `0x00200000` jammed (flags only).
- `0x00400000 str weaponSprite`, `0x00800000 f minSightRange (2.0)`, `0x01000000 f maxSightRange (6.0)`, `0x02000000` (read-only legacy `list8(R)` parts).

### `Clothing`, `AlarmClock`, `Key`, `InventoryContainer`, `Literature`

- **`Clothing`:** `u8 mask`: `0x01 str spriteName`, `0x02 f dirtyness`, `0x04 f bloodLevel`, `0x08 f wetness`, `0x10 f lastWetnessUpdate`, `0x20 list8(Patch)`. Each `Patch` is 8 bytes: `b bodyPartIndex, b tailorLvl, b fabricType (1 cotton, 2 denim, 3 leather), b scratchDefense, b biteDefense, bool hasHole, s conditionGain`.
- **`AlarmClock` (17 B):** `i alarmHour, i alarmMinutes, bool alarmSet, f ringSince, i forceDontRing`. (`AlarmClockClothing` appends these 17 bytes after the full `Clothing` tail.)
- **`Key` (5 B):** `i keyId, b numberOfKey`.
- **`InventoryContainer`:** `i internalContainerId, i weightReduction, ItemContainer.save`.
- **`Literature`:** `s mask`: `0x0001` `numberOfPages` (width `b` if `< 127`, `s` with `0x0002` for `127..=32766`, `i` with `0x0004` for `>= 32767`), `0x0008` `alreadyReadPages` (same width, `b` if `0x0001` unset), `0x0010` `canBeWrite` (flag only; loader resets to `false` if omitted), `0x0020 list32(str) customPages`, `0x0040 str lockedBy`, `0x0080 list16(str) learnedRecipes`.

### `Moveable`, `Radio`, `MapItem`, `AnimalInventoryItem`

- **`Moveable`:** `str worldSprite, bool isLight`; if `isLight == 1`, append `bool lightUseBattery, bool lightHasBattery, presence(str lightBulbItem), f lightPower, f lightDelta, f lightR, f lightG, f lightB`.
- **`Radio`:** full `Moveable` tail, then `presence(DeviceData)` (setting `0` preserves script defaults). `DeviceData` = `str deviceName, bool twoWay, i transmitRange, i micRange, bool micMuted, f baseVolumeRange, f deviceVolume, bool portable, bool television, bool highTier, bool turnedOn, i channel, i minChannelRange, i maxChannelRange, bool batteryPowered, bool hasBattery, f powerDelta, f useDelta, i headphoneType, presence(i maxPresets, list32(str name, i freq)), s mediaIndex, b mediaType (-1 none, 0 CD, 1 VHS), presence(str mediaItem), bool noTransmit`.
- **`MapItem`:** `str mapId, s symbolsVersion(2), u8 fontCount, str layerId[fontCount], list32(Symbol)`. Each `Symbol`: `b kind (0 Text, 1 Texture), f x, y, anchorX, anchorY, scale, f rotation, u8 rgba[4], bool collide, u8 flags (0x01 matchPerspective, 0x02 applyZoom, 0x04 f minZoom, 0x08 f maxZoom)`, tail: Text `str text, bool translated, u8 fontIndex`; Texture `str symbolId`.
- **`AnimalInventoryItem`:** embeds `IsoAnimal.save(serialize=false)` directly with no class prefix (`>= 259` B; see [06-zombies-combat-vehicles.md](06-zombies-combat-vehicles.md#animal-protocol-authority-and-persistence)). Requires matching animal breed/species definitions to know whether optional `f woolQty` and `i eggsToday` appear.

## 5. `0x0078 ItemTransaction`

P/R/C `1/3/1`, bidirectional:

```text
b transactionId | b state (0 Reject, 1 Request, 2 Accept, 3 Done)
```

`state == 0` (`Reject`) terminates immediately (2-byte payload, 5 bytes framed). States `1`, `2`, and `3` append:

```text
P | list32(i itemId, C source, C destination) | u8 flags
  [0x01: str extra]
  [0x02: b direction (0..=7 = N..NE)]
  [0x04: l durationMs (server Accept and Done)]
  [0x08: f xoff, f yoff, f zoff]
```

- **Sentinel `itemId == -1`:** with `source = 0x02 WorldObject`, picks up the entire ground world object (including whole bags); with `source = 0x01 DeadBody`, picks up the corpse itself into both hands.
- **Moveables (`0x03 IsoObject`):** `0x03 -> 0x00` scraps, `0x03 -> other` picks up, `0x03 -> same 0x03` rotates, `other -> 0x03` places (requires `direction`).
- **Clothing variants:** same-root player transfer with nonempty `extra` replaces the item with the requested variant (new instance ID).
- **Transfer timing:** `durationMs = trunc(maxEntryUnits * 20)`. Base units: `50` involving player root inventory, `120` container-to-container; scaled by `min(actualWeight, 3.0)` (and `max(0.4, capWeight / maxWeight)` for root-to-own-bag); multiplied by `0.1` dropping from player root to floor or `0.2` from outside to floor; `0.5x` Dextrous, `2.0x` All Thumbs. Client timeout cleanup runs at `durationMs + 10,000 ms` (or `20,000 ms` if nonpositive).
- **Anti-duplication requirements:** key pending transactions by `(sessionGeneration, transactionId)`, reserve every involved item ID and bag ancestry atomically, reject overlapping or duplicate entries, revalidate container access, reach (`<= 5` tiles for vehicles, `<= 1.1` for floor pickups), and capacity at commit, then emit ordered removals (`0x007E` / `0x0084`), additions (`0x007D` / `0x0081`), and `0x0078 Done`.

## 6. Inventory Replication Packets (`0x007D..=0x0096`, `0x00E0..=0x00E2`)

| Hex | Name | Dir | P/R/C | Payload and Semantics |
|---|---|---|---|---|
| `0x007D` | `AddInventoryItemToContainer` | S→C | `1/3/1` | `C, CompressIdenticalItems`. Appends items, marks container explored, refreshes queued action references. |
| `0x007E` | `RemoveInventoryItemFromContainer` | Both (`EditItem` C→S) | `1/3/1` | `C, list16(i itemId)`. Removes direct members; server returns `0x0087` for missing IDs. |
| `0x007F` | `ReplaceInventoryItemInContainer` | S→C | `1/3/1` | `C, i oldItemId, PlayerItem`. Replaces `oldItemId` with the new item. |
| `0x0080` | `SyncItemDelete` | S→C | `1/3/1` | Identical layout and client handler to `0x007E`. |
| `0x0081` | `AddItemToMap` | S→C | `1/3/1` | `IsoObject.save` (for ground items: `bool(1), b(6), f xoff, yoff, zoff, offsetX, offsetY, sizedItem, d dropTime, u8 mask`), followed by `i x, i y, i z, i objectIndex, bool special, bool world`. |
| `0x0084` | `RemoveItemFromSquare` | S→C | `1/3/1` | `Q, s objectIndex`. Removes object from `square.objects` and clears world-item link. |
| `0x0086` | `RequestItemsForContainer` | C→S | `1/2/0` | `P, C`. On an unexplored container, seeds loot once, marks explored, and broadcasts `0x007D` to relevant peers. |
| `0x0087` | `RemoveContestedItemsFromInventory` | S→C | `1/2/0` | `list16(i itemId)`. Recursively removes contested IDs from local players. |
| `0x0088` | `ItemStats` | Both | `1/3/0` | `C, i itemId, i condition, i uses, f usedDelta, presence(FluidContainer), f heat, bool isFood, [FoodStats], presence(f wetCooldown)`. |
| `0x008F` | `SyncItemActivated` | Both | `1/3/1` | `P, i itemId, bool activated, i uses`. |
| `0x0092` | `ReceiveContainerModData` | Both | `1/2/0` | `C, K modData` (parent object modData). |
| `0x0095` | `SyncItemFields` | Both | `1/2/1` | `P, C, i itemId, condition, headCondition, remoteControlId, uses, currentAmmoCount, haveBeenRepaired, bool taintedWater, f wetness, dirtyness, bloodLevel, bool isCustomColor, i ABGR, f hungChange, actualWeight, weight, i alreadyReadPages, presence(str customName), list8(str page), i attachedSlot, str attachedSlotType, str attachedToModel, presence(FluidContainer), [f sharpness if hasSharpness], presence(K modData), bool favorite, presence(18 * partVisual), list8((b part, b tailor, b fabric, bool hole)), presence(MapItem)`. |
| `0x0096` | `SyncItemModData` | S→C | `2/2/1` | `C, i itemId, K modData`. |
| `0x00E0` | `InventoryRequestItem` | C→S (`InspectPlayerInventory`) | `1/2/0` | `OP target, P caller, bool byName, (str name \| i itemId)`. |
| `0x00E1` | `InventoryRemoveItem` | C→S (`InspectPlayerInventory`) | `1/2/0` | `OP target, i itemId`. |
| `0x00E2` | `InventoryUpdateItem` | C→S (`InspectPlayerInventory`) | `1/2/0` | `OP target, sizedItem`. Replaces matching ID and broadcasts `0x007F`. |

**`0x0088` `FoodStats` (when `isFood == 1`):** `i32 mask`, conditional fields below, then unconditional `str displayName, f actualWeightUnmodded`:
- `0x00000001..0x00000008`: `frozen, tainted, cooked, burnt` (flags only).
- `0x00000010..0x00000080`: `f cookingTime, f minutesToCook, f minutesToBurn, f hungChange`.
- `0x00000100`: `4 * f` (`calories, proteins, lipids, carbohydrates`).
- `0x00000200..0x00008000`: `f thirstChange, i fluReduction, f painReduction, f endChange, i foodSicknessChange, f stressChange, f fatigueChange`.
- `0x00010000..0x00080000`: `f unhappyChange, f boredomChange, b poisonPower, b poisonDetectionLevel (-1)`.
- `0x00100000..0x02000000`: `alcoholic` (flag), `f baseHunger`, `list8(str) extraItems`, `list8(str) spices`, `customName` (flag), `fertilized` + `i fertilizedTime`.
