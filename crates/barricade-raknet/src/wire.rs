//! Clean-room RakNet 4.x offline handshake, SystemAddress, and connected control codecs.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6};

use bytes::{BufMut, Bytes, BytesMut};

use crate::RakNetError;

/// Standard 16-byte RakNet 4.x offline message magic.
pub const OFFLINE_MAGIC: [u8; 16] = [
    0x00, 0xFF, 0xFF, 0x00, 0xFE, 0xFE, 0xFE, 0xFE, 0xFD, 0xFD, 0xFD, 0xFD, 0x12, 0x34, 0x56, 0x78,
];

/// RakNet 4.x protocol version used by Project Zomboid.
pub const DEFAULT_PROTOCOL_VERSION: u8 = 6;

/// Minimum supported RakNet MTU size in bytes.
pub const MIN_MTU: u16 = 400;

/// Maximum standard RakNet MTU size in bytes.
pub const MAX_MTU: u16 = 1492;

/// First user-defined message byte used by Project Zomboid (`ID_USER_PACKET_ENUM`).
pub const ID_USER_PACKET_ENUM: u8 = 0x86;

/// Number of internal `SystemAddress` slots written in PZ RakNet 4.x handshakes.
pub const DEFAULT_INTERNAL_ADDRESS_COUNT: usize = 10;

/// Upper bound on accepted internal `SystemAddress` entries during decode.
pub const MAX_INTERNAL_ADDRESS_COUNT: usize = 20;

/// Maximum accepted `UnconnectedPong` MOTD payload length.
pub const MAX_MOTD_BYTES: usize = 4096;

/// Maximum accepted `OpenConnectionRequest1` packet length.
pub const MAX_OPEN_REQUEST_1_BYTES: usize = 4096;

pub const ID_CONNECTED_PING: u8 = 0x00;
pub const ID_UNCONNECTED_PING: u8 = 0x01;
pub const ID_UNCONNECTED_PING_OPEN: u8 = 0x02;
pub const ID_CONNECTED_PONG: u8 = 0x03;
pub const ID_DETECT_LOST_CONNECTIONS: u8 = 0x04;
pub const ID_OPEN_CONNECTION_REQUEST_1: u8 = 0x05;
pub const ID_OPEN_CONNECTION_REPLY_1: u8 = 0x06;
pub const ID_OPEN_CONNECTION_REQUEST_2: u8 = 0x07;
pub const ID_OPEN_CONNECTION_REPLY_2: u8 = 0x08;
pub const ID_CONNECTION_REQUEST: u8 = 0x09;
pub const ID_CONNECTION_REQUEST_ACCEPTED: u8 = 0x10;
pub const ID_NEW_INCOMING_CONNECTION: u8 = 0x13;
pub const ID_NO_FREE_INCOMING_CONNECTIONS: u8 = 0x14;
pub const ID_DISCONNECTION_NOTIFICATION: u8 = 0x15;
pub const ID_INCOMPATIBLE_PROTOCOL_VERSION: u8 = 0x19;
pub const ID_UNCONNECTED_PONG: u8 = 0x1C;

const AF_INET6_WIRE: u16 = 23;

/// Offline RakNet 4.x packet (datagram header `< 0x80`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OfflinePacket {
    UnconnectedPing(UnconnectedPing),
    UnconnectedPong(UnconnectedPong),
    OpenConnectionRequest1(OpenConnectionRequest1),
    OpenConnectionReply1(OpenConnectionReply1),
    OpenConnectionRequest2(OpenConnectionRequest2),
    OpenConnectionReply2(OpenConnectionReply2),
    IncompatibleProtocolVersion(IncompatibleProtocolVersion),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnconnectedPing {
    pub time_ms: i64,
    pub client_guid: u64,
    pub open_connections_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnconnectedPong {
    pub time_ms: i64,
    pub server_guid: u64,
    pub motd: Bytes,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConnectionRequest1 {
    pub protocol_version: u8,
    pub mtu_size: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConnectionReply1 {
    pub server_guid: u64,
    pub use_security: bool,
    pub mtu_size: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConnectionRequest2 {
    pub server_address: SocketAddr,
    pub mtu_size: u16,
    pub client_guid: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConnectionReply2 {
    pub server_guid: u64,
    pub client_address: SocketAddr,
    pub mtu_size: u16,
    pub use_encryption: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncompatibleProtocolVersion {
    pub protocol_version: u8,
    pub server_guid: u64,
}

impl OfflinePacket {
    /// Returns a concise protocol label for diagnostics and capture inspection.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::UnconnectedPing(_) => "UnconnectedPing",
            Self::UnconnectedPong(_) => "UnconnectedPong",
            Self::OpenConnectionRequest1(_) => "OpenConnectionRequest1",
            Self::OpenConnectionReply1(_) => "OpenConnectionReply1",
            Self::OpenConnectionRequest2(_) => "OpenConnectionRequest2",
            Self::OpenConnectionReply2(_) => "OpenConnectionReply2",
            Self::IncompatibleProtocolVersion(_) => "IncompatibleProtocolVersion",
        }
    }

    /// Decodes a known offline RakNet packet.
    ///
    /// Returns `Ok(None)` when the packet ID is not a recognized offline packet.
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, RakNetError> {
        let Some(&id) = bytes.first() else {
            return Err(RakNetError::MalformedPacket);
        };
        match id {
            ID_UNCONNECTED_PING | ID_UNCONNECTED_PING_OPEN => {
                if bytes.len() < 33 {
                    return Err(RakNetError::MalformedPacket);
                }
                let time_ms = read_i64_be(bytes, 1)?;
                verify_magic(bytes, 9)?;
                let client_guid = read_u64_be(bytes, 25)?;
                Ok(Some(Self::UnconnectedPing(UnconnectedPing {
                    time_ms,
                    client_guid,
                    open_connections_only: id == ID_UNCONNECTED_PING_OPEN,
                })))
            }
            ID_UNCONNECTED_PONG => {
                if bytes.len() < 33 {
                    return Err(RakNetError::MalformedPacket);
                }
                let time_ms = read_i64_be(bytes, 1)?;
                let server_guid = read_u64_be(bytes, 9)?;
                verify_magic(bytes, 17)?;
                let motd = if bytes.len() == 33 {
                    Bytes::new()
                } else {
                    if bytes.len() < 35 {
                        return Err(RakNetError::MalformedPacket);
                    }
                    let motd_len = usize::from(read_u16_be(bytes, 33)?);
                    if motd_len > MAX_MOTD_BYTES {
                        return Err(RakNetError::PacketTooLarge);
                    }
                    let end = 35usize
                        .checked_add(motd_len)
                        .ok_or(RakNetError::MalformedPacket)?;
                    let motd_slice = bytes.get(35..end).ok_or(RakNetError::MalformedPacket)?;
                    Bytes::copy_from_slice(motd_slice)
                };
                Ok(Some(Self::UnconnectedPong(UnconnectedPong {
                    time_ms,
                    server_guid,
                    motd,
                })))
            }
            ID_OPEN_CONNECTION_REQUEST_1 => {
                if bytes.len() < 18 {
                    return Err(RakNetError::MalformedPacket);
                }
                if bytes.len() > MAX_OPEN_REQUEST_1_BYTES {
                    return Err(RakNetError::PacketTooLarge);
                }
                verify_magic(bytes, 1)?;
                let protocol_version = *bytes.get(17).ok_or(RakNetError::MalformedPacket)?;
                let mtu_size =
                    u16::try_from(bytes.len()).map_err(|_| RakNetError::PacketTooLarge)?;
                Ok(Some(Self::OpenConnectionRequest1(OpenConnectionRequest1 {
                    protocol_version,
                    mtu_size,
                })))
            }
            ID_OPEN_CONNECTION_REPLY_1 => {
                if bytes.len() < 28 {
                    return Err(RakNetError::MalformedPacket);
                }
                verify_magic(bytes, 1)?;
                let server_guid = read_u64_be(bytes, 17)?;
                let use_security = *bytes.get(25).ok_or(RakNetError::MalformedPacket)? != 0;
                let mtu_size = read_u16_be(bytes, 26)?;
                Ok(Some(Self::OpenConnectionReply1(OpenConnectionReply1 {
                    server_guid,
                    use_security,
                    mtu_size,
                })))
            }
            ID_OPEN_CONNECTION_REQUEST_2 => {
                if bytes.len() < 17 {
                    return Err(RakNetError::MalformedPacket);
                }
                verify_magic(bytes, 1)?;
                let (server_address, cursor) = decode_system_address(bytes, 17)?;
                let mtu_size = read_u16_be(bytes, cursor)?;
                let client_guid = read_u64_be(
                    bytes,
                    cursor.checked_add(2).ok_or(RakNetError::MalformedPacket)?,
                )?;
                Ok(Some(Self::OpenConnectionRequest2(OpenConnectionRequest2 {
                    server_address,
                    mtu_size,
                    client_guid,
                })))
            }
            ID_OPEN_CONNECTION_REPLY_2 => {
                if bytes.len() < 25 {
                    return Err(RakNetError::MalformedPacket);
                }
                verify_magic(bytes, 1)?;
                let server_guid = read_u64_be(bytes, 17)?;
                let (client_address, cursor) = decode_system_address(bytes, 25)?;
                let mtu_size = read_u16_be(bytes, cursor)?;
                let enc_idx = cursor.checked_add(2).ok_or(RakNetError::MalformedPacket)?;
                let use_encryption = *bytes.get(enc_idx).ok_or(RakNetError::MalformedPacket)? != 0;
                Ok(Some(Self::OpenConnectionReply2(OpenConnectionReply2 {
                    server_guid,
                    client_address,
                    mtu_size,
                    use_encryption,
                })))
            }
            ID_INCOMPATIBLE_PROTOCOL_VERSION => {
                if bytes.len() < 26 {
                    return Err(RakNetError::MalformedPacket);
                }
                let protocol_version = *bytes.get(1).ok_or(RakNetError::MalformedPacket)?;
                verify_magic(bytes, 2)?;
                let server_guid = read_u64_be(bytes, 18)?;
                Ok(Some(Self::IncompatibleProtocolVersion(
                    IncompatibleProtocolVersion {
                        protocol_version,
                        server_guid,
                    },
                )))
            }
            _ => Ok(None),
        }
    }

    /// Encodes an offline packet to wire bytes.
    pub fn encode(&self) -> Result<Bytes, RakNetError> {
        match self {
            Self::UnconnectedPing(ping) => {
                let mut out = BytesMut::with_capacity(33);
                out.put_u8(if ping.open_connections_only {
                    ID_UNCONNECTED_PING_OPEN
                } else {
                    ID_UNCONNECTED_PING
                });
                out.put_i64(ping.time_ms);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u64(ping.client_guid);
                Ok(out.freeze())
            }
            Self::UnconnectedPong(pong) => {
                if pong.motd.len() > MAX_MOTD_BYTES {
                    return Err(RakNetError::PacketTooLarge);
                }
                if pong.motd.is_empty() {
                    let mut out = BytesMut::with_capacity(33);
                    out.put_u8(ID_UNCONNECTED_PONG);
                    out.put_i64(pong.time_ms);
                    out.put_u64(pong.server_guid);
                    out.put_slice(&OFFLINE_MAGIC);
                    return Ok(out.freeze());
                }
                let motd_len =
                    u16::try_from(pong.motd.len()).map_err(|_| RakNetError::PacketTooLarge)?;
                let mut out = BytesMut::with_capacity(35 + pong.motd.len());
                out.put_u8(ID_UNCONNECTED_PONG);
                out.put_i64(pong.time_ms);
                out.put_u64(pong.server_guid);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u16(motd_len);
                out.put_slice(&pong.motd);
                Ok(out.freeze())
            }
            Self::OpenConnectionRequest1(req) => {
                let total = usize::from(req.mtu_size).max(18);
                if total > MAX_OPEN_REQUEST_1_BYTES {
                    return Err(RakNetError::PacketTooLarge);
                }
                let mut out = BytesMut::with_capacity(total);
                out.put_u8(ID_OPEN_CONNECTION_REQUEST_1);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u8(req.protocol_version);
                out.put_bytes(0, total - 18);
                Ok(out.freeze())
            }
            Self::OpenConnectionReply1(reply) => {
                let mut out = BytesMut::with_capacity(28);
                out.put_u8(ID_OPEN_CONNECTION_REPLY_1);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u64(reply.server_guid);
                out.put_u8(u8::from(reply.use_security));
                out.put_u16(reply.mtu_size);
                Ok(out.freeze())
            }
            Self::OpenConnectionRequest2(req) => {
                let mut out = BytesMut::with_capacity(56);
                out.put_u8(ID_OPEN_CONNECTION_REQUEST_2);
                out.put_slice(&OFFLINE_MAGIC);
                encode_system_address(&mut out, req.server_address);
                out.put_u16(req.mtu_size);
                out.put_u64(req.client_guid);
                Ok(out.freeze())
            }
            Self::OpenConnectionReply2(reply) => {
                let mut out = BytesMut::with_capacity(57);
                out.put_u8(ID_OPEN_CONNECTION_REPLY_2);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u64(reply.server_guid);
                encode_system_address(&mut out, reply.client_address);
                out.put_u16(reply.mtu_size);
                out.put_u8(u8::from(reply.use_encryption));
                Ok(out.freeze())
            }
            Self::IncompatibleProtocolVersion(incompat) => {
                let mut out = BytesMut::with_capacity(26);
                out.put_u8(ID_INCOMPATIBLE_PROTOCOL_VERSION);
                out.put_u8(incompat.protocol_version);
                out.put_slice(&OFFLINE_MAGIC);
                out.put_u64(incompat.server_guid);
                Ok(out.freeze())
            }
        }
    }
}

/// Encodes `ID_NO_FREE_INCOMING_CONNECTIONS` (`0x14`) offline rejection datagram.
#[must_use]
pub fn encode_no_free_incoming_connections(server_guid: u64) -> Bytes {
    let mut out = BytesMut::with_capacity(25);
    out.put_u8(ID_NO_FREE_INCOMING_CONNECTIONS);
    out.put_slice(&OFFLINE_MAGIC);
    out.put_u64(server_guid);
    out.freeze()
}

/// Connected RakNet 4.x control packet carried inside an encapsulated frame payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectedControlPacket {
    ConnectedPing {
        ping_time: i64,
    },
    ConnectedPong {
        ping_time: i64,
        pong_time: i64,
    },
    DetectLostConnections,
    ConnectionRequest {
        client_guid: u64,
        request_time: i64,
        use_security: bool,
    },
    ConnectionRequestAccepted {
        client_address: SocketAddr,
        system_index: u16,
        internal_addresses: Vec<SocketAddr>,
        request_time: i64,
        reply_time: i64,
    },
    NewIncomingConnection {
        server_address: SocketAddr,
        internal_addresses: Vec<SocketAddr>,
        request_time: i64,
        reply_time: i64,
    },
    DisconnectionNotification,
}

impl ConnectedControlPacket {
    /// Returns a concise protocol label for diagnostics and capture inspection.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        match self {
            Self::ConnectedPing { .. } => "ConnectedPing",
            Self::ConnectedPong { .. } => "ConnectedPong",
            Self::DetectLostConnections => "DetectLostConnections",
            Self::ConnectionRequest { .. } => "ConnectionRequest",
            Self::ConnectionRequestAccepted { .. } => "ConnectionRequestAccepted",
            Self::NewIncomingConnection { .. } => "NewIncomingConnection",
            Self::DisconnectionNotification => "DisconnectionNotification",
        }
    }

    /// Decodes a connected RakNet control packet.
    ///
    /// Returns `Ok(None)` when the first byte is not a connected control packet ID
    /// (for example `0x86` application payloads).
    pub fn decode(bytes: &[u8]) -> Result<Option<Self>, RakNetError> {
        let Some(&id) = bytes.first() else {
            return Err(RakNetError::MalformedPacket);
        };
        match id {
            ID_CONNECTED_PING => {
                if bytes.len() < 9 {
                    return Err(RakNetError::MalformedPacket);
                }
                Ok(Some(Self::ConnectedPing {
                    ping_time: read_i64_be(bytes, 1)?,
                }))
            }
            ID_CONNECTED_PONG => {
                if bytes.len() < 17 {
                    return Err(RakNetError::MalformedPacket);
                }
                Ok(Some(Self::ConnectedPong {
                    ping_time: read_i64_be(bytes, 1)?,
                    pong_time: read_i64_be(bytes, 9)?,
                }))
            }
            ID_DETECT_LOST_CONNECTIONS => Ok(Some(Self::DetectLostConnections)),
            ID_CONNECTION_REQUEST => {
                if bytes.len() < 18 {
                    return Err(RakNetError::MalformedPacket);
                }
                let client_guid = read_u64_be(bytes, 1)?;
                let request_time = read_i64_be(bytes, 9)?;
                let use_security = *bytes.get(17).ok_or(RakNetError::MalformedPacket)? != 0;
                Ok(Some(Self::ConnectionRequest {
                    client_guid,
                    request_time,
                    use_security,
                }))
            }
            ID_CONNECTION_REQUEST_ACCEPTED => {
                let (client_address, cursor) = decode_system_address(bytes, 1)?;
                let system_index = read_u16_be(bytes, cursor)?;
                let internal_start = cursor.checked_add(2).ok_or(RakNetError::MalformedPacket)?;
                let (internal_addresses, ts_cursor) =
                    decode_internal_addresses(bytes, internal_start)?;
                let request_time = read_i64_be(bytes, ts_cursor)?;
                let reply_time = read_i64_be(
                    bytes,
                    ts_cursor
                        .checked_add(8)
                        .ok_or(RakNetError::MalformedPacket)?,
                )?;
                Ok(Some(Self::ConnectionRequestAccepted {
                    client_address,
                    system_index,
                    internal_addresses,
                    request_time,
                    reply_time,
                }))
            }
            ID_NEW_INCOMING_CONNECTION => {
                let (server_address, cursor) = decode_system_address(bytes, 1)?;
                let (internal_addresses, ts_cursor) = decode_internal_addresses(bytes, cursor)?;
                let request_time = read_i64_be(bytes, ts_cursor)?;
                let reply_time = read_i64_be(
                    bytes,
                    ts_cursor
                        .checked_add(8)
                        .ok_or(RakNetError::MalformedPacket)?,
                )?;
                Ok(Some(Self::NewIncomingConnection {
                    server_address,
                    internal_addresses,
                    request_time,
                    reply_time,
                }))
            }
            ID_DISCONNECTION_NOTIFICATION => Ok(Some(Self::DisconnectionNotification)),
            _ => Ok(None),
        }
    }

    /// Encodes a connected control packet to wire bytes.
    pub fn encode(&self) -> Result<Bytes, RakNetError> {
        match self {
            Self::ConnectedPing { ping_time } => {
                let mut out = BytesMut::with_capacity(9);
                out.put_u8(ID_CONNECTED_PING);
                out.put_i64(*ping_time);
                Ok(out.freeze())
            }
            Self::ConnectedPong {
                ping_time,
                pong_time,
            } => {
                let mut out = BytesMut::with_capacity(17);
                out.put_u8(ID_CONNECTED_PONG);
                out.put_i64(*ping_time);
                out.put_i64(*pong_time);
                Ok(out.freeze())
            }
            Self::DetectLostConnections => Ok(Bytes::from_static(&[ID_DETECT_LOST_CONNECTIONS])),
            Self::ConnectionRequest {
                client_guid,
                request_time,
                use_security,
            } => {
                let mut out = BytesMut::with_capacity(18);
                out.put_u8(ID_CONNECTION_REQUEST);
                out.put_u64(*client_guid);
                out.put_i64(*request_time);
                out.put_u8(u8::from(*use_security));
                Ok(out.freeze())
            }
            Self::ConnectionRequestAccepted {
                client_address,
                system_index,
                internal_addresses,
                request_time,
                reply_time,
            } => {
                let count = if internal_addresses.is_empty() {
                    DEFAULT_INTERNAL_ADDRESS_COUNT
                } else {
                    internal_addresses.len()
                };
                if count > MAX_INTERNAL_ADDRESS_COUNT {
                    return Err(RakNetError::PacketTooLarge);
                }
                let mut out = BytesMut::with_capacity(1 + 29 + 2 + count * 7 + 16);
                out.put_u8(ID_CONNECTION_REQUEST_ACCEPTED);
                encode_system_address(&mut out, *client_address);
                out.put_u16(*system_index);
                encode_internal_addresses(&mut out, internal_addresses);
                out.put_i64(*request_time);
                out.put_i64(*reply_time);
                Ok(out.freeze())
            }
            Self::NewIncomingConnection {
                server_address,
                internal_addresses,
                request_time,
                reply_time,
            } => {
                let count = if internal_addresses.is_empty() {
                    DEFAULT_INTERNAL_ADDRESS_COUNT
                } else {
                    internal_addresses.len()
                };
                if count > MAX_INTERNAL_ADDRESS_COUNT {
                    return Err(RakNetError::PacketTooLarge);
                }
                let mut out = BytesMut::with_capacity(1 + 29 + count * 7 + 16);
                out.put_u8(ID_NEW_INCOMING_CONNECTION);
                encode_system_address(&mut out, *server_address);
                encode_internal_addresses(&mut out, internal_addresses);
                out.put_i64(*request_time);
                out.put_i64(*reply_time);
                Ok(out.freeze())
            }
            Self::DisconnectionNotification => {
                Ok(Bytes::from_static(&[ID_DISCONNECTION_NOTIFICATION]))
            }
        }
    }
}

/// Encodes a RakNet `SystemAddress` (IPv4 uses inverted octets; IPv6 uses 29-byte sockaddr layout).
pub fn encode_system_address(out: &mut BytesMut, addr: SocketAddr) {
    match addr {
        SocketAddr::V4(v4) => {
            out.put_u8(4);
            for octet in v4.ip().octets() {
                out.put_u8(!octet);
            }
            out.put_u16(v4.port());
        }
        SocketAddr::V6(v6) => {
            out.put_u8(6);
            out.put_u16_le(AF_INET6_WIRE);
            out.put_u16(v6.port());
            out.put_u32(v6.flowinfo());
            out.put_slice(&v6.ip().octets());
            out.put_u32(v6.scope_id());
        }
    }
}

/// Decodes a RakNet `SystemAddress` (supports IPv4 and IPv6 without panicking).
pub fn decode_system_address(
    bytes: &[u8],
    offset: usize,
) -> Result<(SocketAddr, usize), RakNetError> {
    let version = *bytes.get(offset).ok_or(RakNetError::MalformedPacket)?;
    match version {
        4 => {
            let end = offset.checked_add(7).ok_or(RakNetError::MalformedPacket)?;
            let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
            let b1 = *slice.get(1).ok_or(RakNetError::MalformedPacket)?;
            let b2 = *slice.get(2).ok_or(RakNetError::MalformedPacket)?;
            let b3 = *slice.get(3).ok_or(RakNetError::MalformedPacket)?;
            let b4 = *slice.get(4).ok_or(RakNetError::MalformedPacket)?;
            let ip = Ipv4Addr::new(!b1, !b2, !b3, !b4);
            let port = read_u16_be(slice, 5)?;
            Ok((SocketAddr::V4(SocketAddrV4::new(ip, port)), end))
        }
        6 => {
            let end = offset.checked_add(29).ok_or(RakNetError::MalformedPacket)?;
            let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
            let port = read_u16_be(slice, 3)?;
            let flowinfo = read_u32_be(slice, 5)?;
            let octets_slice = slice.get(9..25).ok_or(RakNetError::MalformedPacket)?;
            let octets: [u8; 16] = octets_slice
                .try_into()
                .map_err(|_| RakNetError::MalformedPacket)?;
            let scope_id = read_u32_be(slice, 25)?;
            Ok((
                SocketAddr::V6(SocketAddrV6::new(
                    Ipv6Addr::from(octets),
                    port,
                    flowinfo,
                    scope_id,
                )),
                end,
            ))
        }
        _ => Err(RakNetError::MalformedPacket),
    }
}

/// Returns default placeholder internal addresses (`10` unspecified IPv4 slots).
#[must_use]
pub fn default_internal_addresses() -> Vec<SocketAddr> {
    vec![SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0); DEFAULT_INTERNAL_ADDRESS_COUNT]
}

fn encode_internal_addresses(out: &mut BytesMut, addresses: &[SocketAddr]) {
    if addresses.is_empty() {
        let placeholder = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        for _ in 0..DEFAULT_INTERNAL_ADDRESS_COUNT {
            encode_system_address(out, placeholder);
        }
    } else {
        for &addr in addresses {
            encode_system_address(out, addr);
        }
    }
}

fn decode_internal_addresses(
    bytes: &[u8],
    start: usize,
) -> Result<(Vec<SocketAddr>, usize), RakNetError> {
    let mut cursor = start;
    let mut addresses = Vec::with_capacity(DEFAULT_INTERNAL_ADDRESS_COUNT);

    while bytes.len().saturating_sub(cursor) > 16 {
        if addresses.len() >= MAX_INTERNAL_ADDRESS_COUNT {
            return Err(RakNetError::MalformedPacket);
        }
        let (addr, next) = decode_system_address(bytes, cursor)?;
        addresses.push(addr);
        cursor = next;
    }

    if addresses.is_empty() || bytes.len().saturating_sub(cursor) != 16 {
        return Err(RakNetError::MalformedPacket);
    }

    Ok((addresses, cursor))
}

fn verify_magic(bytes: &[u8], offset: usize) -> Result<(), RakNetError> {
    let end = offset.checked_add(16).ok_or(RakNetError::MalformedPacket)?;
    let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
    if slice == OFFLINE_MAGIC {
        Ok(())
    } else {
        Err(RakNetError::MalformedPacket)
    }
}

pub(crate) fn read_u16_be(bytes: &[u8], offset: usize) -> Result<u16, RakNetError> {
    let end = offset.checked_add(2).ok_or(RakNetError::MalformedPacket)?;
    let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
    let arr: [u8; 2] = slice.try_into().map_err(|_| RakNetError::MalformedPacket)?;
    Ok(u16::from_be_bytes(arr))
}

pub(crate) fn read_u32_be(bytes: &[u8], offset: usize) -> Result<u32, RakNetError> {
    let end = offset.checked_add(4).ok_or(RakNetError::MalformedPacket)?;
    let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
    let arr: [u8; 4] = slice.try_into().map_err(|_| RakNetError::MalformedPacket)?;
    Ok(u32::from_be_bytes(arr))
}

fn read_u64_be(bytes: &[u8], offset: usize) -> Result<u64, RakNetError> {
    let end = offset.checked_add(8).ok_or(RakNetError::MalformedPacket)?;
    let slice = bytes.get(offset..end).ok_or(RakNetError::MalformedPacket)?;
    let arr: [u8; 8] = slice.try_into().map_err(|_| RakNetError::MalformedPacket)?;
    Ok(u64::from_be_bytes(arr))
}

fn read_i64_be(bytes: &[u8], offset: usize) -> Result<i64, RakNetError> {
    read_u64_be(bytes, offset).map(|value| value as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_packets_roundtrip() {
        let addr_v4: SocketAddr = "127.0.0.1:16261".parse().unwrap();
        let addr_v6: SocketAddr = "[2001:db8::1]:16261".parse().unwrap();

        let cases = vec![
            OfflinePacket::UnconnectedPing(UnconnectedPing {
                time_ms: 123_456,
                client_guid: 0x0102_0304_0506_0708,
                open_connections_only: false,
            }),
            OfflinePacket::UnconnectedPing(UnconnectedPing {
                time_ms: 654_321,
                client_guid: 0x1122_3344_5566_7788,
                open_connections_only: true,
            }),
            OfflinePacket::UnconnectedPong(UnconnectedPong {
                time_ms: 123_456,
                server_guid: 0xCAFE_BABE_DEAD_BEEF,
                motd: Bytes::from_static(b"Barricade 42.23"),
            }),
            OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                mtu_size: 1200,
            }),
            OfflinePacket::OpenConnectionReply1(OpenConnectionReply1 {
                server_guid: 0xCAFE_BABE_DEAD_BEEF,
                use_security: false,
                mtu_size: 1200,
            }),
            OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
                server_address: addr_v4,
                mtu_size: 1200,
                client_guid: 0x0102_0304_0506_0708,
            }),
            OfflinePacket::OpenConnectionRequest2(OpenConnectionRequest2 {
                server_address: addr_v6,
                mtu_size: 1200,
                client_guid: 0x0102_0304_0506_0708,
            }),
            OfflinePacket::OpenConnectionReply2(OpenConnectionReply2 {
                server_guid: 0xCAFE_BABE_DEAD_BEEF,
                client_address: addr_v4,
                mtu_size: 1200,
                use_encryption: false,
            }),
            OfflinePacket::IncompatibleProtocolVersion(IncompatibleProtocolVersion {
                protocol_version: DEFAULT_PROTOCOL_VERSION,
                server_guid: 0xCAFE_BABE_DEAD_BEEF,
            }),
        ];

        for pkt in cases {
            let encoded = pkt.encode().unwrap();
            let decoded = OfflinePacket::decode(&encoded).unwrap();
            assert_eq!(decoded, Some(pkt));
        }
    }

    #[test]
    fn offline_packets_reject_malformed_and_truncated() {
        assert!(OfflinePacket::decode(&[]).is_err());

        // Bad magic in UnconnectedPing
        let mut ping = OfflinePacket::UnconnectedPing(UnconnectedPing {
            time_ms: 1,
            client_guid: 2,
            open_connections_only: false,
        })
        .encode()
        .unwrap()
        .to_vec();
        ping[12] ^= 0xFF;
        assert!(matches!(
            OfflinePacket::decode(&ping),
            Err(RakNetError::MalformedPacket)
        ));

        // Truncated OpenConnectionRequest1
        let req1 = OfflinePacket::OpenConnectionRequest1(OpenConnectionRequest1 {
            protocol_version: 6,
            mtu_size: 500,
        })
        .encode()
        .unwrap();
        assert!(matches!(
            OfflinePacket::decode(&req1[..17]),
            Err(RakNetError::MalformedPacket)
        ));

        // Truncated OpenConnectionReply2
        let rep2 = OfflinePacket::OpenConnectionReply2(OpenConnectionReply2 {
            server_guid: 99,
            client_address: "127.0.0.1:40000".parse().unwrap(),
            mtu_size: 1200,
            use_encryption: false,
        })
        .encode()
        .unwrap();
        for cut in 1..rep2.len() {
            assert!(OfflinePacket::decode(&rep2[..cut]).is_err());
        }

        // Unsupported IP version in SystemAddress
        let mut buf = BytesMut::new();
        buf.put_u8(99);
        buf.put_bytes(0, 10);
        assert!(decode_system_address(&buf, 0).is_err());
    }

    #[test]
    fn connected_control_packets_roundtrip() {
        let addr_v4: SocketAddr = "127.0.0.1:16261".parse().unwrap();
        let internal = default_internal_addresses();

        let cases = vec![
            ConnectedControlPacket::ConnectedPing { ping_time: 1000 },
            ConnectedControlPacket::ConnectedPong {
                ping_time: 1000,
                pong_time: 1005,
            },
            ConnectedControlPacket::DetectLostConnections,
            ConnectedControlPacket::ConnectionRequest {
                client_guid: 0xDEAD_BEEF,
                request_time: 42_000,
                use_security: false,
            },
            ConnectedControlPacket::ConnectionRequestAccepted {
                client_address: addr_v4,
                system_index: 1,
                internal_addresses: internal.clone(),
                request_time: 42_000,
                reply_time: 42_010,
            },
            ConnectedControlPacket::NewIncomingConnection {
                server_address: addr_v4,
                internal_addresses: internal,
                request_time: 42_000,
                reply_time: 42_015,
            },
            ConnectedControlPacket::DisconnectionNotification,
        ];

        for pkt in cases {
            let wire = pkt.encode().unwrap();
            let decoded = ConnectedControlPacket::decode(&wire).unwrap();
            assert_eq!(decoded, Some(pkt));
        }

        // User payload returns Ok(None), including non-0x86 ZNet frames (0x2c, 0x2d).
        assert_eq!(
            ConnectedControlPacket::decode(&[ID_USER_PACKET_ENUM, 0, 1]).unwrap(),
            None
        );
        assert_eq!(
            ConnectedControlPacket::decode(&[0x2C, 0x00, 0x00, 0x00, 0x00]).unwrap(),
            None
        );
        assert_eq!(
            ConnectedControlPacket::decode(&[0x2D, 0x00, 0x00, 0x00, 0x01]).unwrap(),
            None
        );
    }

    #[test]
    fn unconnected_pong_empty_motd_uses_33_byte_b4223_wire_layout() {
        let pong = OfflinePacket::UnconnectedPong(UnconnectedPong {
            time_ms: 1_798_593_276_119,
            server_guid: 0x0560_0033_AE81_A3FE,
            motd: Bytes::new(),
        });
        let encoded = pong.encode().unwrap();
        assert_eq!(encoded.len(), 33);
        assert_eq!(encoded[0], ID_UNCONNECTED_PONG);
        assert_eq!(&encoded[1..9], &1_798_593_276_119i64.to_be_bytes());
        assert_eq!(&encoded[9..17], &0x0560_0033_AE81_A3FEu64.to_be_bytes());
        assert_eq!(&encoded[17..33], &OFFLINE_MAGIC);

        let decoded = OfflinePacket::decode(&encoded).unwrap();
        assert_eq!(decoded, Some(pong.clone()));

        // Legacy 35-byte zero-length MOTD still decodes cleanly to empty MOTD.
        let mut legacy = encoded.to_vec();
        legacy.extend_from_slice(&0u16.to_be_bytes());
        assert_eq!(OfflinePacket::decode(&legacy).unwrap(), Some(pong));

        // 32-byte (truncated magic) and 34-byte (truncated MOTD length) are rejected.
        assert!(matches!(
            OfflinePacket::decode(&encoded[..32]),
            Err(RakNetError::MalformedPacket)
        ));
        let mut trunc_len = encoded.to_vec();
        trunc_len.push(0x00);
        assert!(matches!(
            OfflinePacket::decode(&trunc_len),
            Err(RakNetError::MalformedPacket)
        ));
    }

    #[test]
    fn system_address_ipv4_inverts_octets() {
        let addr: SocketAddr = "192.168.1.42:16261".parse().unwrap();
        let mut buf = BytesMut::new();
        encode_system_address(&mut buf, addr);
        assert_eq!(buf.len(), 7);
        assert_eq!(buf[0], 4);
        assert_eq!(&buf[1..5], &[!192u8, !168u8, !1u8, !42u8]);
        assert_eq!(&buf[5..7], &16261u16.to_be_bytes());
        let (decoded, next) = decode_system_address(&buf, 0).unwrap();
        assert_eq!(decoded, addr);
        assert_eq!(next, 7);
    }
}
