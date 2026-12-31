//! Named stock action arguments. All object, item and actor fields are checked again by the server.
use super::{
    ArgVal, HouseItem, HouseTarget, PacketWriter, ProtocolError, find_char, require, write_char_kv,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaintenanceAction {
    pub character_id: i16,
    pub kind: MaintenanceKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MaintenanceKind {
    Reload(HouseItem),
    Rack(HouseItem),
    InsertMagazine {
        gun: HouseItem,
        magazine: HouseItem,
    },
    EjectMagazine(HouseItem),
    LoadMagazine {
        magazine: HouseItem,
        count: u16,
    },
    UnloadMagazine(HouseItem),
    Upgrade {
        weapon: HouseItem,
        part: HouseItem,
    },
    RemoveUpgrade {
        weapon: HouseItem,
        slot: String,
    },
    Activate {
        target: HouseTarget,
        on: bool,
    },
    Plug {
        target: HouseTarget,
        on: bool,
    },
    Refuel {
        target: HouseTarget,
        petrol: HouseItem,
        max_time: u32,
    },
}

const NAMES: [&str; 11] = [
    "ISReloadWeaponAction",
    "ISRackFirearm",
    "ISInsertMagazine",
    "ISEjectMagazine",
    "ISLoadBulletsInMagazine",
    "ISUnloadBulletsFromMagazine",
    "ISUpgradeWeapon",
    "ISRemoveWeaponUpgrade",
    "ISActivateGenerator",
    "ISPlugGenerator",
    "ISAddFuel",
];

pub(super) fn known(name: &str) -> bool {
    NAMES.contains(&name)
}

pub(super) fn parse(
    name: &str,
    pairs: &[(String, ArgVal)],
    slot: i16,
) -> Result<MaintenanceAction, ProtocolError> {
    let bad = || ProtocolError::InvalidField("maintenance action arguments");
    let field = |key: &str| {
        let mut vs = pairs.iter().filter(|(k, _)| k == key);
        let v = &vs.next().ok_or_else(bad)?.1;
        require(vs.next().is_none(), "duplicate maintenance argument")?;
        Ok::<&ArgVal, ProtocolError>(v)
    };
    field("character")?;
    let item = |k| match field(k)? {
        ArgVal::Item(c, id) => Ok(HouseItem {
            container: c.clone(),
            item_id: *id,
        }),
        _ => Err(bad()),
    };
    let target = || match field("generator")? {
        ArgVal::Object(square, index) => Ok(HouseTarget {
            square: *square,
            object_index: *index,
        }),
        _ => Err(bad()),
    };
    let flag = |k| match field(k)? {
        ArgVal::Bool(v) => Ok(*v),
        _ => Err(bad()),
    };
    let number = |k, max: u32| match field(k)? {
        ArgVal::Float(v) if v.fract() == 0. && (1.0..=f64::from(max)).contains(v) => Ok(*v as u32),
        ArgVal::Int(v) if (1..=i64::from(max)).contains(v) => Ok(*v as u32),
        _ => Err(bad()),
    };
    use MaintenanceKind as K;
    let (kind, n) = match name {
        "ISReloadWeaponAction" => (K::Reload(item("gun")?), 2),
        "ISRackFirearm" => (K::Rack(item("gun")?), 2),
        "ISInsertMagazine" => (
            K::InsertMagazine {
                gun: item("gun")?,
                magazine: item("magazine")?,
            },
            3,
        ),
        "ISEjectMagazine" => (K::EjectMagazine(item("gun")?), 2),
        "ISLoadBulletsInMagazine" => (
            K::LoadMagazine {
                magazine: item("magazine")?,
                count: number("ammoCount", u16::MAX.into())? as u16,
            },
            3,
        ),
        "ISUnloadBulletsFromMagazine" => (K::UnloadMagazine(item("magazine")?), 2),
        "ISUpgradeWeapon" => (
            K::Upgrade {
                weapon: item("weapon")?,
                part: item("part")?,
            },
            3,
        ),
        "ISRemoveWeaponUpgrade" => {
            let ArgVal::Str(s) = field("partType")? else {
                return Err(bad());
            };
            require(!s.is_empty(), "empty weapon slot")?;
            (
                K::RemoveUpgrade {
                    weapon: item("weapon")?,
                    slot: s.clone(),
                },
                3,
            )
        }
        "ISActivateGenerator" => (
            K::Activate {
                target: target()?,
                on: flag("activate")?,
            },
            3,
        ),
        "ISPlugGenerator" => (
            K::Plug {
                target: target()?,
                on: flag("plug")?,
            },
            3,
        ),
        "ISAddFuel" => (
            K::Refuel {
                target: target()?,
                petrol: item("petrol")?,
                max_time: number("maxTime", 100_000)?,
            },
            4,
        ),
        _ => return Err(bad()),
    };
    require(pairs.len() == n, "maintenance argument count")?;
    Ok(MaintenanceAction {
        character_id: find_char(pairs, slot)?,
        kind,
    })
}

enum Field<'a> {
    Item(&'a HouseItem),
    Object(HouseTarget),
    Flag(bool),
    Number(u32),
    Text(&'a str),
}
impl MaintenanceAction {
    pub(super) fn write(&self, w: &mut PacketWriter, slot: u8) -> Result<(), ProtocolError> {
        use Field::{Flag, Item, Number, Object, Text};
        use MaintenanceKind as K;
        require(self.character_id >= 0 && slot < 4, "maintenance actor")?;
        let [
            reload,
            rack,
            insert,
            eject,
            load,
            unload,
            upgrade,
            remove,
            activate,
            plug,
            refuel,
        ] = NAMES;
        let (name, fields) = match &self.kind {
            K::Reload(i) => (reload, vec![("gun", Item(i))]),
            K::Rack(i) => (rack, vec![("gun", Item(i))]),
            K::InsertMagazine { gun, magazine } => (
                insert,
                vec![("gun", Item(gun)), ("magazine", Item(magazine))],
            ),
            K::EjectMagazine(i) => (eject, vec![("gun", Item(i))]),
            K::LoadMagazine { magazine, count } => (
                load,
                vec![
                    ("magazine", Item(magazine)),
                    ("ammoCount", Number((*count).into())),
                ],
            ),
            K::UnloadMagazine(i) => (unload, vec![("magazine", Item(i))]),
            K::Upgrade { weapon, part } => (
                upgrade,
                vec![("weapon", Item(weapon)), ("part", Item(part))],
            ),
            K::RemoveUpgrade { weapon, slot } => (
                remove,
                vec![("weapon", Item(weapon)), ("partType", Text(slot))],
            ),
            K::Activate { target, on } => (
                activate,
                vec![("generator", Object(*target)), ("activate", Flag(*on))],
            ),
            K::Plug { target, on } => (
                plug,
                vec![("generator", Object(*target)), ("plug", Flag(*on))],
            ),
            K::Refuel {
                target,
                petrol,
                max_time,
            } => (
                refuel,
                vec![
                    ("generator", Object(*target)),
                    ("petrol", Item(petrol)),
                    ("maxTime", Number(*max_time)),
                ],
            ),
        };
        w.write_pz_string_i16(name)?;
        w.write_pz_string_i16("")?;
        w.write_i32_be(1 + fields.len() as i32);
        write_char_kv(w, self.character_id, slot)?;
        for (k, v) in fields {
            w.write_u8(1);
            w.write_pz_string_i16(k)?;
            match v {
                Item(x) => {
                    require(x.item_id > 0, "maintenance item")?;
                    w.write_u8(6);
                    x.container.write(w)?;
                    w.write_i32_be(x.item_id);
                }
                Object(t) => t.write_action_target(w)?,
                Flag(b) => {
                    w.write_u8(5);
                    w.write_bool(b);
                }
                Number(n) => {
                    require((1..=100_000).contains(&n), "maintenance count")?;
                    w.write_u8(2);
                    w.write_f64_be(f64::from(n));
                }
                Text(s) => {
                    require(!s.is_empty() && s.len() <= 128, "weapon part type")?;
                    w.write_u8(1);
                    w.write_pz_string_i16(s)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::packets::{ContainerId, NetTimedActionPacket, TimedAction};
    #[test]
    fn magazine_round_count_and_actor_are_checked_in_both_directions() {
        let packet = |character_id, count| NetTimedActionPacket {
            transaction_id: 1,
            player_ref: 0,
            action: TimedAction::Maintenance(MaintenanceAction {
                character_id,
                kind: MaintenanceKind::LoadMagazine {
                    magazine: HouseItem {
                        container: ContainerId::PlayerInventory(4),
                        item_id: 12,
                    },
                    count,
                },
            }),
        };
        let action = packet(4, 2);
        let mut wire = action.encode().unwrap().payload.to_vec();
        assert_eq!(NetTimedActionPacket::decode(&wire).unwrap(), action);
        let offset = wire.len() - 8;
        for bad in [0., 1.5, 65536., f64::NAN] {
            wire[offset..].copy_from_slice(&bad.to_be_bytes());
            assert!(NetTimedActionPacket::decode(&wire).is_err());
        }
        assert!(packet(4, 0).encode().is_err());
        assert!(packet(-1, 1).encode().is_err());
    }
}
