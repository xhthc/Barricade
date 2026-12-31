//! Stock Build 42.23 forage zone, discovery pool, spot and global data messages.
use super::{
    LuaTable, LuaValue as L, PacketDecode, PacketEncode,
    chunks::{read_table, write_table},
    frame, packet_id, require,
};
use crate::codec::check_limit;
use crate::{GamePacketFrame, PacketReader, PacketWriter, ProtocolError};

const MAX_NAME: usize = 128;

fn name(r: &mut PacketReader<'_>) -> Result<String, ProtocolError> {
    let v = r.read_string_limited(MAX_NAME)?;
    require(!v.is_empty(), "forage string")?;
    Ok(v)
}
fn put(w: &mut PacketWriter, value: &str) -> Result<(), ProtocolError> {
    require(
        !value.is_empty() && value.len() <= MAX_NAME,
        "forage string",
    )?;
    w.write_pz_string_i16(value)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForageRequestZonePacket {
    pub player_slot: i16,
    pub focus: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForageSpotPacket {
    pub player_slot: i16,
    pub icon_id: String,
}

fn read_request(body: &[u8]) -> Result<(i16, String), ProtocolError> {
    let mut r = PacketReader::new(body);
    let slot = r.read_i16_be()?;
    require((0..4).contains(&slot), "forage slot")?;
    let value = name(&mut r)?;
    r.ensure_eof()?;
    Ok((slot, value))
}
fn write_request(
    slot: i16,
    value: &str,
    id: crate::PacketId,
) -> Result<GamePacketFrame, ProtocolError> {
    require((0..4).contains(&slot), "forage slot")?;
    let mut w = PacketWriter::new();
    w.write_i16_be(slot);
    put(&mut w, value)?;
    Ok(frame(id, w))
}

impl PacketDecode for ForageRequestZonePacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        let (player_slot, focus) = read_request(body)?;
        Ok(Self { player_slot, focus })
    }
}
impl PacketEncode for ForageRequestZonePacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        write_request(
            self.player_slot,
            &self.focus,
            packet_id::FORAGE_REQUEST_ZONE,
        )
    }
}
impl PacketDecode for ForageSpotPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        let (player_slot, icon_id) = read_request(body)?;
        Ok(Self {
            player_slot,
            icon_id,
        })
    }
}
impl PacketEncode for ForageSpotPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        write_request(self.player_slot, &self.icon_id, packet_id::FORAGE_SPOT)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForageIcon {
    pub id: String,
    pub x: i32,
    pub y: i32,
    pub z: i8,
    pub item_type: String,
    pub category: String,
    pub count: u8,
}
impl ForageIcon {
    fn table(&self) -> Result<L, ProtocolError> {
        require(
            !self.id.is_empty()
                && self.id.len() <= MAX_NAME
                && !self.item_type.is_empty()
                && self.item_type.len() <= MAX_NAME
                && !self.category.is_empty()
                && self.category.len() <= MAX_NAME
                && self.z == 0
                && (1..=16).contains(&self.count),
            "forage icon",
        )?;
        Ok(L::Table(vec![
            (L::String("x".into()), L::Number(f64::from(self.x))),
            (L::String("y".into()), L::Number(f64::from(self.y))),
            (L::String("z".into()), L::Number(f64::from(self.z))),
            (
                L::String("itemType".into()),
                L::String(self.item_type.clone()),
            ),
            (
                L::String("catName".into()),
                L::String(self.category.clone()),
            ),
            (L::String("count".into()), L::Number(f64::from(self.count))),
        ]))
    }
    fn from_table(id: String, table: LuaTable) -> Result<Self, ProtocolError> {
        let field = |key: &str| {
            table
                .iter()
                .find_map(|(k, v)| matches!(k,L::String(s) if s==key).then_some(v))
        };
        let number = |key| match field(key) {
            Some(L::Number(n))
                if n.fract() == 0.0 && *n >= f64::from(i32::MIN) && *n <= f64::from(i32::MAX) =>
            {
                Ok(*n as i32)
            }
            _ => Err(ProtocolError::InvalidField("forage numeric field")),
        };
        let string = |key| match field(key) {
            Some(L::String(s)) => Ok(s.clone()),
            _ => Err(ProtocolError::InvalidField("forage text field")),
        };
        let icon = Self {
            id,
            x: number("x")?,
            y: number("y")?,
            z: i8::try_from(number("z")?).map_err(|_| ProtocolError::InvalidField("forage z"))?,
            item_type: string("itemType")?,
            category: string("catName")?,
            count: u8::try_from(number("count")?)
                .map_err(|_| ProtocolError::InvalidField("forage count"))?,
        };
        icon.table()?;
        Ok(icon)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForagePoolPacket {
    pub player_id: i16,
    pub zone_id: String,
    pub icons: Vec<ForageIcon>,
}
impl PacketDecode for ForagePoolPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("forage pool", body.len(), 65536)?;
        let mut r = PacketReader::new(body);
        let player_id = r.read_i16_be()?;
        require(player_id >= 0, "forage player")?;
        let zone_id = name(&mut r)?;
        let mut icons = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for (k, v) in read_table(&mut r, 0)? {
            let (L::String(id), L::Table(t)) = (k, v) else {
                return Err(ProtocolError::InvalidField("forage pool entry"));
            };
            require(seen.insert(id.clone()), "duplicate forage icon")?;
            icons.push(ForageIcon::from_table(id, t)?);
        }
        r.ensure_eof()?;
        Ok(Self {
            player_id,
            zone_id,
            icons,
        })
    }
}
impl PacketEncode for ForagePoolPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.player_id >= 0, "forage player")?;
        let mut w = PacketWriter::new();
        w.write_i16_be(self.player_id);
        put(&mut w, &self.zone_id)?;
        let table = self
            .icons
            .iter()
            .map(|icon| Ok((L::String(icon.id.clone()), icon.table()?)))
            .collect::<Result<LuaTable, ProtocolError>>()?;
        write_table(&mut w, &table, 0)?;
        Ok(frame(packet_id::FORAGE_POOL, w))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GlobalModDataRequestPacket {
    pub tag: String,
}
impl PacketDecode for GlobalModDataRequestPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        let mut r = PacketReader::new(body);
        let tag = name(&mut r)?;
        r.ensure_eof()?;
        Ok(Self { tag })
    }
}
impl PacketEncode for GlobalModDataRequestPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        put(&mut w, &self.tag)?;
        Ok(frame(packet_id::GLOBAL_MOD_DATA_REQUEST, w))
    }
}
#[derive(Debug, Clone, PartialEq)]
pub struct GlobalModDataPacket {
    pub tag: String,
    pub data: Option<LuaTable>,
}
impl PacketDecode for GlobalModDataPacket {
    fn decode(body: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("global mod data", body.len(), 65536)?;
        let mut r = PacketReader::new(body);
        let tag = name(&mut r)?;
        let data = if r.read_bool()? {
            Some(read_table(&mut r, 0)?)
        } else {
            None
        };
        r.ensure_eof()?;
        Ok(Self { tag, data })
    }
}
impl PacketEncode for GlobalModDataPacket {
    fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        let mut w = PacketWriter::new();
        put(&mut w, &self.tag)?;
        w.write_bool(self.data.is_some());
        if let Some(data) = &self.data {
            write_table(&mut w, data, 0)?;
        }
        Ok(frame(packet_id::GLOBAL_MOD_DATA, w))
    }
}

/// Foraging legacy RPC uses bounded TableNetworkUtils primitive table tags, not the
/// richer timed-action constructor tags. It never gives ownership to client tables.
#[derive(Debug, Clone, PartialEq)]
pub struct ForageLuaCommandPacket {
    pub module: String,
    pub command: String,
    pub args: Option<LuaTable>,
}
impl ForageLuaCommandPacket {
    pub fn decode_args(module: &str, mut r: PacketReader<'_>) -> Result<Self, ProtocolError> {
        require(matches!(module, "forageData" | "foraging"), "forage module")?;
        let command = name(&mut r)?;
        let args = if r.read_bool()? {
            Some(read_table(&mut r, 0)?)
        } else {
            None
        };
        r.ensure_eof()?;
        Ok(Self {
            module: module.into(),
            command,
            args,
        })
    }
    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(
            matches!(self.module.as_str(), "forageData" | "foraging"),
            "forage module",
        )?;
        let mut w = PacketWriter::new();
        put(&mut w, &self.module)?;
        put(&mut w, &self.command)?;
        w.write_bool(self.args.is_some());
        if let Some(args) = &self.args {
            write_table(&mut w, args, 0)?;
        }
        Ok(frame(packet_id::CLIENT_COMMAND, w))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_forage_utf_and_pool_kahlua_layout() {
        let req = ForageRequestZonePacket {
            player_slot: 0,
            focus: "None".into(),
        };
        let frame = req.encode().unwrap();
        assert_eq!(&frame.payload[..], &[0, 0, 0, 4, b'N', b'o', b'n', b'e']);
        assert_eq!(
            ForageRequestZonePacket::decode(&frame.payload).unwrap(),
            req
        );
        let pool = ForagePoolPacket {
            player_id: 3,
            zone_id: "z".into(),
            icons: vec![ForageIcon {
                id: "i".into(),
                x: 7,
                y: 8,
                z: 0,
                item_type: "Base.TreeBranch2".into(),
                category: "Firewood".into(),
                count: 1,
            }],
        };
        let frame = pool.encode().unwrap();
        assert_eq!(&frame.payload[..9], &[0, 3, 0, 1, b'z', 0, 0, 0, 1]);
        assert_eq!(ForagePoolPacket::decode(&frame.payload).unwrap(), pool);
        for n in 0..frame.payload.len() {
            assert!(ForagePoolPacket::decode(&frame.payload[..n]).is_err());
        }
        let mod_data = GlobalModDataPacket {
            tag: "forageData".into(),
            data: Some(Vec::new()),
        };
        assert_eq!(
            GlobalModDataPacket::decode(&mod_data.encode().unwrap().payload).unwrap(),
            mod_data
        );
    }
}
