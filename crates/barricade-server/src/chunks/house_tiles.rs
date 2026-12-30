//! House-only tile flags absent from the general map extractor. Source: the same v1 tdefs as the map.
use std::{
    collections::HashMap,
    fs,
    io::{self, Read},
    path::Path,
};

#[derive(Debug, Default)]
pub(super) struct Flags {
    pub floor: bool,
    pub blocked: bool,
    pub tie: bool,
    pub hop_n: bool,
    pub hop_w: bool,
    pub frame_n: bool,
    pub frame_w: bool,
    garage: bool,
    east: bool,
    south: bool,
    water: bool,
    bed: bool,
    chairs: u8,
    bed_type: Option<Box<str>>,
    custom_name: Option<Box<str>>,
}
impl Flags {
    /// IsoDoor.getSpriteEdge(false) and addSheet: garage, attached E/S, otherwise rotated N/W.
    pub(super) fn open_door_inside(
        &self,
        north: bool,
        x: i32,
        y: i32,
        door: barricade_core::SquareCoord,
    ) -> bool {
        if self.garage {
            if north { y >= door.y } else { x >= door.x }
        } else if self.east {
            x > door.x
        } else if self.south {
            y > door.y
        } else if north {
            x < door.x
        } else {
            y < door.y
        }
    }
    pub(super) fn property(&self, key: &str) -> Option<&str> {
        let yes = match key {
            "waterPiped" => self.water,
            "bed" => self.bed,
            "BedType" => return self.bed_type.as_deref(),
            "CustomName" => return self.custom_name.as_deref(),
            "chairN" => self.chairs & 1 != 0,
            "chairS" => self.chairs & 2 != 0,
            "chairW" => self.chairs & 4 != 0,
            "chairE" => self.chairs & 8 != 0,
            "HoppableN" => self.hop_n,
            "HoppableW" => self.hop_w,
            "WindowN" => self.frame_n,
            "WindowW" => self.frame_w,
            _ => false,
        };
        yes.then_some("")
    }
    fn set(&mut self, key: &str, value: &str) {
        match key {
            "GarageDoor" => self.garage = true,
            "attachedE" => self.east = true,
            "attachedS" => self.south = true,
            "solidfloor" => self.floor = true,
            "solid" | "stairsBN" | "stairsMN" | "stairsTN" | "stairsBW" | "stairsMW"
            | "stairsTW" | "climbSheetN" | "climbSheetS" | "climbSheetW" | "climbSheetE"
            | "climbSheetTopN" | "climbSheetTopS" | "climbSheetTopW" | "climbSheetTopE" => {
                self.blocked = true
            }
            "waterPiped" => self.water = true,
            "CustomName" => self.custom_name = Some(value.into()),
            "BedType" => self.bed_type = Some(value.into()),
            "bed" => self.bed = true,
            "chairN" => self.chairs |= 1,
            "chairS" => self.chairs |= 2,
            "chairW" => self.chairs |= 4,
            "chairE" => self.chairs |= 8,
            "TieSheetRope" => self.tie = true,
            "HoppableN" => self.hop_n = true,
            "HoppableW" => self.hop_w = true,
            "WindowN" | "windowN" => self.frame_n = true,
            "WindowW" | "windowW" => self.frame_w = true,
            _ => {}
        }
    }
}
#[derive(Default)]
pub(super) struct HouseTiles(HashMap<String, Flags>);

fn malformed() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid v1 house tile definitions",
    )
}
const FILE_LIMIT: u64 = 16 * 1024 * 1024;
impl HouseTiles {
    pub(super) fn find(&self, name: &str) -> Option<&Flags> {
        self.0.get(name)
    }
    pub(super) fn load(game: &Path) -> io::Result<Self> {
        let dir = [
            game.join("media/tile_definitions"),
            game.join("tile_definitions"),
            game.join("media"),
            game.to_owned(),
        ]
        .into_iter()
        .find(|dir| dir.join("newtiledefinitions.tiles").is_file())
        .ok_or_else(malformed)?;
        let order = [
            "newtiledefinitions.tiles",
            "tiledefinitions_erosion.tiles",
            "tiledefinitions_overlays.tiles",
            "tiledefinitions_b42chunkcaching.tiles",
            "jumbo_trees_big.tiles",
            "jumbo_trees.tiles",
        ];
        let mut files = Vec::new();
        for entry in fs::read_dir(dir)? {
            let path = entry?.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let name = name.to_ascii_lowercase();
            if !name.ends_with(".tiles") || name.ends_with(".patch.tiles") {
                continue;
            }
            files.push((
                order
                    .iter()
                    .position(|f| **f == name)
                    .unwrap_or(order.len()),
                name,
                path,
            ));
            if files.len() > 64 {
                return Err(malformed());
            }
        }
        files.sort();
        let mut result = Self::default();
        for (_, _, path) in files {
            let file = fs::File::open(path)?;
            if file.metadata()?.len() > FILE_LIMIT {
                return Err(malformed());
            }
            let mut raw = Vec::new();
            file.take(FILE_LIMIT + 1).read_to_end(&mut raw)?;
            if raw.len() as u64 > FILE_LIMIT {
                return Err(malformed());
            }
            result.merge(&raw)?;
        }
        Ok(result)
    }
    fn merge(&mut self, mut data: &[u8]) -> io::Result<()> {
        data = data.strip_prefix(b"tdef").ok_or_else(malformed)?;
        if number(&mut data)? != 1 {
            return Err(malformed());
        }
        for _ in 0..count(&mut data, 2048)? {
            let sheet = line(&mut data)?;
            let _image = line(&mut data)?;
            let _cols = number(&mut data)?;
            let _rows = number(&mut data)?;
            let _id = number(&mut data)?;
            for i in 0..count(&mut data, 1024)? {
                let mut flags = Flags::default();
                for _ in 0..count(&mut data, 256)? {
                    let key = line(&mut data)?;
                    let value = line(&mut data)?;
                    flags.set(key, value);
                }
                self.0.insert(format!("{sheet}_{i}"), flags);
                if self.0.len() > 200_000 {
                    return Err(malformed());
                }
            }
        }
        if !data.is_empty() {
            return Err(malformed());
        }
        Ok(())
    }
}
fn number(data: &mut &[u8]) -> io::Result<i32> {
    let (a, b) = data.split_first_chunk::<4>().ok_or_else(malformed)?;
    *data = b;
    Ok(i32::from_le_bytes(*a))
}
fn count(data: &mut &[u8], limit: i32) -> io::Result<i32> {
    let v = number(data)?;
    if !(0..=limit).contains(&v) {
        return Err(malformed());
    }
    Ok(v)
}
fn line<'a>(data: &mut &'a [u8]) -> io::Result<&'a str> {
    let n = data
        .iter()
        .take(514)
        .position(|v| *v == b'\n')
        .ok_or_else(malformed)?;
    let (a, b) = data.split_at_checked(n).ok_or_else(malformed)?;
    *data = b.strip_prefix(b"\n").ok_or_else(malformed)?;
    let a = a.strip_suffix(b"\r").unwrap_or(a);
    if a.len() > 512 {
        return Err(malformed());
    }
    std::str::from_utf8(a).map_err(|_| malformed())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires local Project Zomboid 42.23.0"]
    fn native_house_tile_flags_match_known_42_23_sprites() {
        let dir = std::env::var_os("PZ_GAME_DIR").expect("PZ_GAME_DIR");
        let p = HouseTiles::load(Path::new(&dir)).unwrap();
        assert!(p.find("fencing_01_1").unwrap().tie);
        assert!(p.find("carpentry_02_96").unwrap().blocked);
        assert!(p.find("carpentry_02_13").unwrap().hop_n);
        assert_eq!(
            p.find("camping_01_0").unwrap().property("BedType"),
            Some("badBed")
        );
        assert_eq!(
            p.find("appliances_laundry_01_0")
                .unwrap()
                .property("waterPiped"),
            Some("")
        );
    }
    #[test]
    fn open_door_sheet_uses_the_current_sprite_edge() {
        let door = barricade_core::SquareCoord { x: 5, y: 9, z: 0 };
        let mut tile = Flags::default();
        assert!(tile.open_door_inside(true, 4, 9, door));
        assert!(tile.open_door_inside(false, 5, 8, door));
        tile.set("attachedE", "");
        assert!(tile.open_door_inside(true, 6, 9, door));
        assert!(!tile.open_door_inside(true, 5, 9, door));
        tile.set("GarageDoor", "1");
        assert!(tile.open_door_inside(true, 5, 9, door));
        assert!(!tile.open_door_inside(true, 6, 8, door));
    }
    #[test]
    fn exact_case_rope_tile_flags_do_not_mark_solid_trans_as_solid() {
        let mut stream = b"tdef".to_vec();
        for v in [1i32, 1] {
            stream.extend(v.to_le_bytes());
        }
        stream.extend(b"fixture\nimage\n");
        for v in [1i32, 1, 7, 1, 3] {
            stream.extend(v.to_le_bytes());
        }
        stream.extend(b"solidtrans\n\nHoppableW\n\nTieSheetRope\n\n");
        let mut tiles = HouseTiles::default();
        tiles.merge(&stream).unwrap();
        let p = tiles.find("fixture_0").unwrap();
        assert!(p.hop_w && p.tie && !p.blocked && !p.hop_n);
        assert!(
            HouseTiles::default()
                .merge(&stream[..stream.len() - 1])
                .is_err()
        );
    }
}
