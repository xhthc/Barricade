//! TZ-35A localhost integration scenarios. Each lane owns its own fixture.
use crate::udp::{Client, DEADLINE};
use barricade_protocol::{GamePacketFrame, PacketId, WireEnvelope};

mod character;
mod construction;
mod factions;
mod safehouses;
mod trading;

async fn send(client: &mut Client, frame: GamePacketFrame) {
    client.send(&frame.encode()).await;
}

async fn next_matching(
    client: &mut Client,
    id: PacketId,
    mut predicate: impl FnMut(&GamePacketFrame) -> bool,
) -> GamePacketFrame {
    tokio::time::timeout(DEADLINE, async {
        loop {
            if let WireEnvelope::Game(frame) = client.receive_app().await
                && frame.id == id
                && predicate(&frame)
            {
                return frame;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("missing TZ-35A packet {id}"))
}
