//! Catalog-aware subclass state for saved character clothing.
use super::{
    AlarmClockState, CreatePlayerResponse, ItemVisual, ProtocolError, SpawnItemKind, require,
};

impl CreatePlayerResponse {
    /// Repair legacy starter watches whose v253 item stopped at the clothing superclass.
    /// A catalog lookup, not a wrist slot or name prefix, identifies the subclass.
    pub fn resolve_starter_alarms(
        &mut self,
        is_watch: impl Fn(i16) -> Option<bool>,
    ) -> Result<(), ProtocolError> {
        for entry in &mut self.inventory {
            if let SpawnItemKind::Clothing { alarm, .. } = &mut entry.kind {
                match is_watch(entry.registry_id) {
                    Some(true) => {
                        alarm.get_or_insert_with(Default::default);
                    }
                    Some(false) => require(alarm.is_none(), "non-watch starter alarm")?,
                    None => {}
                }
            }
        }
        Ok(())
    }

    /// Change a starter's catalog variant without disturbing saved indices or its visual state.
    pub fn replace_starter_clothing(
        &mut self,
        id: i32,
        registry_id: i16,
        full_type: &str,
        clothing_item: &str,
        is_watch: bool,
    ) -> Option<(u16, &ItemVisual, Option<AlarmClockState>)> {
        let (i, entry) = self
            .inventory
            .iter_mut()
            .enumerate()
            .find(|(_, item)| item.item_id == id)?;
        let SpawnItemKind::Clothing { visual, alarm, .. } = &mut entry.kind else {
            return None;
        };
        let index = u16::try_from(i).ok()?;
        entry.registry_id = registry_id;
        full_type.clone_into(&mut visual.full_type);
        clothing_item.clone_into(&mut visual.clothing_item);
        // The script copies the setting, hour and minute, not a running alarm sound.
        *alarm = is_watch.then(|| {
            let old = alarm.unwrap_or_default();
            AlarmClockState {
                hour: old.hour,
                minutes: old.minutes,
                set: old.set,
                ..Default::default()
            }
        });
        Some((index, visual, *alarm))
    }
}
