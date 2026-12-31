use super::{BTreeSet, Duration, Replication, ServerCommand, ZombieId, sync};
use barricade_core::SquareCoord;
use barricade_protocol::ProtocolError;
use barricade_protocol::packet_id::ZOMBIE_SYNCHRONIZATION_RELIABLE;
use barricade_protocol::packets::WorldSoundPacket;

impl Replication {
    pub(in crate::handler) fn hear(
        &mut self,
        sound: &WorldSoundPacket,
        now: Duration,
        out: &mut Vec<ServerCommand>,
    ) -> Result<(), ProtocolError> {
        if !sound.stress_zombies || sound.source_is_zombie {
            return Ok(());
        }
        self.queue_sound(*sound, now);
        let candidates: BTreeSet<ZombieId> = self
            .views
            .values()
            .flat_map(|view| view.visible.iter().copied())
            .collect();
        let mut changed = Vec::new();
        for id in candidates {
            let Some(z) = self.authority.snapshot(id) else {
                continue;
            };
            let roll = self.roll(id);
            let radius = (sound.radius as f32 * self.settings.actor_hearing(roll)).ceil() as i32;
            if z.state != 0
                || z.target.is_some()
                || z.health <= 0
                || !hears(sound.square, z.pos, radius, sound.zombie_ignore_dist)
            {
                continue;
            }
            self.heard.insert(
                id,
                (
                    sound.square,
                    now.saturating_add(Duration::from_millis(
                        self.settings.actor_memory_millis(roll),
                    )),
                ),
            );
            changed.push(z);
        }
        for (&peer, view) in &self.views {
            let batch: Vec<_> = changed
                .iter()
                .copied()
                .filter(|z| view.visible.contains(&z.id))
                .collect();
            for batch in batch.chunks(300) {
                out.push(sync(
                    peer,
                    batch,
                    ZOMBIE_SYNCHRONIZATION_RELIABLE,
                    &self.heard,
                )?);
            }
        }
        Ok(())
    }
}

fn hears(
    square: SquareCoord,
    position: barricade_core::WorldPos,
    radius: i32,
    ignore: f32,
) -> bool {
    let distance = (position.x - square.x as f32).hypot(position.y - square.y as f32);
    position.z == square.z && distance >= ignore && distance < radius as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hearing_respects_floor_distance_and_inner_radius() {
        let p = SquareCoord {
            x: 100,
            y: 100,
            z: 0,
        };
        let at = |x, z| barricade_core::WorldPos { x, y: 100.0, z };
        assert!(hears(p, at(129.0, 0), 30, 4.0));
        assert!(!hears(p, at(130.0, 0), 30, 0.0));
        assert!(!hears(p, at(103.0, 0), 30, 4.0));
        assert!(!hears(p, at(110.0, 1), 30, 0.0));
    }
}
