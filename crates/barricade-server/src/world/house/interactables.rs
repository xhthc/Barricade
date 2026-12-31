impl WorldState {
    /// Map registration must not reset a door restored from a snapshot.
    pub fn register_door(&mut self, key: DoorKey, is_open: bool, is_locked: bool) {
        self.register_door_object(key, key.default_index(), is_open, is_locked);
    }

    pub fn register_door_object(
        &mut self,
        key: DoorKey,
        object_index: u8,
        is_open: bool,
        is_locked: bool,
    ) -> bool {
        self.register_door_with_meta(key, object_index, is_open, is_locked, None, None)
    }

    pub fn register_door_with_meta(
        &mut self,
        key: DoorKey,
        object_index: u8,
        is_open: bool,
        is_locked: bool,
        double_door_index: Option<u8>,
        garage_door_index: Option<u8>,
    ) -> bool {
        if !SquareCoord::is_valid_z(key.square.z) || object_index > i8::MAX as u8 {
            return false;
        }
        if let Some(existing) = self.doors.get_mut(&key) {
            if existing.object_index == object_index {
                if existing.double_door_index.is_none() {
                    existing.double_door_index = double_door_index;
                }
                if existing.garage_door_index.is_none() {
                    existing.garage_door_index = garage_door_index;
                }
            }
            return false;
        }
        let door = DoorState {
            object_index,
            is_open,
            is_locked,
            double_door_index,
            garage_door_index,
            ..DoorState::default()
        };
        if !self.restore_door(key, door) {
            return false;
        }
        self.changed();
        true
    }

    pub(super) fn restore_door(&mut self, key: DoorKey, door: DoorState) -> bool {
        if self.object_slot_available(ObjectKey {
            square: key.square,
            object_index: door.object_index,
        }) && let Entry::Vacant(slot) = self.doors.entry(key)
        {
            slot.insert(door);
            return true;
        }
        false
    }

    /// Registers interactive windows, stoves, light switches, and per-square static object counts
    /// extracted from a synthesized chunk without overwriting already-mutated runtime state.
    pub fn register_chunk_interactables(
        &mut self,
        windows: Vec<ExtractedWindow>,
        stoves: Vec<ExtractedStove>,
        light_switches: Vec<ExtractedLightSwitch>,
        square_object_counts: HashMap<SquareCoord, u16>,
    ) {
        for (sq, cnt) in square_object_counts {
            self.square_object_counts.entry(sq).or_insert(cnt);
        }
        for win in windows {
            if let Some(key) = ObjectKey::from_map(win.square, win.obj_index) {
                self.register_window(key, win.north, win.perma_locked);
            }
        }
        for stove in stoves {
            if let Some(key) = ObjectKey::from_map(stove.square, stove.obj_index) {
                self.register_stove(key);
            }
        }
        for ls in light_switches {
            if let Some(key) = ObjectKey::from_map(ls.square, ls.obj_index) {
                self.register_light_switch(key, ls.light_room, ls.room_id);
            }
        }
    }

    pub fn stove_state(&self, key: ObjectKey) -> Option<&StoveState> {
        self.stoves.get(&key)
    }

    pub fn light_switch_state(&self, key: ObjectKey) -> Option<&LightSwitchState> {
        self.light_switches.get(&key)
    }

    pub fn window_state(&self, key: ObjectKey) -> Option<&WindowState> {
        self.windows.get(&key)
    }

    pub(crate) fn register_stove(&mut self, key: ObjectKey) -> bool {
        self.restore_stove(key, StoveState::default())
    }

    pub(crate) fn register_light_switch(
        &mut self,
        key: ObjectKey,
        light_room: bool,
        room_id: i64,
    ) -> bool {
        self.restore_light_switch(
            key,
            LightSwitchState {
                light_room,
                room_id,
                ..LightSwitchState::default()
            },
        )
    }

    /// Vanilla LockedHouses frequencies (IsoDoor and IsoWindow): Never, ExtremelyRare,
    /// Rare, Sometimes, Often, VeryOften.
    pub(crate) fn locked_house_chance(&self) -> u8 {
        match self.sandbox().and_then(|cfg| cfg.get_i32("LockedHouses")) {
            Some(2) => 5,
            Some(3) => 10,
            Some(4) => 50,
            Some(5) => 60,
            Some(6) => 70,
            _ => 0,
        }
    }
    /// Only unmodified map state can acquire its initial building lock. A destroyed,
    /// previously opened or player-modified entry is never relocked on a later stream.
    pub(crate) fn seed_locked_house_entry(&mut self, key: ObjectKey) {
        if let Some(door) = self
            .door_for_object(key.square, key.object_index)
            .and_then(|k| self.doors.get_mut(&k))
        {
            if door.revision == 0 && !door.is_open && !door.destroyed() {
                door.is_locked = true;
                door.revision = 1;
                self.changed();
            }
        } else if let Some(window) = self.windows.get_mut(&key)
            && window.revision == 0
            && !window.is_open
            && !window.destroyed
        {
            window.is_locked = true;
            window.revision = 1;
            self.changed();
        }
    }

    pub(crate) fn register_window(
        &mut self,
        key: ObjectKey,
        north: bool,
        perma_locked: bool,
    ) -> bool {
        self.restore_window(
            key,
            WindowState {
                north,
                perma_locked,
                ..WindowState::default()
            },
        )
    }

    pub(super) fn object_slot_available(&self, key: ObjectKey) -> bool {
        SquareCoord::is_valid_z(key.square.z)
            && key.object_index <= i8::MAX as u8
            && !self.stoves.contains_key(&key)
            && !self.light_switches.contains_key(&key)
            && !self.windows.contains_key(&key)
            && self.door_for_object(key.square, key.object_index).is_none()
    }

    pub(super) fn restore_stove(&mut self, key: ObjectKey, state: StoveState) -> bool {
        self.object_slot_available(key) && self.stoves.insert(key, state).is_none()
    }

    pub(super) fn restore_light_switch(&mut self, key: ObjectKey, state: LightSwitchState) -> bool {
        self.object_slot_available(key) && self.light_switches.insert(key, state).is_none()
    }

    pub(super) fn restore_window(&mut self, key: ObjectKey, state: WindowState) -> bool {
        self.object_slot_available(key) && self.windows.insert(key, state).is_none()
    }

    pub(super) fn sorted_chunk_subscribers(&self, square: SquareCoord) -> Vec<OnlineId> {
        let mut notify: Vec<_> = self
            .subscribers_for_chunk(square.chunk_coord())
            .into_iter()
            .flatten()
            .copied()
            .collect();
        notify.sort_unstable();
        notify
    }

    pub fn toggle_stove(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(StoveState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let stove = self
            .stoves
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut stove.revision)?;
        stove.activated = !stove.activated;
        if stove.activated && stove.max_temperature <= 0.0 {
            stove.max_temperature = 200.0;
        }
        let snapshot = *stove;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    pub fn toggle_light_switch(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(LightSwitchState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let ls = self
            .light_switches
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut ls.revision)?;
        ls.activated = !ls.activated;
        let snapshot = *ls;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    pub fn toggle_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        if win.perma_locked || win.is_locked || win.destroyed {
            return Err(WorldError::InvalidSquare(key.square));
        }
        advance_revision(&mut win.revision)?;
        win.is_locked = false;
        win.is_open = !win.is_open;
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` stove settings update (clamping `max_temperature`
    /// to `0.0..=500.0` and `seconds_timer >= 0`).
    pub fn sync_stove(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        activated: bool,
        seconds_timer: i32,
        max_temperature: f32,
    ) -> Result<(StoveState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let stove = self
            .stoves
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut stove.revision)?;
        stove.activated = activated;
        stove.seconds_timer = seconds_timer.max(0);
        stove.max_temperature = if max_temperature.is_finite() {
            max_temperature.clamp(0.0, 500.0)
        } else {
            0.0
        };
        let snapshot = *stove;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` light switch state update.
    pub fn sync_light_switch(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        activated: bool,
    ) -> Result<(LightSwitchState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let ls = self
            .light_switches
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut ls.revision)?;
        ls.activated = activated;
        let snapshot = *ls;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Applies a client `0x00C5 SyncIsoObject` window state update while enforcing server-owned
    /// invariants (`perma_locked` cannot be cleared; destroyed windows stay destroyed and closed).
    pub fn sync_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        open: bool,
        locked: bool,
        destroyed: bool,
        glass_removed: bool,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        advance_revision(&mut win.revision)?;
        if destroyed {
            win.destroy();
        }
        if win.destroyed {
            if glass_removed {
                win.glass_removed = true;
            }
        } else if !win.perma_locked && !win.is_locked {
            win.is_open = open;
            win.is_locked = if open { false } else { locked };
        }
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Smashes an intact window (`remove_glass = false`) or clears broken glass from an already
    /// smashed window (`remove_glass = true`).
    pub fn smash_window(
        &mut self,
        key: ObjectKey,
        actor: OnlineId,
        remove_glass: bool,
    ) -> Result<(WindowState, Vec<OnlineId>), WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        let win = self
            .windows
            .get_mut(&key)
            .ok_or(WorldError::InvalidSquare(key.square))?;
        if remove_glass != win.destroyed || win.glass_removed {
            return Err(WorldError::InvalidSquare(key.square));
        }
        advance_revision(&mut win.revision)?;
        if remove_glass {
            win.glass_removed = true;
        } else {
            win.destroy();
        }
        let snapshot = *win;
        self.changed();
        Ok((snapshot, self.sorted_chunk_subscribers(key.square)))
    }

    /// Toggles a single door, a 4-part `DoubleDoor` (syncing hinge 1 or 4, `has_parts = false`),
    /// or an N-part `GarageDoor` (syncing initiating part + ordered `NetObject` list).
    pub fn toggle_door_group(
        &mut self,
        key: DoorKey,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        self.player(actor).ok_or(WorldError::UnknownPlayer(actor))?;
        if !SquareCoord::is_valid_z(key.square.z) {
            return Err(WorldError::InvalidSquare(key.square));
        }
        let existing = self.door_state(key).copied();
        if let Some(door) = existing {
            if door.health <= 0 {
                return Err(WorldError::InvalidSquare(key.square));
            }
            if let Some(seg) = door.double_door_index {
                return self.toggle_double_door(key, door, seg, actor);
            }
            if let Some(seg) = door.garage_door_index {
                return self.toggle_garage_door(key, door, seg, actor);
            }
        }
        let single = self.toggle_door(key, actor)?;
        let primary_door = self
            .door_state(key)
            .copied()
            .ok_or(WorldError::InvalidSquare(key.square))?;
        Ok(DoorGroupToggleResult {
            primary_key: key,
            primary_door,
            garage_parts: Vec::new(),
            notify_players: single.notify_players,
        })
    }

    pub(super) fn toggle_double_door(
        &mut self,
        key: DoorKey,
        door: DoorState,
        seg: u8,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        let part = ((seg.saturating_sub(1)) % 4) as usize; // 0..4 for parts 1..4
        let is_open_now = door.is_open || seg >= 5;
        let offsets = double_door_offsets(key.north, is_open_now);
        let anchor_x = key.square.x - offsets[part].0;
        let anchor_y = key.square.y - offsets[part].1;

        let mut members: Vec<(usize, DoorKey)> = Vec::new();
        for (idx, &(dx, dy)) in offsets.iter().enumerate() {
            let member_key = DoorKey {
                square: SquareCoord {
                    x: anchor_x + dx,
                    y: anchor_y + dy,
                    z: key.square.z,
                },
                north: key.north,
            };
            if self
                .door_state(member_key)
                .is_some_and(|d| d.health > 0 && d.double_door_index.is_some())
            {
                members.push((idx, member_key));
            }
        }
        if members.is_empty() {
            members.push((part, key));
        }

        let target_open = !is_open_now;
        for &(_, mkey) in &members {
            if let Some(m) = self.doors.get_mut(&mkey) {
                m.is_open = target_open;
                m.is_locked = false;
                m.last_actor = Some(actor);
                m.revision = m.revision.saturating_add(1);
                if let Some(cur) = m.double_door_index {
                    let base = ((cur.saturating_sub(1)) % 4) + 1;
                    m.double_door_index = Some(if target_open { base + 4 } else { base });
                }
            }
        }
        self.changed();

        // Vanilla 0x00C5 double door syncs hinge 1 (idx 0) or, if absent, hinge 4 (idx 3).
        let primary_key = members
            .iter()
            .find(|(idx, _)| *idx == 0)
            .or_else(|| members.iter().find(|(idx, _)| *idx == 3))
            .map_or(key, |(_, k)| *k);
        let primary_door = self
            .door_state(primary_key)
            .copied()
            .ok_or(WorldError::InvalidSquare(primary_key.square))?;

        let mut notify: BTreeSet<OnlineId> = BTreeSet::new();
        for &(_, mkey) in &members {
            for id in self.sorted_chunk_subscribers(mkey.square) {
                notify.insert(id);
            }
        }
        Ok(DoorGroupToggleResult {
            primary_key,
            primary_door,
            garage_parts: Vec::new(),
            notify_players: notify.into_iter().collect(),
        })
    }

    pub(super) fn toggle_garage_door(
        &mut self,
        key: DoorKey,
        door: DoorState,
        seg: u8,
        actor: OnlineId,
    ) -> Result<DoorGroupToggleResult, WorldError> {
        if door.is_locked {
            return Err(WorldError::DoorLocked(key));
        }
        let (prev_dx, prev_dy) = if key.north { (-1, 0) } else { (0, 1) };
        let (next_dx, next_dy) = if key.north { (1, 0) } else { (0, -1) };
        let cur_idx = ((seg.saturating_sub(1)) % 3) + 1; // 1..=3

        // Wire order per 03-world-chunks-objects.md §1: initiating part, successive prevs, successive nexts.
        let mut group: Vec<DoorKey> = vec![key];

        // Walk previous parts stopping at index 1 or missing neighbor.
        let mut step_sq = key.square;
        let mut prev_seg = cur_idx;
        while prev_seg > 1 && group.len() < 32 {
            step_sq = SquareCoord {
                x: step_sq.x + prev_dx,
                y: step_sq.y + prev_dy,
                z: step_sq.z,
            };
            let cand = DoorKey {
                square: step_sq,
                north: key.north,
            };
            let Some(cand_seg) = self
                .door_state(cand)
                .filter(|d| d.health > 0)
                .and_then(|d| d.garage_door_index)
                .map(|s| ((s.saturating_sub(1)) % 3) + 1)
            else {
                break;
            };
            if cand_seg > prev_seg {
                break;
            }
            group.push(cand);
            prev_seg = cand_seg;
        }

        // Walk next parts stopping at index 3 or missing neighbor.
        let mut step_sq = key.square;
        let mut next_seg = cur_idx;
        while next_seg < 3 && group.len() < 32 {
            step_sq = SquareCoord {
                x: step_sq.x + next_dx,
                y: step_sq.y + next_dy,
                z: step_sq.z,
            };
            let cand = DoorKey {
                square: step_sq,
                north: key.north,
            };
            let Some(cand_seg) = self
                .door_state(cand)
                .filter(|d| d.health > 0)
                .and_then(|d| d.garage_door_index)
                .map(|s| ((s.saturating_sub(1)) % 3) + 1)
            else {
                break;
            };
            if cand_seg < next_seg {
                break;
            }
            group.push(cand);
            next_seg = cand_seg;
        }

        let target_open = !door.is_open;
        let mut garage_parts = Vec::with_capacity(group.len());
        let mut notify: BTreeSet<OnlineId> = BTreeSet::new();
        for &gkey in &group {
            if let Some(m) = self.doors.get_mut(&gkey) {
                m.is_open = target_open;
                m.is_locked = false;
                m.last_actor = Some(actor);
                m.revision = m.revision.saturating_add(1);
                if let Some(cur) = m.garage_door_index {
                    let base = ((cur.saturating_sub(1)) % 3) + 1;
                    m.garage_door_index = Some(if target_open { base + 3 } else { base });
                }
                garage_parts.push((gkey.square, i16::from(m.object_index)));
            }
            for id in self.sorted_chunk_subscribers(gkey.square) {
                notify.insert(id);
            }
        }
        self.changed();

        let primary_door = self
            .door_state(key)
            .copied()
            .ok_or(WorldError::InvalidSquare(key.square))?;
        Ok(DoorGroupToggleResult {
            primary_key: key,
            primary_door,
            garage_parts,
            notify_players: notify.into_iter().collect(),
        })
    }
}
