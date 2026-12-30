use barricade_core::ChunkCoord;
use std::collections::HashMap;

#[derive(Debug, Default)]
pub(crate) struct ResidentCounts(HashMap<ChunkCoord, usize>);

impl ResidentCounts {
    pub(crate) fn enter(&mut self, chunk: ChunkCoord) {
        *self.0.entry(chunk).or_default() += 1;
    }

    pub(crate) fn leave(&mut self, chunk: ChunkCoord) {
        if let std::collections::hash_map::Entry::Occupied(mut count) = self.0.entry(chunk) {
            if *count.get() == 1 {
                count.remove();
            } else {
                *count.get_mut() -= 1;
            }
        }
    }

    pub(crate) fn get(&self, chunk: ChunkCoord) -> usize {
        self.0.get(&chunk).copied().unwrap_or_default()
    }
}
