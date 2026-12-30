//! Single-door state transitions, grouped destruction and square-local object indices.

use barricade_core::{OnlineId, SquareCoord};

use super::{
    DoorKey, DoorState, DoorToggleResult, ObjectKey, WorldError, WorldState, advance_revision,
    double_door_offsets,
};

impl WorldState {
    pub(crate) fn doors(&self) -> impl ExactSizeIterator<Item = (&DoorKey, &DoorState)> {
        self.doors.iter()
    }

    pub(crate) fn door_for_object(&self, square: SquareCoord, index: u8) -> Option<DoorKey> {
        [false, true]
            .into_iter()
            .map(|north| DoorKey { square, north })
            .find(|key| {
                self.door_state(*key)
                    .is_some_and(|door| door.object_index == index)
            })
    }

    pub fn door_state(&self, key: DoorKey) -> Option<&DoorState> {
        self.doors.get(&key)
    }

    pub fn toggle_door(
        &mut self,
        key: DoorKey,
        actor: OnlineId,
    ) -> Result<DoorToggleResult, WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        if !SquareCoord::is_valid_z(key.square.z) {
            return Err(WorldError::InvalidSquare(key.square));
        }
        let mut door = match self.door_state(key) {
            Some(door) if door.health <= 0 => return Err(WorldError::InvalidSquare(key.square)),
            Some(door) => *door,
            None if !self.object_slot_available(ObjectKey {
                square: key.square,
                object_index: key.default_index(),
            }) =>
            {
                return Err(WorldError::InvalidSquare(key.square));
            }
            None => DoorState {
                object_index: key.default_index(),
                ..DoorState::default()
            },
        };
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        door.revision = door
            .revision
            .checked_add(1)
            .ok_or(WorldError::CounterExhausted)?;
        door.is_open = !door.is_open;
        door.last_actor = Some(actor);
        self.doors.insert(key, door);
        self.changed();
        let mut notify_players: Vec<_> = self
            .subscribers_for_chunk(key.square.chunk_coord())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        notify_players.sort_unstable();
        Ok(DoorToggleResult {
            key,
            is_open: door.is_open,
            revision: door.revision,
            notify_players,
        })
    }

    fn removed_door_indices(&self, square: SquareCoord) -> [Option<u8>; 2] {
        let mut removed = [false, true].map(|north| {
            self.door_state(DoorKey { square, north })
                .filter(|door| door.destroyed())
                .map(|door| door.object_index)
        });
        removed.sort_unstable();
        removed
    }

    pub(super) fn removed_before(&self, square: SquareCoord, base: i32) -> i32 {
        self.removed_door_indices(square)
            .into_iter()
            .flatten()
            .filter(|index| i32::from(*index) < base)
            .count() as i32
    }

    pub(crate) fn wire_object_index(&self, square: SquareCoord, base: u8) -> i16 {
        i16::from(base) - self.removed_before(square, i32::from(base)) as i16
    }

    pub(crate) fn base_object_index(&self, square: SquareCoord, live: u8) -> Option<u8> {
        let mut base = live;
        for removed in self.removed_door_indices(square).into_iter().flatten() {
            if removed <= base {
                base = base.checked_add(1)?;
            }
        }
        Some(base)
    }

    pub(super) fn damage_door(
        &mut self,
        object: ObjectKey,
        actor: Option<OnlineId>,
        damage: i32,
    ) -> Result<Vec<ObjectKey>, WorldError> {
        let key = self
            .door_for_object(object.square, object.object_index)
            .ok_or(WorldError::InvalidSquare(object.square))?;
        let door = self
            .door_state(key)
            .copied()
            .filter(|d| !d.destroyed())
            .ok_or(WorldError::InvalidSquare(key.square))?;
        let mut parts = vec![key];
        let lethal = damage >= door.health;
        if lethal {
            self.destruction_parts(key, door, &mut parts);
        }
        if parts
            .iter()
            .any(|k| self.door_state(*k).is_none_or(|d| d.revision == u64::MAX))
        {
            return Err(WorldError::CounterExhausted);
        }
        let mut changed = Vec::with_capacity(parts.len());
        for part in parts {
            let d = self
                .doors
                .get_mut(&part)
                .ok_or(WorldError::InvalidSquare(part.square))?;
            advance_revision(&mut d.revision)?;
            d.last_actor = actor;
            if lethal {
                d.health = 0;
                d.is_locked = false;
                d.is_open = true;
            } else {
                d.health -= damage;
            }
            changed.push(ObjectKey {
                square: part.square,
                object_index: d.object_index,
            });
        }
        Ok(changed)
    }

    fn destruction_parts(&self, key: DoorKey, door: DoorState, parts: &mut Vec<DoorKey>) {
        if let Some(seg @ 1..=8) = door.double_door_index {
            let idx = usize::from((seg - 1) % 4);
            // IsoDoor.destroyDoubleDoor: the hinge tears off its leaf, not the opposite wing.
            let [first, second, third, fourth] =
                double_door_offsets(key.north, door.is_open || seg >= 5);
            let (paired, hinge, leaf) = match idx {
                0 => (1, first, second),
                3 => (2, fourth, third),
                _ => return,
            };
            let Some(other) = offset(key, leaf.0 - hinge.0, leaf.1 - hinge.1) else {
                return;
            };
            if self.door_state(other).is_some_and(|d| {
                !d.destroyed()
                    && d.is_open == door.is_open
                    && d.double_door_index
                        .is_some_and(|s| s >= 1 && usize::from((s - 1) % 4) == paired)
            }) {
                parts.push(other);
            }
        } else if let Some(seg @ 1..=6) = door.garage_door_index {
            for sign in [-1, 1] {
                let (dx, dy) = if key.north { (sign, 0) } else { (0, -sign) };
                let (mut cursor, mut slot) = (key, (seg - 1) % 3 + 1);
                while (sign < 0 && slot > 1) || (sign > 0 && slot < 3) {
                    let Some(next) = offset(cursor, dx, dy) else {
                        break;
                    };
                    let Some(n) = self
                        .door_state(next)
                        .filter(|d| !d.destroyed())
                        .and_then(|d| d.garage_door_index)
                        .filter(|n| (1..=6).contains(n))
                        .map(|n| (n - 1) % 3 + 1)
                    else {
                        break;
                    };
                    if sign < 0 && n > slot || sign > 0 && n < slot {
                        break;
                    }
                    parts.push(next);
                    cursor = next;
                    slot = n;
                }
            }
        }
    }
}

fn offset(mut key: DoorKey, dx: i32, dy: i32) -> Option<DoorKey> {
    key.square.x = key.square.x.checked_add(dx)?;
    key.square.y = key.square.y.checked_add(dy)?;
    Some(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hinge_takes_only_its_leaf_but_garage_takes_all_connected_panels() {
        for garage in [false, true] {
            let mut world = WorldState::default();
            // Build 42.23 wide garages may repeat the middle segment (1, 2, 2, 3).
            let segments: [u8; 4] = if garage { [1, 2, 2, 3] } else { [1, 2, 3, 4] };
            for (i, segment) in segments.into_iter().enumerate() {
                let key = DoorKey {
                    square: SquareCoord {
                        x: i as i32,
                        y: 1,
                        z: 0,
                    },
                    north: true,
                };
                assert!(world.register_door_with_meta(
                    key,
                    2,
                    false,
                    false,
                    (!garage).then_some(segment),
                    garage.then_some(segment)
                ));
            }
            let key = ObjectKey {
                square: SquareCoord {
                    x: i32::from(garage),
                    y: 1,
                    z: 0,
                },
                object_index: 2,
            };
            let updates = world.damage_object(key, None, 500).unwrap();
            assert_eq!(updates.len(), if garage { 4 } else { 2 });
            for (key, d) in world.doors() {
                assert_eq!(d.destroyed(), garage || key.square.x < 2);
            }
        }
    }
}
