//! Constructors from the vanilla 42.23 timed-action Lua. Field order on write follows new(...);
//! the reader accepts table iteration order, but rejects duplicate, absent, or unknown keys.
use super::{
    ArgVal, ContainerId, NetObjectRef, PacketWriter, ProtocolError, find_char, require,
    validate_target, write_char_kv, write_item_kv,
};

pub type HouseTarget = NetObjectRef;

impl NetObjectRef {
    pub(super) fn write_action_target(self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        validate_target(self.square, self.object_index)?;
        w.write_u8(7);
        w.write_bool(true);
        w.write_i16_be(self.object_index);
        w.write_i32_be(self.square.x);
        w.write_i32_be(self.square.y);
        w.write_i8(self.square.z);
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseItem {
    pub container: ContainerId,
    pub item_id: i32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HouseAction {
    pub character_id: i16,
    pub kind: HouseActionKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HouseActionKind {
    OpenCloseCurtain(HouseTarget),
    AddSheet(HouseTarget),
    RemoveSheet(HouseTarget),
    AddSheetRope {
        target: HouseTarget,
        sheet_rope: bool,
    },
    RemoveSheetRope(HouseTarget),
    Barricade {
        target: HouseTarget,
        is_metal: bool,
        is_metal_bar: bool,
    },
    Unbarricade(HouseTarget),
    ChopTree(HouseTarget),
    ReadBook(HouseItem),
    TakePill(HouseItem),
    TakeWater {
        item: Option<HouseItem>,
        target: HouseTarget,
        water_tainted: Option<bool>,
    },
    WashDressing {
        sink: HouseTarget,
        item: HouseItem,
        no_soap: bool,
    },
    DrinkFromBottle {
        item: HouseItem,
        uses: u32,
    },
    Rest {
        target: HouseTarget,
        use_animations: bool,
    },
}

const CTORS: [&str; 14] = [
    "ISOpenCloseCurtain",
    "ISAddSheetAction",
    "ISRemoveSheetAction",
    "ISAddSheetRope",
    "ISRemoveSheetRope",
    "ISBarricadeAction",
    "ISUnbarricadeAction",
    "ISChopTreeAction",
    "ISReadABook",
    "ISTakePillAction",
    "ISTakeWaterAction",
    "ISDrinkFromBottle",
    "ISRestAction",
    "ISWashClothing",
];
pub(super) fn known(name: &str) -> bool {
    CTORS.contains(&name)
}

pub(super) fn parse(
    name: &str,
    pairs: &[(String, ArgVal)],
    slot: i16,
) -> Result<HouseAction, ProtocolError> {
    let err = || ProtocolError::InvalidField("house action arguments");
    let field = |k: &str| -> Result<&ArgVal, ProtocolError> {
        let mut iter = pairs.iter().filter(|(key, _)| key == k);
        let (_, v) = iter.next().ok_or_else(err)?;
        require(iter.next().is_none(), "duplicate house argument")?;
        Ok(v)
    };
    field("character")?;
    let character_id = find_char(pairs, slot)?;
    let target = |k| match field(k)? {
        ArgVal::Object(square, idx) => Ok(HouseTarget {
            square: *square,
            object_index: *idx,
        }),
        _ => Err(err()),
    };
    let item = || match field("item")? {
        ArgVal::Item(c, id) => Ok(HouseItem {
            container: c.clone(),
            item_id: *id,
        }),
        _ => Err(err()),
    };
    let flag = |k| match field(k)? {
        ArgVal::Bool(b) => Ok(Some(*b)),
        ArgVal::Null => Ok(None),
        _ => Err(err()),
    };
    use HouseActionKind as K;
    let (kind, n) = match name {
        "ISOpenCloseCurtain" => (K::OpenCloseCurtain(target("item")?), 2),
        "ISAddSheetAction" => (K::AddSheet(target("item")?), 2),
        "ISRemoveSheetAction" => (K::RemoveSheet(target("item")?), 2),
        "ISAddSheetRope" => (
            K::AddSheetRope {
                target: target("window")?,
                sheet_rope: flag("sheetRope")?.unwrap_or(false),
            },
            3,
        ),
        "ISRemoveSheetRope" => (K::RemoveSheetRope(target("window")?), 2),
        "ISBarricadeAction" => (
            K::Barricade {
                target: target("item")?,
                is_metal: flag("isMetal")?.unwrap_or(false),
                is_metal_bar: flag("isMetalBar")?.unwrap_or(false),
            },
            4,
        ),
        "ISUnbarricadeAction" => (K::Unbarricade(target("item")?), 2),
        "ISChopTreeAction" => (K::ChopTree(target("tree")?), 2),
        "ISReadABook" => (K::ReadBook(item()?), 2),
        "ISTakePillAction" => (K::TakePill(item()?), 2),
        "ISTakeWaterAction" => (
            K::TakeWater {
                item: if matches!(field("item")?, ArgVal::Null) {
                    None
                } else {
                    Some(item()?)
                },
                target: target("waterObject")?,
                water_tainted: flag("waterTaintedCL")?,
            },
            4,
        ),
        "ISWashClothing" => {
            // Non-clothing dressing: dirt is zero and bloodLevel is a fraction; both
            // values imply the stock minimum duration (100 ticks), even without soap.
            require(
                matches!(field("bloodAmount")?, ArgVal::Float(v) if (0.0..=1.0).contains(v))
                    && matches!(field("dirtAmount")?, ArgVal::Float(v) if *v == 0.0),
                "dressing soil",
            )?;
            (
                K::WashDressing {
                    sink: target("sink")?,
                    item: item()?,
                    no_soap: flag("noSoap")?.ok_or_else(err)?,
                },
                6,
            )
        }
        "ISDrinkFromBottle" => {
            let ArgVal::Float(n) = field("uses")? else {
                return Err(err());
            };
            require(
                n.fract() == 0.0 && (1.0..=f64::from(u32::MAX)).contains(n),
                "bottle uses",
            )?;
            (
                K::DrinkFromBottle {
                    item: item()?,
                    uses: *n as u32,
                },
                3,
            )
        }
        "ISRestAction" => (
            K::Rest {
                target: target("bed")?,
                use_animations: flag("useAnimations")?.unwrap_or(false),
            },
            3,
        ),
        _ => return Err(err()),
    };
    require(pairs.len() == n, "house argument count")?;
    Ok(HouseAction { character_id, kind })
}
enum Value<'a> {
    Target(HouseTarget),
    Item(&'a HouseItem),
    Flag(Option<bool>),
    Number(u32),
    Zero,
    Nil,
}
impl HouseAction {
    pub(super) fn write(&self, w: &mut PacketWriter, slot: u8) -> Result<(), ProtocolError> {
        require(self.character_id >= 0 && slot < 4, "house actor")?;
        use HouseActionKind as K;
        use Value::{Flag, Item, Target};
        let (index, fields): (usize, Vec<(&str, Value<'_>)>) = match &self.kind {
            K::OpenCloseCurtain(t) => (0, vec![("item", Target(*t))]),
            K::AddSheet(t) => (1, vec![("item", Target(*t))]),
            K::RemoveSheet(t) => (2, vec![("item", Target(*t))]),
            K::AddSheetRope { target, sheet_rope } => (
                3,
                vec![
                    ("window", Target(*target)),
                    ("sheetRope", Flag(Some(*sheet_rope))),
                ],
            ),
            K::RemoveSheetRope(t) => (4, vec![("window", Target(*t))]),
            K::Barricade {
                target,
                is_metal,
                is_metal_bar,
            } => (
                5,
                vec![
                    ("item", Target(*target)),
                    ("isMetal", Flag(Some(*is_metal))),
                    ("isMetalBar", Flag(Some(*is_metal_bar))),
                ],
            ),
            K::Unbarricade(t) => (6, vec![("item", Target(*t))]),
            K::ChopTree(t) => (7, vec![("tree", Target(*t))]),
            K::ReadBook(i) => (8, vec![("item", Item(i))]),
            K::TakePill(i) => (9, vec![("item", Item(i))]),
            K::TakeWater {
                item,
                target,
                water_tainted,
            } => (
                10,
                vec![
                    ("item", item.as_ref().map_or(Value::Nil, Item)),
                    ("waterObject", Target(*target)),
                    ("waterTaintedCL", Flag(*water_tainted)),
                ],
            ),
            K::DrinkFromBottle { item, uses } => (
                11,
                vec![("item", Item(item)), ("uses", Value::Number(*uses))],
            ),
            K::WashDressing {
                sink,
                item,
                no_soap,
            } => (
                13,
                vec![
                    ("sink", Target(*sink)),
                    ("item", Item(item)),
                    ("bloodAmount", Value::Zero),
                    ("dirtAmount", Value::Zero),
                    ("noSoap", Flag(Some(*no_soap))),
                ],
            ),
            K::Rest {
                target,
                use_animations,
            } => (
                12,
                vec![
                    ("bed", Target(*target)),
                    ("useAnimations", Flag(Some(*use_animations))),
                ],
            ),
        };
        w.write_pz_string_i16(
            CTORS
                .get(index)
                .ok_or(ProtocolError::InvalidField("house constructor"))?,
        )?;
        w.write_pz_string_i16("")?;
        w.write_i32_be(1 + fields.len() as i32);
        write_char_kv(w, self.character_id, slot)?;
        for (k, v) in fields {
            if let Item(i) = v {
                require(i.item_id > 0, "house inventory item")?;
                write_item_kv(w, &i.container, i.item_id)?;
                continue;
            }
            w.write_u8(1);
            w.write_pz_string_i16(k)?;
            match v {
                Target(t) => t.write_action_target(w)?,
                Flag(Some(b)) => {
                    w.write_u8(5);
                    w.write_bool(b);
                }
                Flag(None) | Value::Nil => w.write_u8(27),
                Value::Zero => {
                    w.write_u8(2);
                    w.write_f64_be(0.0);
                }
                Value::Number(n) => {
                    require(n > 0, "bottle uses")?;
                    w.write_u8(2);
                    w.write_f64_be(f64::from(n));
                }
                Item(_) => return Err(ProtocolError::InvalidField("house item")),
            }
        }
        Ok(())
    }
}
