use std::collections::{HashMap, hash_map::Entry};

use crate::{PacketId, ProtocolError};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectionPolicy {
    ClientToServerOnly,
    ServerToClientOnly,
    Bidirectional,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthPolicy {
    PreAuthAllowed,
    AuthenticatedOnly,
    InWorldOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PacketDescriptor {
    pub id: PacketId,
    pub name: &'static str,
    pub direction: DirectionPolicy,
    pub auth: AuthPolicy,
    pub max_payload_bytes: usize,
    pub rate_cost: u32,
}

impl PacketDescriptor {
    pub const fn new(
        id: PacketId,
        name: &'static str,
        direction: DirectionPolicy,
        auth: AuthPolicy,
        max_payload_bytes: usize,
    ) -> Self {
        Self {
            id,
            name,
            direction,
            auth,
            max_payload_bytes,
            rate_cost: 1,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum IncomingPacketPolicy<'a> {
    Allowed(&'a PacketDescriptor),
    UnknownObserved,
    Rejected(ProtocolError),
}

/// Strict by default. Observation never grants permission to dispatch an unknown packet.
#[derive(Debug, Default)]
pub struct PacketRegistry {
    packets: HashMap<PacketId, PacketDescriptor>,
    allow_unknown: bool,
}

impl PacketRegistry {
    /// Payload limits on bidirectional packets apply to the incoming (client) side.
    pub fn build_42_23_default(allow_unknown: bool) -> Self {
        use crate::packet_id::*;
        use crate::packets::{
            BUILD_ACTION, LoginRequest, MAX_BUILD_ACTION_BYTES, MAX_REGION_BYTES,
            MAX_ZOMBIE_BATCH_BYTES, PingProbePacket, PlayerHealthPacket, PlayerRolePacket,
            PlayerStatsPacket, ZombieDeleteOnClientPacket, ZombieListPacket, ZombieRequestPacket,
        };
        use AuthPolicy::{AuthenticatedOnly, InWorldOnly, PreAuthAllowed};
        use DirectionPolicy::{Bidirectional, ClientToServerOnly, ServerToClientOnly};
        let mut registry = Self::new(allow_unknown);
        for (id, name, direction, max_payload_bytes, rate_cost) in [
            (CHECKSUM, "Checksum", Bidirectional, 392, 3),
            (
                BUILD_ACTION,
                "BuildAction",
                Bidirectional,
                MAX_BUILD_ACTION_BYTES,
                2,
            ),
            (FACTION_INVITE, "FactionInvite", Bidirectional, 512, 2),
            (FACTION_ACCEPT, "FactionAccept", Bidirectional, 512, 2),
            (
                FACTION_REMOVE_MEMBER,
                "FactionRemoveMember",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                FACTION_CHANGE_OWNER,
                "FactionChangeOwner",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                FACTION_CHANGE_TAG,
                "FactionChangeTag",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                FACTION_CHANGE_TITLE,
                "FactionChangeTitle",
                Bidirectional,
                512,
                2,
            ),
            (FACTION_DISBAND, "FactionDisband", Bidirectional, 512, 2),
            (FACTION_CREATE, "FactionCreate", ClientToServerOnly, 512, 2),
            (FACTION_SYNC, "FactionSync", ServerToClientOnly, 65536, 1),
            (FACTION_STATS, "FactionStats", Bidirectional, 4, 2),
            (REQUEST_TRADING, "RequestTrading", Bidirectional, 4, 2),
            (ACCEPT_TRADING, "AcceptTrading", Bidirectional, 4, 2),
            (REJECT_TRADING, "RejectTrading", Bidirectional, 4, 2),
            (TRADING_UI_ADD_ITEM, "TradingUIAddItem", Bidirectional, 8, 2),
            (
                TRADING_UI_REMOVE_ITEM,
                "TradingUIRemoveItem",
                Bidirectional,
                8,
                2,
            ),
            (
                TRADING_UI_UPDATE_STATE,
                "TradingUIUpdateState",
                Bidirectional,
                5,
                2,
            ),
            (SAFEHOUSE_INVITE, "SafehouseInvite", Bidirectional, 512, 2),
            (SAFEHOUSE_ACCEPT, "SafehouseAccept", Bidirectional, 512, 2),
            (
                SAFEHOUSE_CHANGE_MEMBER,
                "SafehouseChangeMember",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                SAFEHOUSE_CHANGE_OWNER,
                "SafehouseChangeOwner",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                SAFEHOUSE_CHANGE_RESPAWN,
                "SafehouseChangeRespawn",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                SAFEHOUSE_CHANGE_TITLE,
                "SafehouseChangeTitle",
                ClientToServerOnly,
                512,
                2,
            ),
            (SAFEHOUSE_RELEASE, "SafehouseRelease", Bidirectional, 4, 2),
            (
                SAFEHOUSE_CLAIM,
                "SafehouseClaim",
                ClientToServerOnly,
                512,
                2,
            ),
            (
                SAFEHOUSE_SYNC,
                "SafehouseSync",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                VEHICLE_REQUEST,
                "VehicleRequest",
                ClientToServerOnly,
                1026,
                3,
            ),
            (
                VEHICLE_FULL_UPDATE,
                "VehicleFullUpdate",
                ServerToClientOnly,
                262144,
                1,
            ),
            (
                VEHICLE_UPDATE,
                "VehicleUpdate",
                ServerToClientOnly,
                32786,
                1,
            ),
            (
                VEHICLE_PHYSICS_RELIABLE,
                "VehiclePhysicsReliable",
                Bidirectional,
                133,
                2,
            ),
            (
                VEHICLE_PHYSICS_UNRELIABLE,
                "VehiclePhysicsUnreliable",
                Bidirectional,
                133,
                2,
            ),
            (VEHICLE_REMOVE, "VehicleRemove", ServerToClientOnly, 2, 1),
            (
                VEHICLE_PASSENGER_POSITION,
                "VehiclePassengerPosition",
                Bidirectional,
                136,
                2,
            ),
            (
                VEHICLE_PASSENGER_REQUEST,
                "VehiclePassengerRequest",
                ClientToServerOnly,
                20,
                2,
            ),
            (
                VEHICLE_PASSENGER_RESPONSE,
                "VehiclePassengerResponse",
                ServerToClientOnly,
                22,
                1,
            ),
            (VEHICLE_ENTER, "VehicleEnter", Bidirectional, 8, 3),
            (VEHICLE_EXIT, "VehicleExit", Bidirectional, 8, 3),
            (
                VEHICLE_SWITCH_SEAT,
                "VehicleSwitchSeat",
                Bidirectional,
                12,
                3,
            ),
            (CHEATS, "Cheats", Bidirectional, 31, 2),
            (WORLD_SOUND, "WorldSound", Bidirectional, 36, 3),
            (
                RECEIVE_COMMAND,
                "ReceiveCommand",
                ClientToServerOnly,
                514,
                4,
            ),
            (
                NETWORK_USER_ACTION,
                "NetworkUserAction",
                ClientToServerOnly,
                325,
                4,
            ),
            (
                BAN_UNBAN_USER_ACTION,
                "BanUnbanUserAction",
                ClientToServerOnly,
                325,
                4,
            ),
            (
                TELEPORT_USER_ACTION,
                "TeleportUserAction",
                ClientToServerOnly,
                325,
                4,
            ),
            (
                TELEPORT_TO_HIM_USER_ACTION,
                "TeleportToHimUserAction",
                ClientToServerOnly,
                325,
                4,
            ),
            (TELEPORT, "Teleport", ServerToClientOnly, 14, 1),
            (
                LOGIN,
                "Login",
                ClientToServerOnly,
                LoginRequest::MAX_BYTES,
                8,
            ),
            (
                LOGIN_QUEUE_REQUEST,
                "LoginQueueRequest",
                Bidirectional,
                0,
                1,
            ),
            (LOGIN_QUEUE_DONE, "LoginQueueDone", Bidirectional, 8, 1),
            (
                LOAD_PLAYER_PROFILE,
                "LoadPlayerProfile",
                Bidirectional,
                1,
                1,
            ),
            (REQUEST_DATA, "RequestData", Bidirectional, 2, 2),
            (TIME_SYNC, "TimeSync", Bidirectional, 16, 1),
            (
                ACCESS_DENIED,
                "AccessDenied",
                ServerToClientOnly,
                2 + i16::MAX as usize,
                1,
            ),
            (PLAYER_TIMEOUT, "PlayerTimeout", ServerToClientOnly, 2, 1),
            (SYNC_CLOCK, "SyncClock", ServerToClientOnly, 9, 1),
            (SERVER_QUIT, "ServerQuit", ServerToClientOnly, 0, 1),
            (
                KICKED,
                "Kicked",
                ServerToClientOnly,
                2 * (2 + i16::MAX as usize),
                1,
            ),
            (
                PING,
                "Ping",
                Bidirectional,
                PingProbePacket::MAX_REQUEST_BYTES,
                2,
            ),
            (
                SPAWN_REGION,
                "SpawnRegion",
                ServerToClientOnly,
                MAX_REGION_BYTES,
                1,
            ),
            (
                ISO_REGION_CLIENT_REQUEST_FULL_UPDATE,
                "IsoRegionClientRequestFullUpdate",
                ClientToServerOnly,
                0,
                1,
            ),
            (FISHING_DATA, "FishingData", Bidirectional, 0, 1),
            (RADIO_SERVER_DATA, "RadioServerData", Bidirectional, 0, 1),
            (
                REQUEST_ZIP_LIST,
                "RequestZipList",
                ClientToServerOnly,
                4 + 400 * 20,
                16,
            ),
            (
                CANCEL_ZIP_LIST,
                "CancelZipList",
                ClientToServerOnly,
                4 + 400 * 4,
                1,
            ),
            (SENT_CHUNK, "SentChunk", ServerToClientOnly, 1024, 1),
            (
                ISO_REGION_SERVER,
                "IsoRegionServerPacket",
                ServerToClientOnly,
                65536,
                1,
            ),
            (GLOBAL_OBJECTS, "GlobalObjects", Bidirectional, 8192, 2),
            (CREATE_PLAYER, "CreatePlayer", Bidirectional, 32768, 8),
            (PLAYER_CONNECT, "PlayerConnect", ClientToServerOnly, 2, 4),
            (
                CONNECTED_PLAYER,
                "ConnectedPlayer",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                PLAYER_ROLE,
                "PlayerRole",
                ServerToClientOnly,
                PlayerRolePacket::MAX_BYTES,
                1,
            ),
            (
                INIT_PLAYER_CHAT,
                "InitPlayerChat",
                ServerToClientOnly,
                61,
                1,
            ),
            (
                PLAYER_JOIN_CHAT,
                "PlayerJoinChat",
                ServerToClientOnly,
                512,
                1,
            ),
            (
                PLAYER_LEAVE_CHAT,
                "PlayerLeaveChat",
                ServerToClientOnly,
                8,
                1,
            ),
            (
                CHAT_MESSAGE_FROM_PLAYER,
                "ChatMessageFromPlayer",
                ClientToServerOnly,
                2048,
                2,
            ),
            (
                CHAT_MESSAGE_TO_PLAYER,
                "ChatMessageToPlayer",
                ServerToClientOnly,
                2048,
                1,
            ),
            (
                PLAYER_START_PM_CHAT,
                "PlayerStartPMChat",
                ClientToServerOnly,
                512,
                2,
            ),
            (ADD_CHAT_TAB, "AddChatTab", ServerToClientOnly, 2, 1),
            (
                PLAYER_CONNECTED_TO_CHAT,
                "PlayerConnectedToChat",
                ServerToClientOnly,
                0,
                1,
            ),
            (
                PLAYER_NOT_FOUND,
                "PlayerNotFound",
                ServerToClientOnly,
                256,
                1,
            ),
            (SERVER_MAP, "ServerMap", ServerToClientOnly, 30, 1),
            (META_DATA, "MetaData", ServerToClientOnly, 16, 1),
            (
                CLIMATE_MANAGER,
                "ClimateManagerPacket",
                Bidirectional,
                149,
                1,
            ),
            (
                CHUNK_OBJECT_STATE_REQUEST,
                "ChunkObjectStateRequest",
                ClientToServerOnly,
                4 + 400 * 4,
                4,
            ),
            (SCOREBOARD_UPDATE, "ScoreboardUpdate", Bidirectional, 0, 1),
            (
                PLAYER_DATA_REQUEST,
                "PlayerDataRequest",
                ClientToServerOnly,
                2,
                4,
            ),
            (
                PLAYER_UPDATE_RELIABLE,
                "PlayerUpdateReliable",
                Bidirectional,
                52,
                1,
            ),
            (
                PLAYER_UPDATE_UNRELIABLE,
                "PlayerUpdateUnreliable",
                Bidirectional,
                52,
                1,
            ),
            (NET_TIMED_ACTION, "NetTimedAction", Bidirectional, 4096, 4),
            (OBJECT_CHANGE, "ObjectChange", ServerToClientOnly, 30, 1),
            (PLAY_WORLD_SOUND, "PlayWorldSound", Bidirectional, 270, 2),
            (PLAYER_EFFECTS, "PlayerEffects", ServerToClientOnly, 38, 1),
            (SYNC_ITEM_FIELDS, "SyncItemFields", Bidirectional, 60_000, 4),
            (
                SYNC_HAND_WEAPON_FIELDS,
                "SyncHandWeaponFields",
                ServerToClientOnly,
                60_000,
                1,
            ),
            (
                SYNC_PLAYER_FIELDS,
                "SyncPlayerFields",
                ServerToClientOnly,
                60_000,
                2,
            ),
            (
                ADD_XP_MULTIPLIER,
                "AddXPMultiplier",
                ServerToClientOnly,
                15,
                1,
            ),
            (
                FORAGE_REQUEST_ZONE,
                "ForageRequestZone",
                ClientToServerOnly,
                132,
                2,
            ),
            (FORAGE_POOL, "ForagePool", ServerToClientOnly, 65536, 1),
            (FORAGE_SPOT, "ForageSpot", ClientToServerOnly, 132, 2),
            (GLOBAL_MOD_DATA, "GlobalModData", Bidirectional, 65536, 2),
            (
                GLOBAL_MOD_DATA_REQUEST,
                "GlobalModDataRequest",
                ClientToServerOnly,
                130,
                2,
            ),
            (PLAYER_XP, "PlayerXp", Bidirectional, 65536, 2),
            (SYNC_ISO_OBJECT, "SyncIsoObject", Bidirectional, 1024, 2),
            (SMASH_WINDOW, "SmashWindow", Bidirectional, 13, 2),
            (ADD_BROKEN_GLASS, "AddBrokenGlass", Bidirectional, 9, 2),
            (ITEM_TRANSACTION, "ItemTransaction", Bidirectional, 4096, 4),
            (
                ADD_INVENTORY_ITEM_TO_CONTAINER,
                "AddInventoryItemToContainer",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                REMOVE_INVENTORY_ITEM_FROM_CONTAINER,
                "RemoveInventoryItemFromContainer",
                ServerToClientOnly,
                4096,
                1,
            ),
            (
                REPLACE_INVENTORY_ITEM_IN_CONTAINER,
                "ReplaceInventoryItemInContainer",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                SYNC_ITEM_DELETE,
                "SyncItemDelete",
                ServerToClientOnly,
                4096,
                1,
            ),
            (
                ADD_ITEM_TO_MAP,
                "AddItemToMap",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                REMOVE_ITEM_FROM_SQUARE,
                "RemoveItemFromSquare",
                ServerToClientOnly,
                16,
                1,
            ),
            (
                REQUEST_ITEMS_FOR_CONTAINER,
                "RequestItemsForContainer",
                ClientToServerOnly,
                1050,
                4,
            ),
            (ITEM_STATS, "ItemStats", Bidirectional, 4096, 2),
            (CHANGE_SAFETY, "ChangeSafety", Bidirectional, 12, 2),
            (BODY_PART_SYNC, "BodyPartSync", ServerToClientOnly, 32, 1),
            (
                PLAYER_STATS,
                "PlayerStats",
                ServerToClientOnly,
                PlayerStatsPacket::PAYLOAD_LEN,
                1,
            ),
            (
                PLAYER_HEALTH,
                "PlayerHealth",
                ServerToClientOnly,
                PlayerHealthPacket::PAYLOAD_LEN,
                1,
            ),
            (SYNC_PERKS, "SyncPerks", Bidirectional, 13, 1),
            (
                SYNC_EQUIPPED_RADIO_FREQ,
                "SyncEquippedRadioFreq",
                Bidirectional,
                1024,
                1,
            ),
            (SYNC_RADIO_DATA, "SyncRadioData", Bidirectional, 21, 1),
            (GET_MOD_DATA, "GetModData", ClientToServerOnly, 0, 1),
            (STATE, "State", Bidirectional, 4096, 1),
            (PLAY_SOUND, "PlaySound", Bidirectional, 512, 1),
            (STOP_SOUND, "StopSound", Bidirectional, 512, 1),
            (
                ZOMBIE_LIST,
                "ZombieList",
                ServerToClientOnly,
                ZombieListPacket::MAX_BYTES,
                1,
            ),
            (
                ZOMBIE_SIMULATION_UNRELIABLE,
                "ZombieSimulationUnreliable",
                ClientToServerOnly,
                MAX_ZOMBIE_BATCH_BYTES,
                8,
            ),
            (
                ZOMBIE_SIMULATION_RELIABLE,
                "ZombieSimulationReliable",
                ClientToServerOnly,
                MAX_ZOMBIE_BATCH_BYTES,
                8,
            ),
            (
                ZOMBIE_SYNCHRONIZATION_UNRELIABLE,
                "ZombieSynchronizationUnreliable",
                ServerToClientOnly,
                MAX_ZOMBIE_BATCH_BYTES,
                1,
            ),
            (
                ZOMBIE_SYNCHRONIZATION_RELIABLE,
                "ZombieSynchronizationReliable",
                ServerToClientOnly,
                MAX_ZOMBIE_BATCH_BYTES,
                1,
            ),
            (
                ZOMBIE_DELETE_ON_CLIENT,
                "ZombieDeleteOnClient",
                ServerToClientOnly,
                ZombieDeleteOnClientPacket::MAX_BYTES,
                1,
            ),
            (
                ZOMBIE_REQUEST,
                "ZombieRequest",
                ClientToServerOnly,
                ZombieRequestPacket::MAX_BYTES,
                4,
            ),
            (ZOMBIE_STAGGER, "ZombieStagger", Bidirectional, 18, 2),
            (PLAYER_DEATH, "PlayerDeath", ServerToClientOnly, 65536, 1),
            (ZOMBIE_DEATH, "ZombieDeath", ServerToClientOnly, 65536, 1),
            (
                ADD_CORPSE_TO_MAP,
                "AddCorpseToMap",
                ServerToClientOnly,
                65536,
                1,
            ),
            (
                REMOVE_CORPSE_FROM_MAP,
                "RemoveCorpseFromMap",
                Bidirectional,
                6,
                4,
            ),
            (PLAYER_HIT, "PlayerHit", Bidirectional, 65536, 8),
            (
                ZOMBIE_HIT_PLAYER,
                "ZombieHitPlayer",
                Bidirectional,
                32768,
                8,
            ),
            (
                ZOMBIE_HIT_THUMPABLE,
                "ZombieHitThumpable",
                Bidirectional,
                1802,
                8,
            ),
            (
                ATTACK_COLLISION_CHECK,
                "AttackCollisionCheckPacket",
                ClientToServerOnly,
                12,
                4,
            ),
            (PLAYER_EMPTY_SHOT, "PlayerEmptyShot", Bidirectional, 2, 2),
            (SLOW_FACTOR, "SlowFactor", ServerToClientOnly, 10, 1),
            (ZOMBIE_CONTROL, "ZombieControl", ServerToClientOnly, 4, 1),
            (THUMP, "Thump", Bidirectional, 15, 2),
            (ZOMBIE_FALL, "ZombieFall", Bidirectional, 3, 2),
            (CLIENT_COMMAND, "ClientCommand", Bidirectional, 8192, 2),
            (GENERAL_ACTION, "GeneralAction", Bidirectional, 4, 1),
            (HUMAN_VISUAL, "HumanVisual", Bidirectional, 16384, 2),
            (
                GAME_CHARACTER_ATTACHED_ITEM,
                "GameCharacterAttachedItem",
                Bidirectional,
                65536,
                2,
            ),
            (EQUIP, "Equip", Bidirectional, 10, 1),
            (SYNC_CLOTHING, "SyncClothing", Bidirectional, 16384, 2),
            (SYNC_VISUALS, "SyncVisuals", Bidirectional, 32768, 2),
        ] {
            let auth = match id {
                LOGIN | ACCESS_DENIED | PING => PreAuthAllowed,
                CHECKSUM
                | LOGIN_QUEUE_REQUEST
                | KICKED
                | LOGIN_QUEUE_DONE
                | LOAD_PLAYER_PROFILE
                | REQUEST_DATA
                | TIME_SYNC
                | SYNC_CLOCK
                | SPAWN_REGION
                | ISO_REGION_CLIENT_REQUEST_FULL_UPDATE
                | FISHING_DATA
                | RADIO_SERVER_DATA
                | REQUEST_ZIP_LIST
                | CANCEL_ZIP_LIST
                | SENT_CHUNK
                | ISO_REGION_SERVER
                | GLOBAL_OBJECTS
                | CREATE_PLAYER
                | PLAYER_CONNECT
                | SCOREBOARD_UPDATE
                | SYNC_PERKS
                | SYNC_EQUIPPED_RADIO_FREQ
                | REQUEST_ITEMS_FOR_CONTAINER
                | CHUNK_OBJECT_STATE_REQUEST
                | SERVER_MAP
                | META_DATA => AuthenticatedOnly,
                _ => InWorldOnly,
            };
            registry.packets.insert(
                id,
                PacketDescriptor {
                    id,
                    name,
                    direction,
                    auth,
                    max_payload_bytes,
                    rate_cost,
                },
            );
        }
        registry
    }

    pub fn new(allow_unknown: bool) -> Self {
        Self {
            allow_unknown,
            ..Self::default()
        }
    }

    pub fn register(&mut self, desc: PacketDescriptor) -> Result<(), &'static str> {
        if desc.rate_cost == 0 {
            return Err("packet rate cost must be positive");
        }
        match self.packets.entry(desc.id) {
            Entry::Vacant(slot) => {
                slot.insert(desc);
                Ok(())
            }
            Entry::Occupied(_) => Err("duplicate packet ID"),
        }
    }

    pub fn get(&self, id: PacketId) -> Option<&PacketDescriptor> {
        self.packets.get(&id)
    }

    pub fn len(&self) -> usize {
        self.packets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.packets.is_empty()
    }

    pub fn validate_incoming(
        &self,
        id: PacketId,
        payload_len: usize,
        is_authenticated: bool,
        is_in_world: bool,
    ) -> IncomingPacketPolicy<'_> {
        use IncomingPacketPolicy::{Allowed, Rejected, UnknownObserved};
        let Some(desc) = self.get(id) else {
            return if self.allow_unknown {
                UnknownObserved
            } else {
                Rejected(ProtocolError::UnknownPacketId(id.0))
            };
        };
        if desc.direction == DirectionPolicy::ServerToClientOnly {
            return Rejected(ProtocolError::InvalidDirection { packet_id: id.0 });
        }
        if payload_len > desc.max_payload_bytes {
            return Rejected(ProtocolError::PayloadTooLarge {
                packet_id: id.0,
                len: payload_len,
                max: desc.max_payload_bytes,
            });
        }
        let authorized = match desc.auth {
            AuthPolicy::PreAuthAllowed => true,
            AuthPolicy::AuthenticatedOnly => is_authenticated,
            AuthPolicy::InWorldOnly => is_authenticated && is_in_world,
        };
        if !authorized {
            return Rejected(ProtocolError::UnauthenticatedPacket { packet_id: id.0 });
        }
        Allowed(desc)
    }
}
