//! Build 42 handcraft action arguments. Lists contain a tag for each element.
use super::{ContainerId, PacketReader, PacketWriter, ProtocolError, require, write_char_kv};
use crate::{
    GamePacketFrame,
    packets::{LuaValue, chunks::write_table, frame, packet_id},
};
use std::collections::{BTreeMap, HashSet};

type Result<T> = std::result::Result<T, ProtocolError>;
type ItemRef = (ContainerId, i32);
const MAX_ITEMS: usize = 96;

#[derive(Debug, Clone, PartialEq)]
pub struct HandcraftAction {
    pub character_id: i16,
    pub recipe: String,
    pub containers: Vec<ContainerId>,
    pub items: Vec<(ContainerId, i32)>,
    pub manual: BTreeMap<u8, Vec<(ContainerId, i32)>>,
    pub variable_ratio: f64,
    pub eat_percentage: f64,
}

impl HandcraftAction {
    fn validate(&self, slot: i16) -> Result<()> {
        require(
            (0..4).contains(&slot)
                && self.character_id >= 0
                && !self.recipe.is_empty()
                && self.recipe.len() <= 128
                && self.containers.len() <= 64
                && self.manual.len() <= 32,
            "craft header",
        )?;
        require(
            (0.0..=1.0).contains(&self.variable_ratio)
                && matches!(self.eat_percentage, 0.0 | 25.0 | 50.0 | 100.0),
            "craft fraction",
        )
    }

    /// Ask the owning client to queue a separate eating action for the newly opened can.
    pub fn open_and_eat(&self, item_id: i32) -> Result<GamePacketFrame> {
        require(
            item_id > 0
                && self.character_id >= 0
                && matches!(self.eat_percentage, 25.0 | 50.0 | 100.0),
            "open and eat",
        )?;
        let mut w = PacketWriter::new();
        w.write_pz_string_i16("recipe")?;
        w.write_pz_string_i16("openAndEat")?;
        w.write_bool(true);
        let args = [
            ("onlineID", f64::from(self.character_id)),
            ("itemId", f64::from(item_id)),
            ("eatPercentage", self.eat_percentage / 100.),
        ]
        .into_iter()
        .map(|(key, value)| (LuaValue::String(key.into()), LuaValue::Number(value)))
        .collect();
        write_table(&mut w, &args, 0)?;
        Ok(frame(packet_id::CLIENT_COMMAND, w))
    }
    pub(super) fn decode_args(bytes: &[u8], slot: i16) -> Result<Self> {
        let mut r = PacketReader::new(bytes);
        require(r.read_string_limited(128)?.is_empty(), "craft constructor")?;
        let n = count(&mut r, 10)?;
        let mut actor = None;
        let mut recipe = None;
        let mut cs = Vec::new();
        let mut items = Vec::new();
        let mut manual = BTreeMap::new();
        let mut ratio = 1.0;
        let mut eat = 0.0;
        let mut keys = HashSet::new();
        for _ in 0..n {
            require(r.read_u8()? == 1, "craft key tag")?;
            let k = r.read_string_limited(32)?;
            require(keys.insert(k.clone()), "duplicate craft argument")?;
            let tag = r.read_u8()?;
            match (k.as_str(), tag) {
                ("character", 8) => {
                    let id = r.read_i16_be()?;
                    require(id >= 0 && i16::from(r.read_u8()?) == slot, "craft player")?;
                    actor = Some(id);
                }
                ("craftRecipe", 25) => {
                    let s = r.read_string_limited(128)?;
                    require(!s.is_empty(), "craft recipe")?;
                    recipe = Some(s);
                }
                ("containers", 26) => {
                    for _ in 0..count(&mut r, 64)? {
                        require(r.read_u8()? == 9, "craft container tag")?;
                        cs.push(ContainerId::read(&mut r)?);
                    }
                }
                ("manualInputs", 4) => {
                    for _ in 0..count(&mut r, 32)? {
                        let index = match r.read_u8()? {
                            0 => u8::try_from(r.read_i32_be()?).ok(),
                            2 => {
                                let v = r.read_f64_be()?;
                                (v.is_finite() && v.fract() == 0. && (0.0..=255.).contains(&v))
                                    .then_some(v as u8)
                            }
                            _ => None,
                        }
                        .ok_or(ProtocolError::InvalidField("craft manual index"))?;
                        require(r.read_u8()? == 26, "craft manual selection")?;
                        require(
                            manual.insert(index, read_items(&mut r)?).is_none(),
                            "duplicate craft input",
                        )?;
                    }
                }
                ("manualInputs", 5) => require(!r.read_bool()?, "craft manual selection")?,
                ("items", 26) => items = read_items(&mut r)?,
                ("variableInputRatio", 2) => ratio = r.read_f64_be()?,
                ("eatPercentage", 2) => eat = r.read_f64_be()?,
                ("recipeItem" | "items" | "craftBench" | "isoObject" | "manualInputs", 27) => (),
                ("isoObject", 7) => require(!r.read_bool()?, "workbench handcraft unsupported")?,
                _ => return Err(ProtocolError::InvalidField("craft argument")),
            }
        }
        r.ensure_eof()?;
        let action = Self {
            character_id: actor.ok_or(ProtocolError::InvalidField("missing craft actor"))?,
            recipe: recipe.ok_or(ProtocolError::InvalidField("missing craft recipe"))?,
            containers: cs,
            items,
            manual,
            variable_ratio: ratio,
            eat_percentage: eat,
        };
        action.validate(slot)?;
        Ok(action)
    }

    pub(super) fn write(&self, w: &mut PacketWriter, slot: i16) -> Result<()> {
        self.validate(slot)?;
        w.write_pz_string_i16("ISHandcraftAction")?;
        w.write_pz_string_i16("")?;
        w.write_u32_be(7);
        write_char_kv(w, self.character_id, slot as u8)?;
        key(w, "craftRecipe", 25)?;
        w.write_pz_string_i16(&self.recipe)?;
        key(w, "containers", 26)?;
        w.write_u32_be(self.containers.len() as u32);
        for c in &self.containers {
            w.write_u8(9);
            c.write(w)?;
        }
        key(w, "items", 26)?;
        write_items(w, &self.items)?;
        key(w, "manualInputs", 4)?;
        w.write_u32_be(self.manual.len() as u32);
        for (&idx, items) in &self.manual {
            w.write_u8(2);
            w.write_f64_be(f64::from(idx));
            w.write_u8(26);
            write_items(w, items)?;
        }
        key(w, "variableInputRatio", 2)?;
        w.write_f64_be(self.variable_ratio);
        key(w, "eatPercentage", 2)?;
        w.write_f64_be(self.eat_percentage);
        crate::codec::check_limit("NetTimedAction", w.len(), super::MAX_ACTION_BYTES)
    }
}
fn count(r: &mut PacketReader<'_>, max: usize) -> Result<usize> {
    let n = r.read_u32_be()? as usize;
    require(n <= max, "craft collection limit")?;
    Ok(n)
}
fn key(w: &mut PacketWriter, k: &str, t: u8) -> Result<()> {
    w.write_u8(1);
    w.write_pz_string_i16(k)?;
    w.write_u8(t);
    Ok(())
}
fn read_items(r: &mut PacketReader<'_>) -> Result<Vec<ItemRef>> {
    let mut list = Vec::new();
    for _ in 0..count(r, MAX_ITEMS)? {
        require(r.read_u8()? == 6, "craft item tag")?;
        let c = ContainerId::read(r)?;
        let id = r.read_i32_be()?;
        require(id > 0, "craft item id")?;
        list.push((c, id));
    }
    Ok(list)
}
fn write_items(w: &mut PacketWriter, items: &[ItemRef]) -> Result<()> {
    require(items.len() <= MAX_ITEMS, "craft item limit")?;
    w.write_u32_be(items.len() as u32);
    for (c, id) in items {
        require(*id > 0, "craft item id")?;
        w.write_u8(6);
        c.write(w)?;
        w.write_i32_be(*id);
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn craft_is_tagged_recipe_and_per_element_tagged_array() {
        let c = ContainerId::PlayerInventory(7);
        let mut a = HandcraftAction {
            character_id: 7,
            recipe: "Base.OpenCannedFood".into(),
            containers: vec![c.clone()],
            items: vec![(c.clone(), 0x01234567), (c, 3)],
            manual: BTreeMap::new(),
            variable_ratio: 1.,
            eat_percentage: 50.,
        };
        a.manual.insert(0, a.items.clone());
        let mut w = PacketWriter::new();
        a.write(&mut w, 0).unwrap();
        let mut r = PacketReader::new(w.as_slice());
        assert_eq!(r.read_string_limited(64).unwrap(), "ISHandcraftAction");
        let bytes = r.read_remaining();
        assert_eq!(HandcraftAction::decode_args(bytes, 0).unwrap(), a);
        assert!(
            bytes
                .windows(8)
                .any(|s| s == [6, 7, 0, 7, 1, 0x23, 0x45, 0x67])
        );
        assert!(HandcraftAction::decode_args(bytes, 1).is_err());
        assert!(HandcraftAction::decode_args(&bytes[..bytes.len() - 1], 0).is_err());
        for invalid in [0.5, 101., -1., f64::NAN] {
            a.eat_percentage = invalid;
            assert!(a.write(&mut PacketWriter::new(), 0).is_err());
            let mut malformed = bytes.to_vec();
            let n = malformed.len();
            malformed[n - 8..].copy_from_slice(&invalid.to_be_bytes());
            assert!(HandcraftAction::decode_args(&malformed, 0).is_err());
        }
    }
}
