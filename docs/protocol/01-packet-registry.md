# 01. Build 42.23.0 Packet Registry

Independent interoperability registry for Project Zomboid Build `42.23.0` (`WorldVersion 253`). Lists all non-`0x86` RakNet/RakVoice control frames and all `306` connected game opcodes (`0x0000..=0x0131`).

See [README.md](README.md) for endianness and primitive type conventions.

## Wire Envelope and Non-`0x86` Frames

Project Zomboid uses RakNet 4.x UDP (protocol version `6`, default port `16261`, offline magic `00 FF FF 00 FE FE FE FE FD FD FD FD 12 34 56 78`). Offline messages (first byte `< 0x80`) travel directly in UDP datagrams. Connected frames travel inside RakNet data datagrams (`0x80..=0x8F`), with `0xC0` ACK and `0xA0` NACK control datagrams. Reassemble split frames before reading the application message ID byte.

| First Byte | Name | Dir | Layer | Wire Summary |
|---:|---|---|---|---|
| `0x00` | `ID_CONNECTED_PING` | C↔S | Connected RakNet | `00 \| pingTime:i64_be` (9 B); transport keepalive/RTT probe |
| `0x01` / `0x02` | `ID_UNCONNECTED_PING` / `_OPEN` | C→S | Offline UDP | `id \| time:i64_be \| magic[16] \| clientGuid:u64_be` (33 B) |
| `0x03` | `ID_CONNECTED_PONG` | C↔S | Connected RakNet | `03 \| pingTime:i64_be \| pongTime:i64_be` (17 B) |
| `0x04` | `ID_DETECT_LOST_CONNECTIONS` | C↔S | Connected RakNet | 1 B transport liveness probe |
| `0x05` | `ID_OPEN_CONNECTION_REQUEST_1` | C→S | Offline UDP | `05 \| magic[16] \| proto:u8(6) \| zeroPad` (MTU discovery) |
| `0x06` | `ID_OPEN_CONNECTION_REPLY_1` | S→C | Offline UDP | `06 \| magic[16] \| serverGuid:u64_be \| security:B \| mtu:u16_be` (28 B) |
| `0x07` | `ID_OPEN_CONNECTION_REQUEST_2` | C→S | Offline UDP | `07 \| magic[16] \| serverAddr:A \| mtu:u16_be \| clientGuid:u64_be` (34 B IPv4) |
| `0x08` | `ID_OPEN_CONNECTION_REPLY_2` | S→C | Offline UDP | `08 \| magic[16] \| serverGuid:u64_be \| clientAddr:A \| mtu:u16_be \| enc:B` (35 B IPv4) |
| `0x09` | `ID_CONNECTION_REQUEST` | C→S | Connected RakNet | `09 \| clientGuid:u64_be \| reqTime:i64_be \| security:B` (18 B, R2) |
| `0x10` | `ID_CONNECTION_REQUEST_ACCEPTED` | S→C | Connected RakNet | `10 \| clientAddr:A \| sysIdx:u16_be \| internals:A[10] \| reqTime:i64 \| replyTime:i64` (96 B IPv4, R3) |
| `0x13` | `ID_NEW_INCOMING_CONNECTION` | C→S | Connected RakNet | `13 \| serverAddr:A \| internals:A[10] \| reqTime:i64 \| replyTime:i64` (94 B IPv4, R3) |
| `0x14` | `ID_NO_FREE_INCOMING_CONNECTIONS` | S→C | Offline / native | `14 \| magic[16] \| serverGuid:u64_be` (25 B) |
| `0x15` | `ID_DISCONNECTION_NOTIFICATION` | C↔S | Connected RakNet | 1 B graceful disconnect notification (R3) |
| `0x16` | `ID_CONNECTION_LOST` | Internal | Transport event | Local timeout notification; not sent on the wire |
| `0x19` | `ID_INCOMPATIBLE_PROTOCOL_VERSION` | S→C | Offline / native | `19 \| proto:u8 \| magic[16] \| serverGuid:u64_be` (26 B offline) |
| `0x1C` | `ID_UNCONNECTED_PONG` | S→C | Offline UDP | `1c \| time:i64_be \| serverGuid:u64_be \| magic[16] [\| motdLen:u16_be \| motd]` (33 B if empty) |
| `0x2C` | `ZNET_CLIENT_HELLO` (RakVoice req) | C→S | Connected ZNet | `2c 00 00 00 00` (5 B, R3); optional when client voice is disabled |
| `0x2D` | `ZNET_SERVER_CONFIG` (RakVoice reply) | S→C | Connected ZNet | `2d \| enabled:i32 \| rate:i32 \| period:i32 \| complexity:i32 \| buf:i32 \| min:f32 \| max:f32 \| pos3d:i32` (33 B, R3) |
| `0x2E` | RakVoice channel closed | C↔S | Connected ZNet | Voice-channel teardown notification |
| `0x86` | `ID_USER_PACKET_ENUM` (Game Packet) | C↔S | Connected PZ | `86 \| packetTypeId:u16_be \| payload`; `packetTypeId` selects an entry in the table below |

## Column Legend

- **ID / Hex:** Decimal ordinal (`0..=305`) and big-endian 16-bit opcode written immediately after `0x86`.
- **Dir:** Protocol direction (`C->S`, `S->C`, `Both`).
- **Mask:** Receiver dispatch bitmask: `1` = Server, `2` = In-game Client, `4` = Loading Client (sum of active bits; `0` = direct streamer or nested sub-packet dispatch).
- **Rel:** RakNet reliability: `0` = Unreliable, `1` = UnreliableSequenced, `2` = Reliable, `3` = ReliableOrdered.
- **Ch:** RakNet ordering channel (`0..=14`), serialized on the wire only when `Rel` is `1` or `3`.
- **Pri:** Send priority: `0` = Immediate, `1` = High, `2` = Medium, `3` = Low.
- **Capability:** Required role capability (`None` = unauthenticated/unprivileged allowed; `LoginOnServer` = standard logged-in player; see [02-login-and-sessions.md](02-login-and-sessions.md#role-and-capability-wire-ordinals)).

## Game Packet Registry (`0x0000..=0x0131`)

| ID | Hex | Packet Name | Dir | Mask | Rel | Ch | Pri | Capability |
|---:|---|---|---|---:|---:|---:|---:|---|
| 0 | `0x0000` | Checksum | Both | 7 | 3 | 0 | 1 | LoginOnServer |
| 1 | `0x0001` | Login | C->S | 1 | 3 | 0 | 1 | None |
| 2 | `0x0002` | LoginQueueRequest | Both | 5 | 3 | 0 | 0 | LoginOnServer |
| 3 | `0x0003` | LoginQueueDone | Both | 5 | 3 | 0 | 0 | LoginOnServer |
| 4 | `0x0004` | LoadPlayerProfile | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 5 | `0x0005` | CreatePlayer | Both | 7 | 3 | 0 | 1 | LoginOnServer |
| 6 | `0x0006` | PlayerConnect | C->S | 1 | 3 | 0 | 1 | LoginOnServer |
| 7 | `0x0007` | ConnectedPlayer | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 8 | `0x0008` | ConnectCoop | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 9 | `0x0009` | ConnectedCoop | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 10 | `0x000A` | GoogleAuthKey | Both | 7 | 2 | 0 | 0 | None |
| 11 | `0x000B` | GoogleAuth | C->S | 1 | 2 | 0 | 0 | None |
| 12 | `0x000C` | GoogleAuthRequest | S->C | 4 | 2 | 0 | 0 | None |
| 13 | `0x000D` | PlayerUpdateReliable | Both | 3 | 3 | 5 | 1 | LoginOnServer |
| 14 | `0x000E` | PlayerUpdateUnreliable | Both | 3 | 1 | 5 | 2 | LoginOnServer |
| 15 | `0x000F` | PlayerDataRequest | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 16 | `0x0010` | HumanVisual | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 17 | `0x0011` | SyncClothing | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 18 | `0x0012` | SyncVisuals | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 19 | `0x0013` | Equip | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 20 | `0x0014` | AddXPMultiplier | S->C | 2 | 2 | 0 | 2 | LoginOnServer |
| 21 | `0x0015` | HaloText | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 22 | `0x0016` | PlayerDeath | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 23 | `0x0017` | ChangeSafety | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 24 | `0x0018` | BodyDamageUpdate | Both | 3 | 2 | 5 | 1 | LoginOnServer |
| 25 | `0x0019` | GameCharacterAttachedItem | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 26 | `0x001A` | VariableSync | Both | 7 | 3 | 0 | 1 | LoginOnServer |
| 27 | `0x001B` | SyncPlayerStats | Both | 3 | 2 | 0 | 1 | CanModifyBodyStats |
| 28 | `0x001C` | SyncPlayerFields | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 29 | `0x001D` | ForageItemFound | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 30 | `0x001E` | ForageRequestZone | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 31 | `0x001F` | ForagePool | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 32 | `0x0020` | ForageSpot | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 33 | `0x0021` | PlayerDropHeldItems | C->S | 1 | 3 | 1 | 1 | LoginOnServer |
| 34 | `0x0022` | ClothingWetness | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 35 | `0x0023` | RequestMedicalCheck | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 36 | `0x0024` | AcceptMedicalCheck | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 37 | `0x0025` | RejectMedicalCheck | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 38 | `0x0026` | HiddenAuthors | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 39 | `0x0027` | ServerMap | S->C | 6 | 3 | 4 | 0 | LoginOnServer |
| 40 | `0x0028` | SentChunk | S->C | 0 | 2 | 4 | 0 | LoginOnServer |
| 41 | `0x0029` | RequestZipList | C->S | 1 | 2 | 4 | 1 | LoginOnServer |
| 42 | `0x002A` | NotRequiredInZip | Both | 1 | 2 | 4 | 0 | LoginOnServer |
| 43 | `0x002B` | RequestData | Both | 7 | 2 | 4 | 1 | LoginOnServer |
| 44 | `0x002C` | ChunkNotReady | S->C | 0 | 2 | 4 | 1 | LoginOnServer |
| 45 | `0x002D` | ZombieList | S->C | 2 | 0 | 0 | 1 | LoginOnServer |
| 46 | `0x002E` | ZombieSimulationUnreliable | C->S | 1 | 0 | 0 | 2 | LoginOnServer |
| 47 | `0x002F` | ZombieSimulationReliable | C->S | 1 | 2 | 0 | 0 | LoginOnServer |
| 48 | `0x0030` | ZombieSynchronizationUnreliable | S->C | 2 | 0 | 0 | 2 | LoginOnServer |
| 49 | `0x0031` | ZombieSynchronizationReliable | S->C | 2 | 2 | 0 | 0 | LoginOnServer |
| 50 | `0x0032` | ZombieDeleteOnClient | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 51 | `0x0033` | ZombieRequest | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 52 | `0x0034` | ZombieStagger | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 53 | `0x0035` | ZombieDeath | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 54 | `0x0036` | SlowFactor | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 55 | `0x0037` | ZombieControl | S->C | 2 | 2 | 0 | 0 | LoginOnServer |
| 56 | `0x0038` | Thump | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 57 | `0x0039` | ZombieFall | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 58 | `0x003A` | AnimalCommand | Both | 3 | 3 | 1 | 1 | AnimalCheats |
| 59 | `0x003B` | AnimalOwnership | S->C | 2 | 3 | 7 | 0 | LoginOnServer |
| 60 | `0x003C` | AnimalPacket | Both | 3 | 0 | 7 | 2 | LoginOnServer |
| 61 | `0x003D` | AnimalUpdateReliable | Both | 3 | 2 | 7 | 0 | LoginOnServer |
| 62 | `0x003E` | AnimalUpdateUnreliable | Both | 3 | 0 | 7 | 2 | LoginOnServer |
| 63 | `0x003F` | AnimalEvent | Both | 3 | 2 | 7 | 2 | LoginOnServer |
| 64 | `0x0040` | AnimalDeath | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 65 | `0x0041` | AnimalTracks | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 66 | `0x0042` | AddTrack | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 67 | `0x0043` | ManageAnimalTrackOnWorldMap | S->C | 2 | 2 | 7 | 2 | AnimalCheats |
| 68 | `0x0044` | VehicleRequest | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 69 | `0x0045` | VehicleFullUpdate | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 70 | `0x0046` | VehicleUpdate | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 71 | `0x0047` | VehiclePhysicsReliable | Both | 3 | 2 | 8 | 1 | LoginOnServer |
| 72 | `0x0048` | VehiclePhysicsUnreliable | Both | 3 | 0 | 8 | 2 | LoginOnServer |
| 73 | `0x0049` | VehicleTowingAttach | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 74 | `0x004A` | VehicleTowingDetach | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 75 | `0x004B` | VehicleTowingState | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 76 | `0x004C` | VehicleRemove | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 77 | `0x004D` | VehicleCollide | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 78 | `0x004E` | VehiclePassengerPosition | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 79 | `0x004F` | VehiclePassengerRequest | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 80 | `0x0050` | VehiclePassengerResponse | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 81 | `0x0051` | VehicleEnter | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 82 | `0x0052` | VehicleExit | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 83 | `0x0053` | VehicleSwitchSeat | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 84 | `0x0054` | VehicleSoundAddVehicle | S->C | 6 | 2 | 8 | 2 | LoginOnServer |
| 85 | `0x0055` | VehicleSoundRemoveVehicle | S->C | 6 | 2 | 8 | 2 | LoginOnServer |
| 86 | `0x0056` | VehicleSoundUpdateVehicle | S->C | 6 | 2 | 8 | 2 | LoginOnServer |
| 87 | `0x0057` | State | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 88 | `0x0058` | Helicopter | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 89 | `0x0059` | SmashWindow | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 90 | `0x005A` | EatFood | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 91 | `0x005B` | Drink | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 92 | `0x005C` | BurnCorpse | C->S | 1 | 2 | 0 | 2 | LoginOnServer |
| 93 | `0x005D` | SneezeCough | S->C | 2 | 0 | 0 | 3 | LoginOnServer |
| 94 | `0x005E` | AddBlood | S->C | 2 | 2 | 0 | 3 | LoginOnServer |
| 95 | `0x005F` | RemoveBlood | Both | 3 | 2 | 0 | 2 | LoginOnServer |
| 96 | `0x0060` | WakeUpPlayer | Both | 3 | 2 | 0 | 2 | LoginOnServer |
| 97 | `0x0061` | EatBody | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 98 | `0x0062` | ReadAnnotedMap | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 99 | `0x0063` | ZombieHelmetFalling | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 100 | `0x0064` | TimeSync | Both | 7 | 2 | 0 | 0 | LoginOnServer |
| 101 | `0x0065` | SetMultiplier | S->C | 2 | 2 | 0 | 2 | LoginOnServer |
| 102 | `0x0066` | AccessDenied | S->C | 4 | 2 | 0 | 0 | LoginOnServer |
| 103 | `0x0067` | StartPause | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 104 | `0x0068` | StopPause | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 105 | `0x0069` | PlayerTimeout | S->C | 6 | 2 | 0 | 1 | LoginOnServer |
| 106 | `0x006A` | SyncClock | S->C | 6 | 2 | 0 | 1 | LoginOnServer |
| 107 | `0x006B` | SandboxOptions | Both | 3 | 2 | 0 | 1 | SandboxOptions |
| 108 | `0x006C` | ServerQuit | S->C | 2 | 2 | 0 | 0 | LoginOnServer |
| 109 | `0x006D` | MessageForAdmin | S->C | 2 | 2 | 0 | 2 | CanSeeMessageForAdmin |
| 110 | `0x006E` | MetaData | S->C | 6 | 2 | 0 | 1 | None |
| 111 | `0x006F` | MetaGrid | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 112 | `0x0070` | WorldMessage | C->S | 1 | 2 | 0 | 2 | WorkWithUserlog |
| 113 | `0x0071` | ReceiveCommand | C->S | 1 | 3 | 0 | 2 | LoginOnServer |
| 114 | `0x0072` | ReloadOptions | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 115 | `0x0073` | Kicked | S->C | 6 | 2 | 0 | 0 | LoginOnServer |
| 116 | `0x0074` | Ping | Both | 7 | 0 | 0 | 0 | None |
| 117 | `0x0075` | SpawnRegion | S->C | 6 | 2 | 0 | 1 | LoginOnServer |
| 118 | `0x0076` | WorldMapPlayerPosition | Both | 3 | 1 | 0 | 1 | LoginOnServer |
| 119 | `0x0077` | WorldMap | Both | 7 | 2 | 0 | 1 | LoginOnServer |
| 120 | `0x0078` | ItemTransaction | Both | 3 | 3 | 1 | 1 | LoginOnServer |
| 121 | `0x0079` | GeneralAction | C->S | 1 | 3 | 1 | 1 | LoginOnServer |
| 122 | `0x007A` | NetTimedAction | Both | 3 | 3 | 1 | 1 | LoginOnServer |
| 123 | `0x007B` | BuildAction | Both | 3 | 3 | 1 | 1 | LoginOnServer |
| 124 | `0x007C` | FishingAction | Both | 3 | 3 | 1 | 1 | LoginOnServer |
| 125 | `0x007D` | AddInventoryItemToContainer | S->C | 2 | 3 | 1 | 1 | LoginOnServer |
| 126 | `0x007E` | RemoveInventoryItemFromContainer | Both | 3 | 3 | 1 | 1 | EditItem |
| 127 | `0x007F` | ReplaceInventoryItemInContainer | S->C | 2 | 3 | 1 | 1 | LoginOnServer |
| 128 | `0x0080` | SyncItemDelete | S->C | 2 | 3 | 1 | 1 | LoginOnServer |
| 129 | `0x0081` | AddItemToMap | S->C | 2 | 3 | 1 | 1 | LoginOnServer |
| 130 | `0x0082` | AddObjectToMap | Both | 3 | 3 | 1 | 1 | AddItem |
| 131 | `0x0083` | AddCorpseToMap | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 132 | `0x0084` | RemoveItemFromSquare | S->C | 2 | 3 | 1 | 1 | LoginOnServer |
| 133 | `0x0085` | RemoveCorpseFromMap | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 134 | `0x0086` | RequestItemsForContainer | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 135 | `0x0087` | RemoveContestedItemsFromInventory | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 136 | `0x0088` | ItemStats | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 137 | `0x0089` | AddBrokenGlass | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 138 | `0x008A` | AddExplosiveTrap | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 139 | `0x008B` | SledgehammerDestroy | Both | 3 | 2 | 0 | 1 | UseDebugContextMenu |
| 140 | `0x008C` | SyncPlayerAlarmClock | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 141 | `0x008D` | SyncWorldAlarmClock | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 142 | `0x008E` | SyncExtendedPlacement | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 143 | `0x008F` | SyncItemActivated | Both | 3 | 3 | 1 | 1 | LoginOnServer |
| 144 | `0x0090` | GlobalObjects | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 145 | `0x0091` | ReceiveModData | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 146 | `0x0092` | ReceiveContainerModData | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 147 | `0x0093` | GlobalModData | Both | 3 | 2 | 0 | 0 | LoginOnServer |
| 148 | `0x0094` | GlobalModDataRequest | C->S | 1 | 2 | 0 | 0 | LoginOnServer |
| 149 | `0x0095` | SyncItemFields | Both | 3 | 2 | 1 | 1 | LoginOnServer |
| 150 | `0x0096` | SyncItemModData | S->C | 2 | 2 | 1 | 2 | LoginOnServer |
| 151 | `0x0097` | SyncHandWeaponFields | S->C | 2 | 2 | 1 | 1 | LoginOnServer |
| 152 | `0x0098` | PlayerHit | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 153 | `0x0099` | PlayerHitSquare | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 154 | `0x009A` | PlayerHitObject | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 155 | `0x009B` | PlayerHitVehicle | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 156 | `0x009C` | PlayerHitZombie | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 157 | `0x009D` | PlayerHitPlayer | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 158 | `0x009E` | PlayerHitAnimal | Both | 0 | 3 | 0 | 0 | LoginOnServer |
| 159 | `0x009F` | ZombieHitPlayer | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 160 | `0x00A0` | AnimalHitPlayer | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 161 | `0x00A1` | AnimalHitAnimal | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 162 | `0x00A2` | AnimalHitThumpable | S->C | 2 | 3 | 0 | 0 | LoginOnServer |
| 163 | `0x00A3` | ZombieHitThumpable | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 164 | `0x00A4` | VehicleHitZombie | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 165 | `0x00A5` | VehicleHitPlayer | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 166 | `0x00A6` | VehicleHitAnimal | C->S | 1 | 3 | 0 | 0 | LoginOnServer |
| 167 | `0x00A7` | PlayerDamage | S->C | 2 | 3 | 10 | 2 | LoginOnServer |
| 168 | `0x00A8` | PlayerStats | S->C | 2 | 3 | 12 | 2 | LoginOnServer |
| 169 | `0x00A9` | PlayerHealth | S->C | 2 | 3 | 14 | 2 | LoginOnServer |
| 170 | `0x00AA` | PlayerInjuries | S->C | 2 | 3 | 9 | 2 | LoginOnServer |
| 171 | `0x00AB` | PlayerEffects | S->C | 2 | 3 | 13 | 2 | LoginOnServer |
| 172 | `0x00AC` | PlayerXp | Both | 3 | 3 | 11 | 2 | CanModifyPlayerStatsInThePlayerStatsUI |
| 173 | `0x00AD` | AttackCollisionCheckPacket | C->S | 1 | 3 | 0 | 0 | LoginOnServer |
| 174 | `0x00AE` | PlayerEmptyShot | Both | 3 | 0 | 5 | 2 | LoginOnServer |
| 175 | `0x00AF` | PlayerSteppedOnGlass | C->S | 1 | 2 | 0 | 2 | LoginOnServer |
| 176 | `0x00B0` | HitStatistic | S->C | 2 | 2 | 0 | 2 | LoginOnServer |
| 177 | `0x00B1` | PlaySound | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 178 | `0x00B2` | RangedWeaponSound | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 179 | `0x00B3` | LoopedRangedWeaponSound | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 180 | `0x00B4` | WorldSoundPacket | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 181 | `0x00B5` | AddAmbient | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 182 | `0x00B6` | ZombieSound | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 183 | `0x00B7` | PlayWorldSound | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 184 | `0x00B8` | StopSound | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 185 | `0x00B9` | PlaySoundEveryPlayer | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 186 | `0x00BA` | Statistics | Both | 3 | 1 | 0 | 3 | GetStatistic |
| 187 | `0x00BB` | ScoreboardUpdate | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 188 | `0x00BC` | Weather | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 189 | `0x00BD` | StartRain | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 190 | `0x00BE` | StopRain | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 191 | `0x00BF` | ClimateManagerPacket | Both | 3 | 2 | 0 | 1 | ClimateManager |
| 192 | `0x00C0` | SyncPuddles | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 193 | `0x00C1` | IsoRegionServerPacket | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 194 | `0x00C2` | IsoRegionClientRequestFullUpdate | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 195 | `0x00C3` | SyncNonPvpZone | Both | 3 | 2 | 0 | 1 | CanSetupNonPVPZone |
| 196 | `0x00C4` | SyncThumpable | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 197 | `0x00C5` | SyncIsoObject | Both | 3 | 2 | 3 | 1 | LoginOnServer |
| 198 | `0x00C6` | ClientCommand | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 199 | `0x00C7` | ObjectModData | Both | 3 | 3 | 1 | 2 | LoginOnServer |
| 200 | `0x00C8` | ObjectChange | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 201 | `0x00C9` | BloodSplatter | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 202 | `0x00CA` | ZombieDescriptors | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 203 | `0x00CB` | StartFire | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 204 | `0x00CC` | StopFire | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 205 | `0x00CD` | UpdateItemSprite | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 206 | `0x00CE` | SendCustomColor | S->C | 2 | 2 | 0 | 2 | LoginOnServer |
| 207 | `0x00CF` | SyncCompost | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 208 | `0x00D0` | GetModData | C->S | 1 | 2 | 0 | 2 | LoginOnServer |
| 209 | `0x00D1` | SyncPerks | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 210 | `0x00D2` | SyncEquippedRadioFreq | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 211 | `0x00D3` | UpdateOverlaySprite | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 212 | `0x00D4` | AddAlarm | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 213 | `0x00D5` | ChangeTextColor | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 214 | `0x00D6` | SyncCustomLightSettings | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 215 | `0x00D7` | ChunkObjectStateResponse | S->C | 2 | 2 | 3 | 1 | LoginOnServer |
| 216 | `0x00D8` | ChunkObjectStateRequest | C->S | 1 | 2 | 3 | 1 | LoginOnServer |
| 217 | `0x00D9` | StartFishSplash | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 218 | `0x00DA` | FishingData | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 219 | `0x00DB` | ToxicBuilding | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 220 | `0x00DC` | AddItemInInventory | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 221 | `0x00DD` | PlayerInventory | Both | 3 | 2 | 0 | 1 | InspectPlayerInventory |
| 222 | `0x00DE` | Cheats | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 223 | `0x00DF` | Teleport | Both | 3 | 2 | 0 | 0 | TeleportToCoordinates |
| 224 | `0x00E0` | InventoryRequestItem | C->S | 1 | 2 | 0 | 1 | InspectPlayerInventory |
| 225 | `0x00E1` | InventoryRemoveItem | C->S | 1 | 2 | 0 | 1 | InspectPlayerInventory |
| 226 | `0x00E2` | InventoryUpdateItem | C->S | 1 | 2 | 0 | 1 | InspectPlayerInventory |
| 227 | `0x00E3` | ChangePlayerStats | Both | 3 | 2 | 0 | 1 | CanSeePlayersStats |
| 228 | `0x00E4` | NetworkUsers | S->C | 2 | 2 | 0 | 2 | SeeNetworkUsers |
| 229 | `0x00E5` | PVPEvents | Both | 3 | 2 | 0 | 2 | PVPLogTool |
| 230 | `0x00E6` | RequestNetworkUsers | C->S | 1 | 2 | 0 | 2 | SeeNetworkUsers |
| 231 | `0x00E7` | NetworkUserAction | C->S | 1 | 2 | 0 | 2 | ModifyNetworkUsers |
| 232 | `0x00E8` | BanUnbanUserAction | C->S | 1 | 3 | 0 | 1 | BanUnbanUser |
| 233 | `0x00E9` | TeleportUserAction | C->S | 1 | 3 | 0 | 1 | TeleportPlayerToAnotherPlayer |
| 234 | `0x00EA` | TeleportToHimUserAction | C->S | 1 | 3 | 0 | 1 | TeleportToPlayer |
| 235 | `0x00EB` | Roles | S->C | 2 | 2 | 0 | 2 | LoginOnServer |
| 236 | `0x00EC` | RequestRoles | C->S | 1 | 2 | 0 | 2 | RolesRead |
| 237 | `0x00ED` | RolesEdit | C->S | 1 | 2 | 0 | 2 | RolesWrite |
| 238 | `0x00EE` | RequestUserLog | Both | 3 | 2 | 0 | 2 | ReadUserLog |
| 239 | `0x00EF` | AddUserlog | C->S | 1 | 2 | 0 | 2 | AddUserlog |
| 240 | `0x00F0` | RemoveUserlog | C->S | 1 | 2 | 0 | 2 | WorkWithUserlog |
| 241 | `0x00F1` | AddWarningPoint | C->S | 1 | 2 | 0 | 2 | AddUserlog |
| 242 | `0x00F2` | ConstructedZone | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 243 | `0x00F3` | RegisterZone | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 244 | `0x00F4` | SyncZone | Both | 3 | 2 | 0 | 2 | LoginOnServer |
| 245 | `0x00F5` | FactionInvite | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 246 | `0x00F6` | FactionAccept | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 247 | `0x00F7` | FactionRemoveMember | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 248 | `0x00F8` | FactionChangeOwner | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 249 | `0x00F9` | FactionChangeTag | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 250 | `0x00FA` | FactionChangeTitle | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 251 | `0x00FB` | FactionDisband | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 252 | `0x00FC` | FactionCreate | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 253 | `0x00FD` | FactionSync | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 254 | `0x00FE` | FactionStats | Both | 3 | 2 | 0 | 3 | LoginOnServer |
| 255 | `0x00FF` | AddTicket | C->S | 1 | 2 | 0 | 2 | LoginOnServer |
| 256 | `0x0100` | ViewedTicket | C->S | 1 | 2 | 0 | 2 | AnswerTickets |
| 257 | `0x0101` | ViewTickets | Both | 3 | 2 | 0 | 2 | LoginOnServer |
| 258 | `0x0102` | RemoveTicket | C->S | 1 | 2 | 0 | 2 | AnswerTickets |
| 259 | `0x0103` | ViewBannedIPs | Both | 3 | 2 | 0 | 1 | BanUnbanUser |
| 260 | `0x0104` | ViewBannedSteamIDs | Both | 3 | 2 | 0 | 1 | BanUnbanUser |
| 261 | `0x0105` | RequestTrading | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 262 | `0x0106` | AcceptTrading | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 263 | `0x0107` | RejectTrading | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 264 | `0x0108` | TradingUIAddItem | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 265 | `0x0109` | TradingUIRemoveItem | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 266 | `0x010A` | TradingUIUpdateState | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 267 | `0x010B` | WarStateSync | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 268 | `0x010C` | WarSync | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 269 | `0x010D` | InitPlayerChat | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 270 | `0x010E` | PlayerJoinChat | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 271 | `0x010F` | PlayerLeaveChat | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 272 | `0x0110` | ChatMessageFromPlayer | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 273 | `0x0111` | ChatMessageToPlayer | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 274 | `0x0112` | PlayerStartPMChat | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 275 | `0x0113` | AddChatTab | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 276 | `0x0114` | RemoveChatTab | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 277 | `0x0115` | PlayerConnectedToChat | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 278 | `0x0116` | PlayerNotFound | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 279 | `0x0117` | SafehouseInvite | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 280 | `0x0118` | SafehouseAccept | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 281 | `0x0119` | SafehouseChangeMember | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 282 | `0x011A` | SafehouseChangeOwner | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 283 | `0x011B` | SafehouseChangeRespawn | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 284 | `0x011C` | SafehouseChangeTitle | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 285 | `0x011D` | SafehouseRelease | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 286 | `0x011E` | SafehouseClaim | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 287 | `0x011F` | SafezoneClaim | C->S | 1 | 2 | 0 | 1 | CanSetupSafehouses |
| 288 | `0x0120` | SafehouseSync | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 289 | `0x0121` | PopmanDebugCommand | Both | 3 | 0 | 0 | 1 | ConnectWithDebug |
| 290 | `0x0122` | ServerDebugInfo | Both | 3 | 0 | 0 | 1 | ConnectWithDebug |
| 291 | `0x0123` | ServerLOS | Both | 3 | 0 | 0 | 1 | ConnectWithDebug |
| 292 | `0x0124` | WaveSignal | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 293 | `0x0125` | PlayerListensChannel | C->S | 1 | 2 | 0 | 1 | LoginOnServer |
| 294 | `0x0126` | RadioServerData | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 295 | `0x0127` | RadioDeviceDataState | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 296 | `0x0128` | RadioPostSilenceEvent | S->C | 2 | 2 | 0 | 0 | LoginOnServer |
| 297 | `0x0129` | SyncRadioData | Both | 3 | 3 | 0 | 0 | LoginOnServer |
| 298 | `0x012A` | BodyPartSync | S->C | 2 | 2 | 0 | 1 | LoginOnServer |
| 299 | `0x012B` | DebugStory | C->S | 1 | 2 | 0 | 2 | CreateStory |
| 300 | `0x012C` | SendItemListNet | Both | 3 | 2 | 0 | 1 | LoginOnServer |
| 301 | `0x012D` | GameEntity | Both | 3 | 3 | 0 | 1 | LoginOnServer |
| 302 | `0x012E` | SyncEntityResource | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 303 | `0x012F` | ExtraInfo | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 304 | `0x0130` | PlayerRole | S->C | 2 | 3 | 0 | 1 | LoginOnServer |
| 305 | `0x0131` | DebugRemoveItem | C->S | 1 | 3 | 1 | 1 | EditItem |
