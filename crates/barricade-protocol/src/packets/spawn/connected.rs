//! Fitness, connection handshake and joined-player appearance.
use super::*;

#[derive(Debug, Clone, PartialEq)]
pub struct LocalPlayerClock {
    pub slot: u8,
    pub multiplier: f32,
    pub nights_survived: i32,
    pub target_zombies: i32,
    pub previous_time: f32,
    pub time_of_day: f32,
    pub date: [i32; 3],
    pub mod_data: Option<LuaTable>,
}

impl LocalPlayerClock {
    fn read(r: &mut PacketReader<'_>, slot: u8) -> Result<Self, ProtocolError> {
        require(slot < 4, "local player slot")?;
        let [multiplier] = read_floats(r)?;
        let nights_survived = r.read_i32_be()?;
        let target_zombies = r.read_i32_be()?;
        let [previous_time, time_of_day] = read_floats(r)?;
        let date = [r.read_i32_be()?, r.read_i32_be()?, r.read_i32_be()?];
        require(r.read_bytes_exact(12)? == [0; 12], "legacy clock fields")?;
        let mod_data = r.read_bool()?.then(|| read_table(r, 0)).transpose()?;
        Ok(Self {
            slot,
            multiplier,
            nights_survived,
            target_zombies,
            previous_time,
            time_of_day,
            date,
            mod_data,
        })
    }

    fn write(&self, w: &mut PacketWriter) -> Result<(), ProtocolError> {
        require(self.slot < 4, "local player slot")?;
        floats(w, &[self.multiplier])?;
        w.write_i32_be(self.nights_survived);
        w.write_i32_be(self.target_zombies);
        floats(w, &[self.previous_time, self.time_of_day])?;
        for n in self.date {
            w.write_i32_be(n);
        }
        w.write_bytes(&[0; 12]);
        w.write_bool(self.mod_data.is_some());
        if let Some(table) = &self.mod_data {
            write_table(w, table, 0)?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct PlayerAppearance {
    pub descriptor: SurvivorDesc,
    pub visual: HumanVisual,
    pub items: Vec<ItemVisual>,
    pub traits: Vec<String>,
    pub(super) xp: Bytes,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ConnectedPlayerKind {
    Local(LocalPlayerClock),
    Remote(Box<PlayerAppearance>),
}

/// ConnectedPacket.write stores remote attachment models, types and instance IDs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectedAttachment {
    pub location: String,
    pub full_type: String,
    pub item_id: i32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ConnectedPlayerPacket {
    pub kind: ConnectedPlayerKind,
    pub online_id: OnlineId,
    pub bare_hands_id: i32,
    pub role: WireRole,
    pub pos: WorldPos,
    pub username: String,
    pub display_name: String,
    pub chat_color: [f32; 3],
    pub attachments: Vec<ConnectedAttachment>,
    pub levels: [i32; 3],
}

impl ConnectedPlayerPacket {
    pub fn local(slot: u8, online_id: OnlineId, pos: WorldPos, username: &str) -> Self {
        Self {
            kind: ConnectedPlayerKind::Local(LocalPlayerClock {
                slot,
                multiplier: 1.0,
                nights_survived: 0,
                target_zombies: 750,
                previous_time: 9.0,
                time_of_day: 9.0,
                date: [8, 6, 1993],
                mod_data: Some(Vec::new()),
            }),
            online_id,
            role: WireRole::user(),
            bare_hands_id: STARTER_ITEM_BASE.saturating_add(i32::from(online_id.0) * 128),
            pos,
            username: username.into(),
            display_name: username.into(),
            chat_color: [1.0; 3],
            attachments: Vec::new(),
            levels: [0; 3],
        }
    }

    /// Remote joins carry the indexed worn visuals in place of local save state.
    pub fn remote(
        online_id: OnlineId,
        pos: WorldPos,
        username: &str,
        player: &CreatePlayerResponse,
    ) -> Result<Self, ProtocolError> {
        Ok(Self {
            kind: ConnectedPlayerKind::Remote(Box::new(player.remote_appearance()?)),
            ..Self::local(player.slot, online_id, pos, username)
        })
    }

    pub fn encode(&self) -> Result<GamePacketFrame, ProtocolError> {
        require(self.online_id.0 >= 0, "online id")?;
        let mut w = PacketWriter::new();
        if let ConnectedPlayerKind::Local(clock) = &self.kind {
            w.write_i16_be(-1);
            w.write_u8(clock.slot);
        }
        w.write_i16_be(self.online_id.0);
        if let ConnectedPlayerKind::Local(clock) = &self.kind {
            clock.write(&mut w)?;
        }
        w.write_i32_be(self.bare_hands_id);
        write_pos(&mut w, self.pos)?;
        write_text(&mut w, &self.username)?;
        if let ConnectedPlayerKind::Remote(appearance) = &self.kind {
            appearance.descriptor.write(&mut w)?;
            appearance.visual.write(&mut w)?;
            w.write_u16_be(count(appearance.items.len())?.into());
            for item in &appearance.items {
                item.write(&mut w)?;
            }
        }
        w.write_bytes(&[1, 1]); // Safety enabled, last value
        w.write_bytes(&[0; 12]); // Safety timers and empty cheat list
        self.role.write(&mut w)?;
        w.write_u32_be(0); // Extra flags
        if let ConnectedPlayerKind::Remote(appearance) = &self.kind {
            write_strings(&mut w, &appearance.traits)?;
            w.write_bytes(&appearance.xp);
        }
        write_text(&mut w, "")?;
        floats(&mut w, &[1.0; 3])?;
        w.write_f64_be(0.0);
        w.write_i32_be(0);
        write_text(&mut w, &self.display_name)?;
        floats(&mut w, &self.chat_color)?;
        w.write_bytes(&[1, 0, 1]);
        w.write_i32_be(i32::from(count(self.attachments.len())?));
        for attachment in &self.attachments {
            require(
                attachment.item_id > 0
                    && !attachment.location.is_empty()
                    && !attachment.full_type.is_empty(),
                "connected attachment",
            )?;
            write_text(&mut w, &attachment.location)?;
            write_text(&mut w, &attachment.full_type)?;
            w.write_i32_be(attachment.item_id);
        }
        for level in self.levels {
            w.write_i32_be(level);
        }
        check_limit("ConnectedPlayer", w.len(), 65536)?;
        Ok(frame(packet_id::CONNECTED_PLAYER, w))
    }
}

impl crate::packets::PacketDecode for ConnectedPlayerPacket {
    fn decode(payload: &[u8]) -> Result<Self, ProtocolError> {
        check_limit("ConnectedPlayer", payload.len(), 65536)?;
        let mut r = PacketReader::new(payload);
        let id = r.read_i16_be()?;
        let (online_id, clock) = if id == -1 {
            let slot = r.read_u8()?;
            let id = r.read_i16_be()?;
            (OnlineId(id), Some(LocalPlayerClock::read(&mut r, slot)?))
        } else {
            (OnlineId(id), None)
        };
        require(online_id.0 >= 0, "online id")?;
        let bare_hands_id = r.read_i32_be()?;
        let pos = read_pos(&mut r)?;
        let username = text(&mut r)?;
        let mut kind = if let Some(clock) = clock {
            ConnectedPlayerKind::Local(clock)
        } else {
            let descriptor = SurvivorDesc::read(&mut r)?;
            let visual = HumanVisual::read(&mut r)?;
            let mut items = Vec::new();
            for _ in 0..count(r.read_u16_be()?.into())? {
                items.push(ItemVisual::read(&mut r)?);
            }
            ConnectedPlayerKind::Remote(Box::new(PlayerAppearance {
                descriptor,
                visual,
                items,
                traits: Vec::new(),
                xp: Bytes::new(),
            }))
        };
        require(
            r.read_bytes_exact(2)? == [1, 1] && r.read_bytes_exact(12)? == [0; 12],
            "initial safety",
        )?;
        let role = WireRole::read(&mut r)?;
        require(r.read_u32_be()? == 0, "extra info flags")?;
        if let ConnectedPlayerKind::Remote(appearance) = &mut kind {
            let n = r.read_u32_be()? as usize;
            appearance.traits = read_strings(&mut r, n)?;
            appearance.xp = read_xp(&mut r, payload)?;
        }
        require(
            text(&mut r)?.is_empty() && read_floats::<3>(&mut r)? == [1.0; 3],
            "initial player tag",
        )?;
        require(
            r.read_u64_be()? == 0 && r.read_i32_be()? == 0,
            "initial lifetime",
        )?;
        let display_name = text(&mut r)?;
        let chat_color = read_floats(&mut r)?;
        require(
            r.read_bytes_exact(3)? == [1, 0, 1],
            "initial player settings",
        )?;
        let mut attachments = Vec::new();
        for _ in 0..count(r.read_u32_be()? as usize)? {
            let location = text(&mut r)?;
            let full_type = text(&mut r)?;
            let item_id = r.read_i32_be()?;
            require(
                item_id > 0 && !location.is_empty() && !full_type.is_empty(),
                "connected attachment",
            )?;
            attachments.push(ConnectedAttachment {
                location,
                full_type,
                item_id,
            });
        }
        let levels = [r.read_i32_be()?, r.read_i32_be()?, r.read_i32_be()?];
        r.ensure_eof()?;
        Ok(Self {
            kind,
            online_id,
            bare_hands_id,
            role,
            pos,
            username,
            display_name,
            chat_color,
            attachments,
            levels,
        })
    }
}
