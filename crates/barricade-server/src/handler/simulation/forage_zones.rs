//! Authored stock map forage zones. The map file is data, never executed as Lua.
use barricade_formats::{FormatError, loot::mix64};
use std::collections::BTreeMap;
use std::path::Path;

const INDEX_SIZE: i32 = 256;
const MAX_MAP_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Debug, Clone)]
pub(super) struct Zone {
    pub id: u64,
    pub name: &'static str,
    pub bounds: [i32; 4],
    points: Vec<[i32; 2]>,
    line_width: i32,
}
impl Zone {
    pub fn all(&self, x: i32, y: i32) -> bool {
        let [x1, y1, x2, y2] = self.bounds;
        if x < x1 || x >= x2 || y < y1 || y >= y2 {
            return false;
        }
        if self.points.is_empty() {
            return true;
        }
        let (px, py) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
        if self.line_width > 0 {
            let width = f64::from(self.line_width) * 0.5;
            return self.points.windows(2).any(|p| {
                let [a, b] = [p[0], p[1]];
                let (dx, dy) = (f64::from(b[0] - a[0]), f64::from(b[1] - a[1]));
                let (tx, ty) = (px - f64::from(a[0]), py - f64::from(a[1]));
                let t = ((tx * dx + ty * dy) / (dx * dx + dy * dy).max(0.001)).clamp(0.0, 1.0);
                (tx - dx * t).hypot(ty - dy * t) <= width
            });
        }
        let mut inside = false;
        for (a, b) in self.points.iter().zip(self.points.iter().cycle().skip(1)) {
            let (ax, ay, bx, by) = (
                f64::from(a[0]),
                f64::from(a[1]),
                f64::from(b[0]),
                f64::from(b[1]),
            );
            if (ay > py) != (by > py) && px < (bx - ax) * (py - ay) / (by - ay) + ax {
                inside = !inside;
            }
        }
        inside
    }

    pub fn area(&self) -> f64 {
        if self.line_width > 0 {
            self.points
                .windows(2)
                .map(|p| f64::from(p[1][0] - p[0][0]).hypot(f64::from(p[1][1] - p[0][1])))
                .sum::<f64>()
                * f64::from(self.line_width)
        } else if self.points.is_empty() {
            f64::from(self.bounds[2] - self.bounds[0]) * f64::from(self.bounds[3] - self.bounds[1])
        } else {
            self.points
                .iter()
                .zip(self.points.iter().cycle().skip(1))
                .map(|(a, b)| f64::from(a[0]) * f64::from(b[1]) - f64::from(a[1]) * f64::from(b[0]))
                .sum::<f64>()
                .abs()
                * 0.5
        }
    }

    /// Stock per-biome density range and daily refill percentage.
    pub fn density(&self) -> (f64, f64, u32) {
        match self.name {
            "DeepForest" | "Forest" => (8.0, 10.0, 7),
            "OrganicForest" => (8.0, 10.0, 5),
            "FarmLand" | "Farm" => (5.0, 7.5, 5),
            "Nav" | "ForagingNav" | "TownZone" => (3.0, 5.0, 3),
            "TrailerPark" => (1.5, 5.0, 3),
            _ => (6.0, 8.0, 5),
        }
    }
}

fn biome(name: &str) -> Option<&'static str> {
    [
        "DeepForest",
        "Forest",
        "FarmLand",
        "Farm",
        "Nav",
        "ForagingNav",
        "TownZone",
        "TrailerPark",
        "Vegitation",
        "PHForest",
        "PHMixForest",
        "PRForest",
        "FarmMixForest",
        "FarmForest",
        "BirchForest",
        "BirchMixForest",
        "OrganicForest",
    ]
    .into_iter()
    .find(|b| *b == name)
}
fn number(line: &str, key: &str) -> Option<i32> {
    line.split_once(key)?
        .1
        .split([',', '}', ' '])
        .next()?
        .parse()
        .ok()
}
fn string<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    line.split_once(key)?.1.split('"').next()
}
fn zone(line: &str, index: usize) -> Option<Zone> {
    let name = biome(string(line, "type = \"")?)?;
    if number(line, "z = ")? != 0 {
        return None;
    }
    let mut points = Vec::new();
    let mut line_width = 0;
    let bounds = if let Some(geometry) = string(line, "geometry = \"") {
        if !matches!(geometry, "polygon" | "polyline") {
            return None;
        }
        if geometry == "polyline" {
            line_width = number(line, "lineWidth = ")?;
            if !(1..=64).contains(&line_width) {
                return None;
            }
        }
        let values = line
            .split_once("points = {")?
            .1
            .split('}')
            .next()?
            .split(',')
            .map(|v| v.trim().parse::<i32>().ok())
            .collect::<Option<Vec<_>>>()?;
        if values.len() % 2 != 0 || !(4..=1024).contains(&values.len()) {
            return None;
        }
        for xy in values.as_chunks::<2>().0 {
            if xy.iter().any(|v| !(-1_000_000..=1_000_000).contains(v)) {
                return None;
            }
            points.push(*xy);
        }
        let ext = (line_width + 1) / 2;
        [
            points.iter().map(|p| p[0]).min()? - ext,
            points.iter().map(|p| p[1]).min()? - ext,
            points.iter().map(|p| p[0]).max()? + ext,
            points.iter().map(|p| p[1]).max()? + ext,
        ]
    } else {
        let x = number(line, "x = ")?;
        let y = number(line, "y = ")?;
        [
            x,
            y,
            x.checked_add(number(line, "width = ")?)?,
            y.checked_add(number(line, "height = ")?)?,
        ]
    };
    if bounds.iter().any(|v| !(-1_000_000..=1_000_000).contains(v))
        || bounds[0] >= bounds[2]
        || bounds[1] >= bounds[3]
    {
        return None;
    }
    let id = mix64((index as u64) ^ ((bounds[0] as u64) << 32) ^ bounds[1] as u64);
    Some(Zone {
        id,
        name,
        bounds,
        points,
        line_width,
    })
}

#[derive(Default)]
pub(super) struct Zones {
    records: Vec<Zone>,
    tiles: BTreeMap<(i32, i32), Vec<usize>>,
    synthetic: bool,
}
impl Zones {
    pub fn load(game: Option<&Path>) -> Result<Self, FormatError> {
        let Some(game) = game else {
            return Ok(Self {
                synthetic: true,
                ..Self::default()
            });
        };
        let path = game.join("media/maps/Muldraugh, KY/objects.lua");
        if !path.is_file() {
            return Ok(Self::default());
        }
        if std::fs::metadata(&path)?.len() > MAX_MAP_BYTES {
            return Err(FormatError::InvalidLayout {
                context: "forage zones",
                message: "map object file too large".into(),
            });
        }
        let data = std::fs::read_to_string(path)?;
        let mut result = Self::default();
        for (index, line) in data.lines().enumerate() {
            let Some(z) = zone(line, index) else { continue };
            let [x1, y1, x2, y2] = z.bounds;
            let (a, b, c, d) = (
                x1.div_euclid(INDEX_SIZE),
                y1.div_euclid(INDEX_SIZE),
                (x2 - 1).div_euclid(INDEX_SIZE),
                (y2 - 1).div_euclid(INDEX_SIZE),
            );
            if (i64::from(c - a + 1) * i64::from(d - b + 1)) > 4096 {
                continue;
            }
            let n = result.records.len();
            for y in b..=d {
                for x in a..=c {
                    result.tiles.entry((x, y)).or_default().push(n);
                }
            }
            result.records.push(z);
        }
        if result.records.is_empty() {
            return Err(FormatError::InvalidLayout {
                context: "forage zones",
                message: "no recognized stock forage zones".into(),
            });
        }
        Ok(result)
    }

    pub fn at(&self, x: i32, y: i32) -> Option<Zone> {
        if !(-1_000_000..1_000_000).contains(&x) || !(-1_000_000..1_000_000).contains(&y) {
            return None;
        }
        if self.synthetic {
            let x = x.div_euclid(64) * 64;
            let y = y.div_euclid(64) * 64;
            return Some(Zone {
                id: mix64(((x as u64) << 32) ^ y as u64),
                name: "DeepForest",
                bounds: [x, y, x + 64, y + 64],
                points: Vec::new(),
                line_width: 0,
            });
        }
        self.tiles
            .get(&(x.div_euclid(INDEX_SIZE), y.div_euclid(INDEX_SIZE)))?
            .iter()
            .rev()
            .filter_map(|i| self.records.get(*i))
            .find(|z| z.all(x, y))
            .cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_rectangle_polygon_and_polyline_geometry() {
        let rect = zone(
            r#"{ name = "", type = "DeepForest", x = 10, y = 20, z = 0, width = 8, height = 15 }"#,
            1,
        )
        .unwrap();
        assert_eq!(rect.area(), 120.0);
        assert!(rect.all(10, 20));
        assert!(!rect.all(18, 20));
        let poly=zone(r#"{ name = "", type = "Forest", z = 0, geometry = "polygon", points = { 0, 0, 10, 0, 0, 10 } }"#,2).unwrap();
        assert_eq!(poly.area(), 50.0);
        assert!(poly.all(1, 1));
        assert!(!poly.all(8, 8));
        let road=zone(r#"{ name = "", type = "Nav", z = 0, geometry = "polyline", lineWidth = 6, points = { 0, 0, 10, 0 } }"#,3).unwrap();
        assert!(road.all(5, 2));
        assert!(!road.all(5, 4));
    }
}
