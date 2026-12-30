//! Clean-room parser for Project Zomboid Build 42.23 `vehicle` script definitions.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::catalog::is_txt_file;
use crate::error::FormatError;
use crate::item_schema::split_semicolon_list;
use crate::recipes::{contains_ascii_ci, scripts_root_dir};
use crate::script::{MAX_SCRIPT_BYTES, OrderedBlock, OrderedStmt, parse_ordered_script};

const MAX_DIR_WALK_DEPTH: usize = 32;
const MAX_SCANNED_VEHICLE_FILES: usize = 16_384;
const MAX_TEMPLATE_DEPTH: usize = 16;
const MAX_PARTS_PER_VEHICLE: usize = 256;
const MAX_PASSENGERS_PER_VEHICLE: usize = 64;

/// One resolved `part <id> { ... }` block attached to a [`VehicleDef`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VehiclePartDef {
    pub id: String,
    pub category: Option<String>,
    pub area: Option<String>,
    pub container_capacity: Option<i32>,
    pub container_content_type: Option<String>,
    pub item_types: Vec<String>,
}

/// One resolved Build 42.23 `vehicle <name> { ... }` definition.
#[derive(Debug, Clone, PartialEq)]
pub struct VehicleDef {
    pub full_type: String,
    pub mass: f32,
    pub engine_force: f32,
    pub max_speed: f32,
    pub seats: u8,
    pub extents: [f32; 3],
    pub trunk_capacity: i32,
    pub gas_tank_capacity: f32,
    pub parts: Vec<VehiclePartDef>,
    pub passenger_ids: Vec<String>,
}

/// In-memory lookup table of Build 42.23 vehicle definitions keyed by `<module>.<name>`.
#[derive(Debug, Clone, Default)]
pub struct VehicleCatalog {
    vehicles: BTreeMap<String, VehicleDef>,
}

impl VehicleCatalog {
    /// Parses every `vehicle` and `template vehicle` block in a Project Zomboid script string.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `input` exceeds [`MAX_SCRIPT_BYTES`], has invalid block syntax,
    /// or contains a cyclic template reference.
    pub fn parse_vehicles_str(input: &str) -> Result<Self, FormatError> {
        let mut collector = VehicleCollector::default();
        collector.ingest_str(input)?;
        collector.finish()
    }

    /// Recursively loads all Build 42.23 `vehicle` definitions from `<game_dir>/media/scripts`.
    ///
    /// Prefers `<game_dir>/media/scripts/generated/vehicles` and `<game_dir>/media/scripts/vehicles`
    /// when present, and falls back to scanning `<game_dir>/media/scripts` otherwise.
    ///
    /// # Errors
    ///
    /// Returns [`FormatError`] if `<game_dir>/media/scripts` cannot be read, file limits are
    /// exceeded, or a vehicle script contains invalid syntax or cyclic templates.
    pub fn load_from_game_dir(game_dir: &Path) -> Result<Self, FormatError> {
        let scripts_root = scripts_root_dir(game_dir)?;

        let candidate_dirs = [
            scripts_root.join("generated").join("vehicles"),
            scripts_root.join("vehicles"),
        ];
        let mut roots: Vec<PathBuf> = candidate_dirs
            .into_iter()
            .filter(|dir| fs::metadata(dir).is_ok_and(|m| m.is_dir()))
            .collect();
        if roots.is_empty() {
            roots.push(scripts_root);
        }

        let mut collector = VehicleCollector::default();
        let mut files_scanned = 0usize;

        for root in roots {
            let mut stack: Vec<(PathBuf, usize)> = vec![(root, 0)];
            while let Some((dir, depth)) = stack.pop() {
                if depth > MAX_DIR_WALK_DEPTH {
                    continue;
                }
                let mut entries = Vec::new();
                for entry_res in fs::read_dir(&dir)? {
                    entries.push(entry_res?.path());
                }
                entries.sort();

                let mut subdirs = Vec::new();
                for path in entries {
                    let entry_meta = fs::metadata(&path)?;
                    if entry_meta.is_dir() {
                        subdirs.push((path, depth + 1));
                        continue;
                    }
                    if !entry_meta.is_file() || !is_txt_file(&path) {
                        continue;
                    }
                    if files_scanned >= MAX_SCANNED_VEHICLE_FILES {
                        return Err(FormatError::LimitExceeded {
                            kind: "vehicle script files",
                            len: files_scanned + 1,
                            max: MAX_SCANNED_VEHICLE_FILES,
                        });
                    }
                    files_scanned += 1;

                    if entry_meta.len() > MAX_SCRIPT_BYTES as u64 {
                        continue;
                    }
                    let bytes = fs::read(&path)?;
                    if !contains_ascii_ci(&bytes, b"vehicle") {
                        continue;
                    }
                    let content =
                        std::str::from_utf8(&bytes).map_err(|_| FormatError::InvalidUtf8 {
                            context: "vehicle script",
                        })?;
                    collector.ingest_str(content)?;
                }

                for subdir in subdirs.into_iter().rev() {
                    stack.push(subdir);
                }
            }
        }

        collector.finish()
    }

    /// Looks up a vehicle definition by its qualified name (e.g. `"Base.CarNormal"`).
    #[must_use]
    // korsai-ignore[unwired-code]: public Wave 4 vehicle catalog lookup API consumed by Wave 4 server hookup
    pub fn get(&self, full_type: &str) -> Option<&VehicleDef> {
        self.vehicles.get(full_type)
    }

    /// Returns the number of unique vehicle definitions loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Wave 4 vehicle catalog diagnostics accessor
    pub fn len(&self) -> usize {
        self.vehicles.len()
    }

    /// Returns `true` when no vehicle definitions are loaded.
    #[must_use]
    // korsai-ignore[unwired-code]: public Wave 4 vehicle catalog diagnostics accessor
    pub fn is_empty(&self) -> bool {
        self.vehicles.is_empty()
    }

    /// Iterates over all `(full_type, VehicleDef)` entries in sorted order.
    // korsai-ignore[unwired-code]: public Wave 4 vehicle catalog iterator consumed by Wave 4 server hookup
    pub fn iter(&self) -> impl Iterator<Item = (&str, &VehicleDef)> {
        self.vehicles.iter().map(|(k, v)| (k.as_str(), v))
    }
}

struct RawVehicleEntry {
    module: String,
    name: String,
    block: OrderedBlock,
}

#[derive(Default)]
struct VehicleCollector {
    templates: BTreeMap<String, OrderedBlock>,
    vehicles: Vec<RawVehicleEntry>,
}

impl VehicleCollector {
    fn ingest_str(&mut self, input: &str) -> Result<(), FormatError> {
        let modules = parse_ordered_script(input)?;

        for module in modules {
            for block in module.stmts {
                let OrderedStmt::Block(child) = block else {
                    continue;
                };
                if child.kind.eq_ignore_ascii_case("vehicle") && !child.name.is_empty() {
                    self.vehicles.push(RawVehicleEntry {
                        module: module.name.clone(),
                        name: child.name.clone(),
                        block: child,
                    });
                } else if child.kind.eq_ignore_ascii_case("template") {
                    let Some((sub_kind, tmpl_name)) = split_two_tokens(&child.name) else {
                        continue;
                    };
                    if sub_kind.eq_ignore_ascii_case("vehicle") && !tmpl_name.is_empty() {
                        self.templates.insert(tmpl_name.to_ascii_lowercase(), child);
                    }
                }
            }
        }

        Ok(())
    }

    fn finish(self) -> Result<VehicleCatalog, FormatError> {
        let mut resolved_cache: BTreeMap<String, ResolvedVehicleAcc> = BTreeMap::new();
        let mut vehicles = BTreeMap::new();

        for entry in self.vehicles {
            let mut acc = ResolvedVehicleAcc::default();
            let mut active = Vec::new();
            resolve_block(
                &entry.block,
                &self.templates,
                &mut resolved_cache,
                &mut acc,
                0,
                &mut active,
            )?;

            let full_type = format!("{}.{}", entry.module, entry.name);
            let def = acc.into_vehicle_def(full_type.clone());
            vehicles.insert(full_type, def);
        }

        Ok(VehicleCatalog { vehicles })
    }
}

#[derive(Debug, Clone, Default)]
struct ResolvedVehicleAcc {
    mass: Option<f32>,
    engine_force: Option<f32>,
    max_speed: Option<f32>,
    seats: Option<u8>,
    extents: Option<[f32; 3]>,
    mechanic_type: Option<u8>,
    parts: Vec<VehiclePartDef>,
    passenger_ids: Vec<String>,
}

impl ResolvedVehicleAcc {
    fn merge_from(&mut self, other: &Self) {
        if let Some(v) = other.mass {
            self.mass = Some(v);
        }
        if let Some(v) = other.engine_force {
            self.engine_force = Some(v);
        }
        if let Some(v) = other.max_speed {
            self.max_speed = Some(v);
        }
        if let Some(v) = other.seats {
            self.seats = Some(v);
        }
        if let Some(v) = other.extents {
            self.extents = Some(v);
        }
        if let Some(v) = other.mechanic_type {
            self.mechanic_type = Some(v);
        }
        for part in &other.parts {
            self.upsert_part_def(part);
        }
        for passenger in &other.passenger_ids {
            self.add_passenger(passenger);
        }
    }

    fn upsert_part_def(&mut self, incoming: &VehiclePartDef) {
        if let Some(existing) = self
            .parts
            .iter_mut()
            .find(|p| p.id.eq_ignore_ascii_case(&incoming.id))
        {
            if let Some(cat) = &incoming.category {
                existing.category = Some(cat.clone());
            }
            if let Some(area) = &incoming.area {
                existing.area = Some(area.clone());
            }
            if let Some(cap) = incoming.container_capacity {
                existing.container_capacity = Some(cap);
            }
            if let Some(ct) = &incoming.container_content_type {
                existing.container_content_type = Some(ct.clone());
            }
            if !incoming.item_types.is_empty() {
                existing.item_types = incoming.item_types.clone();
            }
        } else if self.parts.len() < MAX_PARTS_PER_VEHICLE {
            self.parts.push(incoming.clone());
        }
    }

    fn apply_part_block(&mut self, block: &OrderedBlock) {
        let patch = extract_part_patch(block);
        if let Some(prefix) = block.name.strip_suffix('*') {
            for part in &mut self.parts {
                if starts_with_ascii_ci(&part.id, prefix) {
                    patch.apply_to(part);
                }
            }
            return;
        }

        if let Some(existing) = self
            .parts
            .iter_mut()
            .find(|p| p.id.eq_ignore_ascii_case(&block.name))
        {
            patch.apply_to(existing);
        } else if self.parts.len() < MAX_PARTS_PER_VEHICLE {
            let mut part = VehiclePartDef {
                id: block.name.clone(),
                category: None,
                area: None,
                container_capacity: None,
                container_content_type: None,
                item_types: Vec::new(),
            };
            patch.apply_to(&mut part);
            self.parts.push(part);
        }
    }

    fn add_passenger(&mut self, name: &str) {
        if name.is_empty() || name.contains('*') {
            return;
        }
        if self
            .passenger_ids
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(name))
        {
            return;
        }
        if self.passenger_ids.len() < MAX_PASSENGERS_PER_VEHICLE {
            self.passenger_ids.push(name.to_owned());
        }
    }

    fn into_vehicle_def(self, full_type: String) -> VehicleDef {
        let mechanic_type = self.mechanic_type.unwrap_or(1);
        let seats = self
            .seats
            .unwrap_or_else(|| u8::try_from(self.passenger_ids.len()).unwrap_or(u8::MAX));
        let trunk_capacity = resolve_trunk_capacity(&self.parts, mechanic_type);
        let gas_tank_capacity = resolve_gas_tank_capacity(&self.parts, mechanic_type);

        VehicleDef {
            full_type,
            mass: self.mass.unwrap_or(0.0),
            engine_force: self.engine_force.unwrap_or(0.0),
            max_speed: self.max_speed.unwrap_or(0.0),
            seats,
            extents: self.extents.unwrap_or([0.0, 0.0, 0.0]),
            trunk_capacity,
            gas_tank_capacity,
            parts: self.parts,
            passenger_ids: self.passenger_ids,
        }
    }
}

#[derive(Default)]
struct PartPatch {
    category: Option<String>,
    area: Option<String>,
    container_capacity: Option<i32>,
    container_content_type: Option<String>,
    item_types: Option<Vec<String>>,
}

impl PartPatch {
    fn apply_to(&self, part: &mut VehiclePartDef) {
        if let Some(cat) = &self.category {
            part.category = Some(cat.clone());
        }
        if let Some(area) = &self.area {
            part.area = Some(area.clone());
        }
        if let Some(cap) = self.container_capacity {
            part.container_capacity = Some(cap);
        }
        if let Some(ct) = &self.container_content_type {
            part.container_content_type = Some(ct.clone());
        }
        if let Some(items) = &self.item_types {
            part.item_types = items.clone();
        }
    }
}

fn extract_part_patch(block: &OrderedBlock) -> PartPatch {
    let mut patch = PartPatch::default();
    for stmt in &block.stmts {
        match stmt {
            OrderedStmt::Property { key, value } => {
                if key.eq_ignore_ascii_case("category") {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        patch.category = Some(trimmed.to_owned());
                    }
                } else if key.eq_ignore_ascii_case("area") {
                    let trimmed = value.trim();
                    if !trimmed.is_empty() {
                        patch.area = Some(trimmed.to_owned());
                    }
                } else if key.eq_ignore_ascii_case("itemType") {
                    let items = split_semicolon_list(value);
                    if !items.is_empty() {
                        patch.item_types = Some(items);
                    }
                }
            }
            OrderedStmt::Block(child) if child.kind.eq_ignore_ascii_case("container") => {
                for cstmt in &child.stmts {
                    if let OrderedStmt::Property { key, value } = cstmt {
                        if key.eq_ignore_ascii_case("capacity") {
                            if let Some(cap) = parse_i32_lenient(value) {
                                patch.container_capacity = Some(cap);
                            }
                        } else if key.eq_ignore_ascii_case("contentType") {
                            let trimmed = value.trim();
                            if !trimmed.is_empty() {
                                patch.container_content_type = Some(trimmed.to_owned());
                            }
                        }
                    }
                }
            }
            OrderedStmt::Block(_) => {}
        }
    }
    patch
}

fn resolve_template(
    tmpl_key: &str,
    templates: &BTreeMap<String, OrderedBlock>,
    cache: &mut BTreeMap<String, ResolvedVehicleAcc>,
    depth: usize,
    active: &mut Vec<String>,
) -> Result<Option<ResolvedVehicleAcc>, FormatError> {
    if let Some(cached) = cache.get(tmpl_key) {
        return Ok(Some(cached.clone()));
    }
    let Some(raw) = templates.get(tmpl_key) else {
        return Ok(None);
    };
    if active.iter().any(|k| k == tmpl_key) {
        return Err(FormatError::InvalidLayout {
            context: "vehicle template",
            message: format!("cyclic template reference `{tmpl_key}`"),
        });
    }
    if depth >= MAX_TEMPLATE_DEPTH {
        return Err(FormatError::LimitExceeded {
            kind: "vehicle template depth",
            len: depth + 1,
            max: MAX_TEMPLATE_DEPTH,
        });
    }

    active.push(tmpl_key.to_owned());
    let mut acc = ResolvedVehicleAcc::default();
    let result = resolve_block(raw, templates, cache, &mut acc, depth + 1, active);
    active.pop();
    result?;

    cache.insert(tmpl_key.to_owned(), acc.clone());
    Ok(Some(acc))
}

fn resolve_block(
    block: &OrderedBlock,
    templates: &BTreeMap<String, OrderedBlock>,
    cache: &mut BTreeMap<String, ResolvedVehicleAcc>,
    acc: &mut ResolvedVehicleAcc,
    depth: usize,
    active: &mut Vec<String>,
) -> Result<(), FormatError> {
    for stmt in &block.stmts {
        match stmt {
            OrderedStmt::Property { key, value } => {
                if key.eq_ignore_ascii_case("template") || key.eq_ignore_ascii_case("template!") {
                    apply_template_ref(value, templates, cache, acc, depth, active)?;
                } else if key.eq_ignore_ascii_case("mass") {
                    if let Some(v) = parse_f32_finite(value) {
                        acc.mass = Some(v);
                    }
                } else if key.eq_ignore_ascii_case("engineForce") {
                    if let Some(v) = parse_f32_finite(value) {
                        acc.engine_force = Some(v);
                    }
                } else if key.eq_ignore_ascii_case("maxSpeed") {
                    if let Some(v) = parse_f32_finite(value) {
                        acc.max_speed = Some(v);
                    }
                } else if key.eq_ignore_ascii_case("seats") {
                    if let Some(v) = parse_u8_clamped(value) {
                        acc.seats = Some(v);
                    }
                } else if key.eq_ignore_ascii_case("extents") {
                    if let Some(ext) = parse_vec3(value) {
                        acc.extents = Some(ext);
                    }
                } else if key.eq_ignore_ascii_case("mechanicType")
                    && let Some(mt) = parse_u8_clamped(value)
                {
                    acc.mechanic_type = Some(mt);
                }
            }
            OrderedStmt::Block(child) => {
                if child.kind.eq_ignore_ascii_case("part") && !child.name.is_empty() {
                    acc.apply_part_block(child);
                } else if child.kind.eq_ignore_ascii_case("passenger") && !child.name.is_empty() {
                    acc.add_passenger(&child.name);
                }
            }
        }
    }
    Ok(())
}

fn apply_template_ref(
    raw_ref: &str,
    templates: &BTreeMap<String, OrderedBlock>,
    cache: &mut BTreeMap<String, ResolvedVehicleAcc>,
    acc: &mut ResolvedVehicleAcc,
    depth: usize,
    active: &mut Vec<String>,
) -> Result<(), FormatError> {
    let trimmed = raw_ref.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let mut segments = trimmed.split('/');
    let Some(tmpl_name) = segments.next().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let tmpl_key = tmpl_name.to_ascii_lowercase();
    let Some(resolved) = resolve_template(&tmpl_key, templates, cache, depth, active)? else {
        return Ok(());
    };

    match (segments.next(), segments.next()) {
        (None, None) => {
            acc.merge_from(&resolved);
        }
        (Some(sub_kind), Some(sub_id)) if sub_kind.eq_ignore_ascii_case("part") => {
            let sub_id = sub_id.trim();
            if let Some(part) = resolved
                .parts
                .iter()
                .find(|p| p.id.eq_ignore_ascii_case(sub_id))
            {
                acc.upsert_part_def(part);
            }
        }
        (Some(sub_kind), Some(sub_id)) if sub_kind.eq_ignore_ascii_case("passenger") => {
            let sub_id = sub_id.trim();
            if let Some(passenger) = resolved
                .passenger_ids
                .iter()
                .find(|p| p.eq_ignore_ascii_case(sub_id))
            {
                acc.add_passenger(passenger);
            }
        }
        _ => {}
    }

    Ok(())
}

fn resolve_trunk_capacity(parts: &[VehiclePartDef], mechanic_type: u8) -> i32 {
    let Some(trunk) = parts.iter().find(|p| {
        p.id.eq_ignore_ascii_case("TruckBed")
            || p.id.eq_ignore_ascii_case("TruckBedOpen")
            || p.id.eq_ignore_ascii_case("TrailerTrunk")
    }) else {
        return 0;
    };

    if let Some(cap) = trunk.container_capacity
        && cap > 0
    {
        return cap;
    }

    for item_type in &trunk.item_types {
        if let Some(cap) = vanilla_trunk_item_capacity(item_type, mechanic_type) {
            return cap;
        }
    }

    0
}

fn resolve_gas_tank_capacity(parts: &[VehiclePartDef], mechanic_type: u8) -> f32 {
    let Some(tank) = parts.iter().find(|p| {
        p.id.eq_ignore_ascii_case("GasTank")
            || p.container_content_type
                .as_deref()
                .is_some_and(|c| c.eq_ignore_ascii_case("Gasoline"))
    }) else {
        return 0.0;
    };

    if let Some(cap) = tank.container_capacity
        && cap > 0
    {
        return cap as f32;
    }

    // Build 42.23 `template_gastank.txt` lists Small;Normal;Big; prefer the nominal Normal tier
    // when multiple options are present, otherwise fall back to the first recognized tank item.
    let mut fallback = None;
    for item_type in &tank.item_types {
        let short = strip_module_prefix(item_type);
        if let Some(cap) = vanilla_gas_tank_item_capacity(short, mechanic_type) {
            if starts_with_ascii_ci(short, "NormalGasTank") {
                return cap;
            }
            if fallback.is_none() {
                fallback = Some(cap);
            }
        }
    }

    fallback.unwrap_or(0.0)
}

fn strip_module_prefix(item_type: &str) -> &str {
    item_type
        .trim()
        .rsplit_once('.')
        .map_or(item_type.trim(), |(_, short)| short)
}

/// Vanilla Build 42.23 `MaxCapacity` values from `media/scripts/generated/items/normal.txt`.
fn vanilla_trunk_item_capacity(item_type: &str, mechanic_type: u8) -> Option<i32> {
    let short = strip_module_prefix(item_type);
    let (base, tier) = split_item_mechanic_tier(short, mechanic_type);
    match base.to_ascii_lowercase().as_str() {
        "smalltrunk" => Some(match tier {
            2 => 70,
            3 => 30,
            _ => 40,
        }),
        "normaltrunk" => Some(match tier {
            2 => 85,
            3 => 45,
            _ => 55,
        }),
        "bigtrunk" => Some(match tier {
            2 => 150,
            3 => 50,
            _ => 70,
        }),
        "vanseatstrunk" => Some(50),
        "trailertrunk" => Some(100),
        _ => None,
    }
}

/// Vanilla Build 42.23 `MaxCapacity` values from `media/scripts/generated/items/normal.txt`.
fn vanilla_gas_tank_item_capacity(short: &str, mechanic_type: u8) -> Option<f32> {
    let (base, tier) = split_item_mechanic_tier(short, mechanic_type);
    match base.to_ascii_lowercase().as_str() {
        "smallgastank" => Some(match tier {
            2 => 55.0,
            3 => 35.0,
            _ => 39.0,
        }),
        "normalgastank" => Some(match tier {
            2 => 65.0,
            3 => 45.0,
            _ => 49.0,
        }),
        "biggastank" => Some(match tier {
            2 => 75.0,
            3 => 55.0,
            _ => 59.0,
        }),
        _ => None,
    }
}

fn split_item_mechanic_tier(short: &str, default_tier: u8) -> (&str, u8) {
    if let Some(base) = short.strip_suffix('1') {
        (base, 1)
    } else if let Some(base) = short.strip_suffix('2') {
        (base, 2)
    } else if let Some(base) = short.strip_suffix('3') {
        (base, 3)
    } else {
        (short, default_tier)
    }
}

fn parse_f32_finite(raw: &str) -> Option<f32> {
    raw.trim().parse::<f32>().ok().filter(|v| v.is_finite())
}

fn parse_i32_lenient(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    trimmed
        .parse::<i32>()
        .ok()
        .or_else(|| parse_f32_finite(trimmed).map(|v| v as i32))
}

fn parse_u8_clamped(raw: &str) -> Option<u8> {
    let trimmed = raw.trim();
    trimmed.parse::<u8>().ok().or_else(|| {
        let v = trimmed.parse::<i32>().ok()?;
        if v < 0 {
            Some(0)
        } else {
            Some(u8::try_from(v).unwrap_or(u8::MAX))
        }
    })
}

fn parse_vec3(raw: &str) -> Option<[f32; 3]> {
    let mut parts = raw.split_whitespace();
    let x = parse_f32_finite(parts.next()?)?;
    let y = parse_f32_finite(parts.next()?)?;
    let z = parse_f32_finite(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some([x, y, z])
}

fn starts_with_ascii_ci(text: &str, prefix: &str) -> bool {
    text.get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix))
}

fn split_two_tokens(raw: &str) -> Option<(&str, &str)> {
    let trimmed = raw.trim();
    let split_idx = trimmed.find(char::is_whitespace)?;
    let first = trimmed.get(..split_idx)?.trim();
    let rest = trimmed.get(split_idx..)?.trim();
    if first.is_empty() || rest.is_empty() {
        return None;
    }
    Some((first, rest))
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::*;

    #[test]
    fn resolves_templates_subparts_wildcards_overrides_and_capacities() {
        let script = r#"
module Base
{
    vehicle CarNormal
    {
        template! = CarNormal,
        template = PassengerSeat4,
        extents = 0.8901 0.6484 2.6044,
    }

    vehicle StepVan
    {
        template! = StepVan,
        template = PassengerSeat2,
    }

    template vehicle Trunk
    {
        part TruckBed
        {
            area = TruckBed,
            category = bodywork,
            itemType = Base.NormalTrunk,
            container
            {
                conditionAffectsCapacity = true,
            }
        }
        part TrailerTrunk
        {
            area = TruckBed,
            category = bodywork,
            itemType = Base.TrailerTrunk,
            container
            {
                capacity = 100,
            }
        }
    }

    template vehicle GasTank
    {
        part GasTank
        {
            area = GasTank,
            category = gastank,
            itemType = Base.SmallGasTank;Base.NormalGasTank;Base.BigGasTank,
            container
            {
                contentType = Gasoline,
            }
        }
    }

    template vehicle Seat
    {
        part SeatFrontLeft
        {
            area = SeatFrontLeft,
        }
        part SeatFrontRight
        {
            area = SeatFrontRight,
        }
        part SeatRearLeft
        {
            area = SeatRearLeft,
        }
        part SeatRearRight
        {
            area = SeatRearRight,
        }
        part Seat*
        {
            category = seat,
            itemType = Base.NormalCarSeat,
        }
    }

    template vehicle PassengerSeat2
    {
        passenger FrontLeft {}
        passenger FrontRight {}
        passenger * { hasRoof = true, }
    }

    template vehicle PassengerSeat4
    {
        template = PassengerSeat2,
        passenger RearLeft {}
        passenger RearRight {}
    }

    template vehicle CarNormal
    {
        mechanicType = 1,
        mass = 800,
        engineForce = 4000,
        maxSpeed = 90.0,
        seats = 4,
        template = Trunk/part/TruckBed,
        template = Seat/part/SeatFrontLeft,
        template = Seat/part/SeatFrontRight,
        template = Seat/part/SeatRearLeft,
        template = Seat/part/SeatRearRight,
        template = GasTank,
        part GloveBox
        {
            area = SeatFrontRight,
            container
            {
                capacity = 5,
            }
        }
    }

    template vehicle StepVan
    {
        mechanicType = 2,
        mass = 1160,
        engineForce = 3700,
        maxSpeed = 70.0,
        seats = 2,
        extents = 0.8901 0.9341 2.3297,
        template = Trunk/part/TruckBed,
        template = Seat/part/SeatFrontLeft,
        template = Seat/part/SeatFrontRight,
        template = GasTank,
        part TruckBed
        {
            itemType = Base.BigTrunk,
            container
            {
                capacity = 160,
            }
        }
    }
}
"#;

        let catalog = VehicleCatalog::parse_vehicles_str(script).unwrap();
        assert!(!catalog.is_empty());
        assert_eq!(catalog.len(), 2);
        let keys: Vec<&str> = catalog.iter().map(|(k, _)| k).collect();
        assert_eq!(keys, vec!["Base.CarNormal", "Base.StepVan"]);

        let car = catalog.get("Base.CarNormal").unwrap();
        assert_eq!(car.mass, 800.0);
        assert_eq!(car.engine_force, 4000.0);
        assert_eq!(car.max_speed, 90.0);
        assert_eq!(car.seats, 4);
        assert_eq!(car.extents, [0.8901, 0.6484, 2.6044]);
        assert_eq!(car.trunk_capacity, 55);
        assert_eq!(car.gas_tank_capacity, 49.0);
        assert_eq!(
            car.passenger_ids,
            vec!["FrontLeft", "FrontRight", "RearLeft", "RearRight"]
        );
        let seat_fl = car.parts.iter().find(|p| p.id == "SeatFrontLeft").unwrap();
        assert_eq!(seat_fl.category.as_deref(), Some("seat"));
        assert_eq!(seat_fl.area.as_deref(), Some("SeatFrontLeft"));
        assert_eq!(seat_fl.item_types, vec!["Base.NormalCarSeat"]);
        let gas = car.parts.iter().find(|p| p.id == "GasTank").unwrap();
        assert_eq!(gas.container_content_type.as_deref(), Some("Gasoline"));
        assert_eq!(
            gas.item_types,
            vec!["Base.SmallGasTank", "Base.NormalGasTank", "Base.BigGasTank"]
        );
        let glove = car.parts.iter().find(|p| p.id == "GloveBox").unwrap();
        assert_eq!(glove.container_capacity, Some(5));

        let stepvan = catalog.get("Base.StepVan").unwrap();
        assert_eq!(stepvan.mass, 1160.0);
        assert_eq!(stepvan.seats, 2);
        assert_eq!(stepvan.trunk_capacity, 160);
        assert_eq!(stepvan.gas_tank_capacity, 65.0);
        assert_eq!(stepvan.passenger_ids, vec!["FrontLeft", "FrontRight"]);
        let trunk = stepvan.parts.iter().find(|p| p.id == "TruckBed").unwrap();
        assert_eq!(trunk.container_capacity, Some(160));
        assert_eq!(trunk.item_types, vec!["Base.BigTrunk"]);
        assert_eq!(trunk.area.as_deref(), Some("TruckBed"));
    }

    #[test]
    fn rejects_malformed_truncated_oversized_and_cyclic_inputs_without_panicking() {
        let truncated =
            "module Base { vehicle Broken { mass = 800, part TruckBed { container { capacity = 50";
        assert!(matches!(
            VehicleCatalog::parse_vehicles_str(truncated),
            Err(FormatError::ScriptSyntax { .. })
        ));

        let stray_brace = "} module Base { vehicle A {} }";
        assert!(matches!(
            VehicleCatalog::parse_vehicles_str(stray_brace),
            Err(FormatError::ScriptSyntax { .. })
        ));

        let unterminated_comment = "module Base { /* oops vehicle A {} }";
        assert!(matches!(
            VehicleCatalog::parse_vehicles_str(unterminated_comment),
            Err(FormatError::ScriptSyntax { .. })
        ));

        let empty_key = "module Base { vehicle A { = 123, } }";
        assert!(matches!(
            VehicleCatalog::parse_vehicles_str(empty_key),
            Err(FormatError::ScriptSyntax { .. })
        ));

        let cyclic = r#"
module Base {
    template vehicle A { template = B, }
    template vehicle B { template = A, }
    vehicle LoopCar { template! = A, }
}
"#;
        assert!(matches!(
            VehicleCatalog::parse_vehicles_str(cyclic),
            Err(FormatError::InvalidLayout {
                context: "vehicle template",
                ..
            })
        ));

        let malformed_numbers = r#"
module Base {
    vehicle Weird {
        mass = NaN,
        engineForce = inf,
        maxSpeed = nope,
        seats = -5,
        extents = 1.0 2.0,
        template = NonExistentTemplate,
        part GasTank {
            container {
                capacity = 42,
                contentType = Gasoline,
            }
        }
    }
}
"#;
        let parsed = VehicleCatalog::parse_vehicles_str(malformed_numbers).unwrap();
        let weird = parsed.get("Base.Weird").unwrap();
        assert_eq!(weird.mass, 0.0);
        assert_eq!(weird.engine_force, 0.0);
        assert_eq!(weird.max_speed, 0.0);
        assert_eq!(weird.seats, 0);
        assert_eq!(weird.extents, [0.0, 0.0, 0.0]);
        assert_eq!(weird.gas_tank_capacity, 42.0);
        assert_eq!(weird.trunk_capacity, 0);
    }

    #[test]
    fn loads_across_multiple_files_from_game_dir() {
        static NEXT_DIR_ID: AtomicU64 = AtomicU64::new(1);

        let missing =
            VehicleCatalog::load_from_game_dir(Path::new("nonexistent_pz_game_dir_tz27b"));
        assert!(matches!(missing, Err(FormatError::Io(_))));

        let unique = NEXT_DIR_ID.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "barricade_formats_vehicles_test_{}_{}",
            std::process::id(),
            unique
        ));
        let vdir = root
            .join("media")
            .join("scripts")
            .join("generated")
            .join("vehicles");
        fs::create_dir_all(&vdir).unwrap();

        // Alphabetically the vehicle file sorts before the template file (`a_` < `z_`).
        fs::write(
            vdir.join("a_vehicle.txt"),
            r#"module Base {
    vehicle TestVan {
        template! = TestVanBase,
        passenger FrontLeft {}
        passenger FrontRight {}
    }
}"#,
        )
        .unwrap();
        fs::write(
            vdir.join("z_template.txt"),
            r#"module Base {
    template vehicle TestVanBase {
        mechanicType = 2,
        mass = 950,
        engineForce = 3200,
        maxSpeed = 65.0,
        extents = 0.9 0.8 2.3,
        part TruckBed {
            container { capacity = 130, }
        }
        part GasTank {
            itemType = Base.NormalGasTank,
            container { contentType = Gasoline, }
        }
    }
}"#,
        )
        .unwrap();

        let catalog = VehicleCatalog::load_from_game_dir(&root).unwrap();
        assert_eq!(catalog.len(), 1);
        let van = catalog.get("Base.TestVan").unwrap();
        assert_eq!(van.mass, 950.0);
        assert_eq!(van.seats, 2);
        assert_eq!(van.trunk_capacity, 130);
        assert_eq!(van.gas_tank_capacity, 65.0);
        assert_eq!(van.passenger_ids, vec!["FrontLeft", "FrontRight"]);

        let _ = fs::remove_dir_all(&root);
    }
}
