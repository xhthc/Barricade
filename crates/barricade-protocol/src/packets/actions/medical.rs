//! Constructor argument names come from Build 42.23.0 shared/TimedActions.
//! PZNetKahluaTableImpl.save tag 10 is PlayerID followed by an i32 ordinal.
use super::{ArgVal, ContainerId, PacketWriter, ProtocolError, find_char, require, write_char_kv};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Treatment {
    Bandage { apply: bool },
    Disinfect,
    RemoveGlass { hand_pain: bool },
    Stitch { apply: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct MedicalAction {
    pub character_id: i16,
    pub patient_id: i16,
    pub patient_slot: u8,
    pub part: u8,
    pub treatment: Treatment,
    pub item: Option<(ContainerId, i32)>,
}

pub(super) fn known(name: &str) -> bool {
    matches!(
        name,
        "ISApplyBandage" | "ISDisinfect" | "ISRemoveGlass" | "ISStitch"
    )
}

fn value<'a>(
    pairs: &'a [(String, ArgVal)],
    key: &str,
) -> Result<Option<&'a ArgVal>, ProtocolError> {
    let mut matched = pairs.iter().filter(|(k, _)| k == key);
    let first = matched.next().map(|(_, v)| v);
    require(matched.next().is_none(), "duplicate medical argument")?;
    Ok(first)
}

pub(super) fn parse(
    name: &str,
    pairs: &[(String, ArgVal)],
    slot: i16,
) -> Result<MedicalAction, ProtocolError> {
    let err = || ProtocolError::InvalidField("medical argument");
    value(pairs, "character")?;
    let character_id = find_char(pairs, slot)?;
    let Some(ArgVal::Character(patient, patient_slot)) = value(pairs, "otherPlayer")? else {
        return Err(err());
    };
    let Some(ArgVal::BodyPart(owner, owner_slot, part)) = value(pairs, "bodyPart")? else {
        return Err(err());
    };
    require(
        (patient, patient_slot) == (owner, owner_slot),
        "medical body part owner",
    )?;
    let boolean = |key| match value(pairs, key)? {
        Some(ArgVal::Bool(b)) => Ok(*b),
        _ => Err(err()),
    };
    let treatment = match name {
        "ISApplyBandage" => Treatment::Bandage {
            apply: boolean("doIt")?,
        },
        "ISDisinfect" => Treatment::Disinfect,
        "ISRemoveGlass" => Treatment::RemoveGlass {
            hand_pain: boolean("handPain")?,
        },
        "ISStitch" => Treatment::Stitch {
            apply: boolean("doIt")?,
        },
        _ => return Err(err()),
    };
    let item = match value(pairs, treatment.item_key())? {
        Some(ArgVal::Item(c, id)) => Some((c.clone(), *id)),
        None | Some(ArgVal::Null) => None,
        _ => return Err(err()),
    };
    let action = MedicalAction {
        character_id,
        patient_id: *patient,
        patient_slot: *patient_slot,
        part: *part,
        treatment,
        item,
    };
    action.validate()?;
    Ok(action)
}

impl Treatment {
    fn item_key(self) -> &'static str {
        if self == Self::Disinfect {
            "alcohol"
        } else {
            "item"
        }
    }

    pub const fn sync_mask(self) -> i64 {
        match self {
            Self::Bandage { .. } => 0xc001966b8e,
            Self::Disinfect => 0x00608200,
            Self::RemoveGlass { .. } => 0x00480000,
            Self::Stitch { .. } => 0x00570188,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Bandage { .. } => "ISApplyBandage",
            Self::Disinfect => "ISDisinfect",
            Self::RemoveGlass { .. } => "ISRemoveGlass",
            Self::Stitch { .. } => "ISStitch",
        }
    }
}

impl MedicalAction {
    fn validate(&self) -> Result<(), ProtocolError> {
        require(
            self.part < 17 && self.patient_id >= 0 && self.character_id >= 0,
            "medical target",
        )?;
        if let Some((_, id)) = &self.item {
            require(*id > 0, "medical item")?;
        }
        let needed = matches!(
            self.treatment,
            Treatment::Bandage { apply: true }
                | Treatment::Stitch { apply: true }
                | Treatment::Disinfect
        );
        require(!needed || self.item.is_some(), "missing medical item")?;
        require(
            self.item.is_none()
                || !matches!(
                    self.treatment,
                    Treatment::RemoveGlass { .. }
                        | Treatment::Bandage { apply: false }
                        | Treatment::Stitch { apply: false }
                ),
            "unexpected medical item",
        )
    }

    pub(super) fn encode_args(&self, w: &mut PacketWriter, slot: u8) -> Result<(), ProtocolError> {
        self.validate()?;
        w.write_pz_string_i16(self.treatment.name())?;
        w.write_pz_string_i16("")?;
        let flag = match self.treatment {
            Treatment::Bandage { apply } | Treatment::Stitch { apply } => Some(("doIt", apply)),
            Treatment::RemoveGlass { hand_pain } => Some(("handPain", hand_pain)),
            Treatment::Disinfect => None,
        };
        w.write_i32_be(3 + i32::from(self.item.is_some()) + i32::from(flag.is_some()));
        write_char_kv(w, self.character_id, slot)?;
        for (key, tag) in [("otherPlayer", 8), ("bodyPart", 10)] {
            w.write_u8(1);
            w.write_pz_string_i16(key)?;
            w.write_u8(tag);
            w.write_i16_be(self.patient_id);
            w.write_u8(self.patient_slot);
            if tag == 10 {
                w.write_i32_be(i32::from(self.part));
            }
        }
        if let Some((c, id)) = &self.item {
            w.write_u8(1);
            w.write_pz_string_i16(self.treatment.item_key())?;
            w.write_u8(6);
            c.write(w)?;
            w.write_i32_be(*id);
        }
        if let Some((key, b)) = flag {
            w.write_u8(1);
            w.write_pz_string_i16(key)?;
            w.write_u8(5);
            w.write_bool(b);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::{NetTimedActionPacket, TimedAction};
    use super::*;

    #[test]
    fn four_medical_requests_use_playerid_and_i32_body_ordinal() {
        // Independent PZNetKahluaTableImpl fields from the four vanilla Lua constructors.
        let cases = [
            (
                Treatment::Bandage { apply: true },
                "00010000000e49534170706c7942616e646167650000000000050100096368617261637465720800070001000b6f74686572506c6179657208000700010008626f6479506172740a000700000000060100046974656d0607000000000009010004646f49740501",
            ),
            (
                Treatment::Disinfect,
                "00010000000b4953446973696e666563740000000000040100096368617261637465720800070001000b6f74686572506c6179657208000700010008626f6479506172740a00070000000006010007616c636f686f6c0607000000000009",
            ),
            (
                Treatment::RemoveGlass { hand_pain: true },
                "00010000000d495352656d6f7665476c6173730000000000040100096368617261637465720800070001000b6f74686572506c6179657208000700010008626f6479506172740a0007000000000601000868616e645061696e0501",
            ),
            (
                Treatment::Stitch { apply: true },
                "00010000000849535374697463680000000000050100096368617261637465720800070001000b6f74686572506c6179657208000700010008626f6479506172740a000700000000060100046974656d0607000000000009010004646f49740501",
            ),
        ];
        for (treatment, hex) in cases {
            let bytes = crate::tests::hex(hex);
            let item = (!matches!(treatment, Treatment::RemoveGlass { .. }))
                .then_some((ContainerId::PlayerInventory(0), 9));
            let action = MedicalAction {
                character_id: 7,
                patient_id: 7,
                patient_slot: 0,
                part: 6,
                treatment,
                item,
            };
            let packet = NetTimedActionPacket {
                transaction_id: 0,
                player_ref: 0,
                action: TimedAction::Medical(action),
            };
            assert_eq!(NetTimedActionPacket::decode(&bytes).unwrap(), packet);
            assert_eq!(&packet.encode().unwrap().payload[..], bytes);
            let mut corrupted = bytes;
            let body = corrupted.windows(8).position(|w| w == b"bodyPart").unwrap() + 8;
            corrupted[body + 2] = 8; // PlayerID disagrees with otherPlayer
            assert!(NetTimedActionPacket::decode(&corrupted).is_err());
        }
    }

    #[test]
    fn disinfect_sync_is_not_knox_infection_or_a_full_health_packet() {
        use crate::packets::BodyPartState;
        use barricade_core::OnlineId;
        let p = BodyPartState {
            infected: true,
            wound_infection_level: 4.0,
            alcohol_level: 1.0,
            additional_pain: 13.0,
            ..Default::default()
        };
        let packet = p
            .sync_treatment(OnlineId(7), 6, Treatment::Disinfect.sync_mask())
            .unwrap();
        assert_eq!(
            &packet.payload[..],
            crate::tests::hex("000706000000000060820001408000003f80000041500000")
        );
    }
}
