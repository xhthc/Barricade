use super::{ArgVal, TimedAction, find_char, require, write_char_kv};
use crate::packets::{ContainerId, LuaTable};
use crate::{PacketWriter, ProtocolError};

#[derive(Debug, Clone, PartialEq)]
pub struct ForageAction {
    pub character_id: i16,
    pub icon_id: String,
    /// Display metadata only; never used to mint items.
    pub item_type: String,
    pub item_data: LuaTable,
    pub target_container: Option<ContainerId>,
}
pub(super) fn parse(pairs: &[(String, ArgVal)], slot: i16) -> Result<TimedAction, ProtocolError> {
    let character_id = find_char(pairs, slot)?;
    let value = |key| pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v);
    let invalid = || ProtocolError::InvalidField("forage action constructor");
    require(pairs.len() == 5, "forage action arguments")?;
    let Some(ArgVal::Str(icon_id)) = value("iconID") else {
        return Err(invalid());
    };
    let Some(ArgVal::Str(item_type)) = value("itemType") else {
        return Err(invalid());
    };
    let Some(ArgVal::Table(item_data)) = value("itemDataList") else {
        return Err(invalid());
    };
    let target_container = match value("targetContainer") {
        Some(ArgVal::Container(c)) if *c != ContainerId::Undefined => Some(c.clone()),
        Some(ArgVal::Container(_) | ArgVal::Null) => None,
        _ => return Err(invalid()),
    };
    require(
        !icon_id.is_empty() && !item_type.is_empty(),
        "forage icon reference",
    )?;
    Ok(TimedAction::Forage(ForageAction {
        character_id,
        icon_id: icon_id.clone(),
        item_type: item_type.clone(),
        item_data: item_data.clone(),
        target_container,
    }))
}
impl ForageAction {
    pub(super) fn write(&self, w: &mut PacketWriter, slot: u8) -> Result<(), ProtocolError> {
        require(
            self.character_id >= 0
                && !self.icon_id.is_empty()
                && self.icon_id.len() <= super::MAX_NAME
                && !self.item_type.is_empty()
                && self.item_type.len() <= super::MAX_NAME,
            "forage action",
        )?;
        w.write_pz_string_i16("ISForageAction")?;
        w.write_pz_string_i16("")?;
        w.write_u32_be(5);
        write_char_kv(w, self.character_id, slot)?;
        for (key, value) in [("iconID", &self.icon_id), ("itemType", &self.item_type)] {
            w.write_u8(1);
            w.write_pz_string_i16(key)?;
            w.write_u8(1);
            w.write_pz_string_i16(value)?;
        }
        w.write_u8(1);
        w.write_pz_string_i16("itemDataList")?;
        w.write_u8(3);
        super::super::chunks::write_table(w, &self.item_data, 0)?;
        w.write_u8(1);
        w.write_pz_string_i16("targetContainer")?;
        if let Some(target) = &self.target_container {
            w.write_u8(9);
            target.write(w)?;
        } else {
            w.write_u8(27);
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::NetTimedActionPacket;
    #[test]
    fn stock_forage_constructor_roundtrip() {
        let req = NetTimedActionPacket {
            transaction_id: 1,
            player_ref: 0,
            action: TimedAction::Forage(ForageAction {
                character_id: 7,
                icon_id: "icon".into(),
                item_type: "Base.TreeBranch2".into(),
                item_data: Vec::new(),
                target_container: Some(ContainerId::PlayerInventory(7)),
            }),
        };
        let frame = req.encode().unwrap();
        assert_eq!(NetTimedActionPacket::decode(&frame.payload).unwrap(), req);
    }
}
