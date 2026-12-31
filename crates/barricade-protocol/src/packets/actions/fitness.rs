//! Stock ISFitnessAction constructor; server derives mechanics from the exercise kind.
use super::{ArgVal, TimedAction, find_char, find_opt_f64, find_opt_str, require, write_char_kv};
use crate::{
    PacketWriter, ProtocolError,
    packets::{LuaValue as L, chunks::write_table},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FitnessExercise {
    Squats,
    Pushups,
    Situps,
    Burpees,
    BarbellCurl,
    DumbbellPress,
    BicepsCurl,
}

impl FitnessExercise {
    pub fn name(self) -> &'static str {
        match self {
            Self::Squats => "squats",
            Self::Pushups => "pushups",
            Self::Situps => "situp",
            Self::Burpees => "burpees",
            Self::BarbellCurl => "barbellcurl",
            Self::DumbbellPress => "dumbbellpress",
            Self::BicepsCurl => "bicepscurl",
        }
    }
    fn from_name(name: &str) -> Option<Self> {
        Some(match name {
            "squats" => Self::Squats,
            "pushups" => Self::Pushups,
            "situp" => Self::Situps,
            "burpees" => Self::Burpees,
            "barbellcurl" => Self::BarbellCurl,
            "dumbbellpress" => Self::DumbbellPress,
            "bicepscurl" => Self::BicepsCurl,
            _ => return None,
        })
    }
    pub fn required_item(self) -> Option<&'static str> {
        match self {
            Self::BarbellCurl => Some("Base.BarBell"),
            Self::DumbbellPress | Self::BicepsCurl => Some("Base.DumbBell"),
            _ => None,
        }
    }
    pub fn groups(self) -> &'static [&'static str] {
        match self {
            Self::Squats => &["legs"],
            Self::Situps => &["abs"],
            Self::Pushups | Self::BarbellCurl => &["arms", "chest"],
            Self::Burpees => &["legs", "arms", "chest"],
            Self::DumbbellPress | Self::BicepsCurl => &["arms"],
        }
    }
    pub fn xp_mod(self) -> f32 {
        match self {
            Self::Burpees => 0.8,
            Self::BarbellCurl => 1.2,
            Self::DumbbellPress | Self::BicepsCurl => 1.8,
            _ => 1.0,
        }
    }
    pub fn heavy(self) -> bool {
        matches!(
            self,
            Self::Burpees | Self::BarbellCurl | Self::DumbbellPress | Self::BicepsCurl
        )
    }
    pub fn period_ms(self) -> u64 {
        match self {
            Self::Squats => 3000,
            Self::Pushups | Self::Situps => 1300,
            Self::Burpees => 2400,
            Self::BarbellCurl => 2200,
            Self::DumbbellPress => 1500,
            Self::BicepsCurl => 1900,
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FitnessAction {
    pub exercise: FitnessExercise,
    pub minutes: u16,
}
impl FitnessAction {
    pub fn valid_duration(self) -> bool {
        (10..=60).contains(&self.minutes) && self.minutes.is_multiple_of(10)
    }
    pub(super) fn write(
        self,
        w: &mut PacketWriter,
        slot: u8,
        character_id: i16,
    ) -> Result<(), ProtocolError> {
        require(
            self.valid_duration() && character_id >= 0,
            "fitness duration/character",
        )?;
        w.write_pz_string_i16("ISFitnessAction")?;
        w.write_pz_string_i16("")?;
        w.write_u32_be(5);
        write_char_kv(w, character_id, slot)?;
        for key in ["exercise", "exeDataType"] {
            w.write_u8(1);
            w.write_pz_string_i16(key)?;
            w.write_u8(1);
            w.write_pz_string_i16(self.exercise.name())?;
        }
        w.write_u8(1);
        w.write_pz_string_i16("timeToExe")?;
        w.write_u8(2);
        w.write_f64_be(f64::from(self.minutes));
        w.write_u8(1);
        w.write_pz_string_i16("exeData")?;
        w.write_u8(3);
        // KahluaTableImpl.save excludes the Java Metabolics enum from the nested Lua table.
        let str_pair = |k: &str, v: &str| (L::String(k.into()), L::String(v.into()));
        let mut table = vec![
            str_pair("type", self.exercise.name()),
            str_pair("name", self.exercise.name()),
            str_pair("tooltip", self.exercise.name()),
            str_pair("stiffness", &self.exercise.groups().join(",")),
            (
                L::String("xpMod".into()),
                L::Number(f64::from(self.exercise.xp_mod())),
            ),
        ];
        if let Some(item) = self.exercise.required_item() {
            table.push(str_pair("item", item));
            table.push(str_pair(
                "prop",
                if self.exercise == FitnessExercise::BarbellCurl {
                    "twohands"
                } else {
                    "switch"
                },
            ));
        }
        write_table(w, &table, 0)
    }
}
pub(super) fn parse(pairs: &[(String, ArgVal)], slot: i16) -> Result<TimedAction, ProtocolError> {
    require(pairs.len() == 5, "fitness constructor")?;
    let character_id = find_char(pairs, slot)?;
    let invalid = || ProtocolError::InvalidField("fitness exercise argument");
    let text = find_opt_str(pairs, "exercise").ok_or_else(invalid)?;
    let exercise = FitnessExercise::from_name(&text).ok_or_else(invalid)?;
    require(
        find_opt_str(pairs, "exeDataType").as_deref() == Some(exercise.name()),
        "fitness exercise type",
    )?;
    let minutes = find_opt_f64(pairs, "timeToExe").ok_or_else(invalid)?;
    require(
        minutes.fract() == 0.0 && (10.0..=60.0).contains(&minutes),
        "fitness duration",
    )?;
    let action = FitnessAction {
        exercise,
        minutes: minutes as u16,
    };
    require(action.valid_duration(), "fitness duration")?;
    let table = pairs
        .iter()
        .find_map(|(k, v)| match v {
            ArgVal::Table(t) if k == "exeData" => Some(t),
            _ => None,
        })
        .ok_or_else(invalid)?;
    let mut keys = std::collections::BTreeSet::new();
    let mut type_found = false;
    for (key, value) in table {
        let L::String(key) = key else {
            return Err(invalid());
        };
        require(keys.insert(key.as_str()), "duplicate fitness data")?;
        match (key.as_str(), value) {
            ("type", L::String(s)) => {
                require(s == exercise.name(), "fitness nested type")?;
                type_found = true;
            }
            ("item", L::String(s)) => require(
                Some(s.as_str()) == exercise.required_item(),
                "fitness required item",
            )?,
            ("name" | "tooltip" | "prop" | "stiffness", L::String(_)) | ("xpMod", L::Number(_)) => {
            }
            _ => return Err(invalid()),
        }
    }
    require(
        type_found && keys.contains("item") == exercise.required_item().is_some(),
        "fitness exercise table",
    )?;
    Ok(TimedAction::Fitness {
        character_id,
        action,
    })
}

#[cfg(test)]
mod tests {
    use super::super::NetTimedActionPacket;
    use super::*;
    #[test]
    fn native_burpees_argument_table_uses_nested_kahlua_layout() {
        // Constructor PZNetKahluaTableImpl outer tags: string=1, double=2,
        // plain nested KahluaTable=3, character=8. Nested Lua string=0.
        let mut bytes = vec![7, 1, 0, 0];
        bytes.extend_from_slice(b"\x00\x0fISFitnessAction\x00\x00\x00\x00\x00\x05");
        bytes.extend_from_slice(b"\x01\x00\x09character\x08\x00\x2a\x00");
        bytes.extend_from_slice(b"\x01\x00\x08exercise\x01\x00\x07burpees");
        bytes.extend_from_slice(b"\x01\x00\x09timeToExe\x02");
        bytes.extend_from_slice(&60f64.to_be_bytes());
        bytes.extend_from_slice(b"\x01\x00\x0bexeDataType\x01\x00\x07burpees");
        bytes.extend_from_slice(
            b"\x01\x00\x07exeData\x03\x00\x00\x00\x01\x00\x00\x04type\x00\x00\x07burpees",
        );
        assert_eq!(
            NetTimedActionPacket::decode(&bytes).unwrap(),
            NetTimedActionPacket {
                transaction_id: 7,
                player_ref: 0,
                action: TimedAction::Fitness {
                    character_id: 42,
                    action: FitnessAction {
                        exercise: FitnessExercise::Burpees,
                        minutes: 60
                    }
                }
            }
        );
        let i = bytes.len() - 7;
        bytes[i] = b'p';
        assert!(NetTimedActionPacket::decode(&bytes).is_err());
    }

    #[test]
    fn stock_fitness_constructor_fields_and_truncations() {
        for exercise in [
            FitnessExercise::Squats,
            FitnessExercise::Pushups,
            FitnessExercise::Situps,
            FitnessExercise::Burpees,
            FitnessExercise::BarbellCurl,
            FitnessExercise::DumbbellPress,
            FitnessExercise::BicepsCurl,
        ] {
            let packet = NetTimedActionPacket {
                transaction_id: 1,
                player_ref: 0,
                action: TimedAction::Fitness {
                    character_id: 42,
                    action: FitnessAction {
                        exercise,
                        minutes: 60,
                    },
                },
            };
            let frame = packet.encode().unwrap();
            assert_eq!(
                NetTimedActionPacket::decode(&frame.payload).unwrap(),
                packet
            );
            assert!(frame.payload.windows(11).any(|s| s == b"ISFitnessAc"));
            for len in 0..frame.payload.len() {
                assert!(NetTimedActionPacket::decode(&frame.payload[..len]).is_err());
            }
        }
        let invalid = NetTimedActionPacket {
            transaction_id: 2,
            player_ref: 0,
            action: TimedAction::Fitness {
                character_id: 2,
                action: FitnessAction {
                    exercise: FitnessExercise::Burpees,
                    minutes: 65,
                },
            },
        };
        assert!(invalid.encode().is_err());
    }
}
