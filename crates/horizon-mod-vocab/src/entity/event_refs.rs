//! The player or entity an event names by id, as a handle.
//!
//! Only events whose host can look the id up have one: a hook on a level view
//! (`living_incoming_damage`, `entity_inside`) has no such lookup, and `player_logged_out` is told
//! once the player is gone.

use crate::{EntityRef, Host, PlayerRef};

/// The entity of a hook that carries its id signed: the same 32 bits, as the network sends an id.
fn signed(host: &dyn Host, id: i32) -> Option<EntityRef> {
    host.entity(id as u32)
}

impl crate::UseItemEvent<'_> {
    /// The player `player` names, who used the item, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::UseOnEvent<'_> {
    /// The player `player` names, who used the item on the block, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::MenuClickedEvent {
    /// The player `uuid` names, who clicked, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.uuid)
    }
}
impl crate::MenuClosedEvent {
    /// The player `uuid` names, whose menu closed, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.uuid)
    }
}
impl crate::PlayerLoggedInEvent<'_> {
    /// The player `player` names, who joined, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::OnDestroyedByPlayerEvent<'_> {
    /// The player `player` names, who destroyed the block, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::AnvilUpdateEvent<'_> {
    /// The player `player` names, whose anvil it is, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PlayerCommandEvent<'_> {
    /// The player `player` names, who ran the command, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::ItemCraftedEvent<'_> {
    /// The player `player` names, who crafted the item, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PrepareItemCraftResultEvent<'_> {
    /// The player `player` names, whose crafting grid it is, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PrepareSmithingResultEvent<'_> {
    /// The player `player` names, whose smithing table it is, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::ContainerOpenedEvent<'_> {
    /// The player `player` names, who opened the container, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PlayerContainerOpenEvent<'_> {
    /// The player `player` names, who opened the menu, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PlayerContainerCloseEvent<'_> {
    /// The player `player` names, who closed the menu, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::ItemTossEvent {
    /// The player `player` names, who dropped the item, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::ItemPickedUpPostEvent<'_> {
    /// The player `player` names, who picked the item up, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PlayerChangedDimensionEvent<'_> {
    /// The player `player` names, who changed dimension, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::PlayerDiedEvent<'_> {
    /// The player `player` names, who died, or `None` once they are
    /// gone and for a fake player, whom `Host::player` never finds.
    /// Ask inside the hook; keep the handle, not the event.
    pub fn player_ref(&self, host: &dyn Host) -> Option<PlayerRef> {
        host.player(self.player)
    }
}
impl crate::LivingDeathEvent<'_> {
    /// The entity `entity` names, the dying entity, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::EntityInteractEvent<'_> {
    /// The entity `entity` names, the entity clicked, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        signed(host, self.entity)
    }
}
impl crate::AttackEntityEvent<'_> {
    /// The entity `entity` names, the entity attacked, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        signed(host, self.entity)
    }
}
impl crate::EntityTickPreEvent<'_> {
    /// The entity `entity` names, the entity about to tick, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::EntityTickPostEvent<'_> {
    /// The entity `entity` names, the entity that ticked, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::EntityJoinLevelEvent<'_> {
    /// The entity `entity` names, the entity joining, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::HurtEnemyEvent<'_> {
    /// The entity `entity` names, the entity hit, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::ItemInteractMobEvent<'_> {
    /// The entity `entity` names, the entity the item is used on, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        signed(host, self.entity)
    }
}
impl crate::LivingDropsEvent<'_> {
    /// The entity `entity` names, the entity dropping the items, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}
impl crate::LivingExperienceDropEvent<'_> {
    /// The entity `entity` names, the entity dropping the experience, or `None` once it is gone.
    /// Ask inside the hook, as an id can name another entity later; keep the handle, not the event.
    pub fn entity_ref(&self, host: &dyn Host) -> Option<EntityRef> {
        host.entity(self.entity)
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::FakeHost;
    use crate::{AttackEntityEvent, EntityJoinLevelEvent, MenuClosedEvent, PlayerDiedEvent};

    #[test]
    fn an_event_gives_the_handle_of_whom_it_names() {
        let mut host = FakeHost::new();
        host.join(7, 41);
        let joined = |uuid| PlayerDiedEvent {
            player: uuid,
            cause: None,
        };
        let player = joined(7).player_ref(&host).unwrap();
        assert_eq!((player.uuid(), player.entity().id()), (7, 41));
        assert!(joined(8).player_ref(&host).is_none(), "nobody online");
        let closed = MenuClosedEvent { uuid: 7, window: 1 };
        assert_eq!(closed.player_ref(&host), Some(player));

        let attack = |entity| AttackEntityEvent {
            dimension: "minecraft:overworld",
            entity,
            kind: "minecraft:player",
            pos: [0.0; 3],
            cancelled: false,
        };
        assert_eq!(attack(41).entity_ref(&host), Some(player.entity()));
        assert!(attack(42).entity_ref(&host).is_none(), "no such entity");
        assert!(attack(-1).entity_ref(&host).is_none(), "no such entity");
        let high = 0x8000_0015_u32;
        host.join(9, high);
        let entity = attack(high as i32).entity_ref(&host).unwrap();
        assert_eq!(entity.id(), high, "a high id arrives negative");
        let join = EntityJoinLevelEvent {
            dimension: "minecraft:overworld",
            entity: 41,
            kind: "minecraft:player",
            pos: [0.0; 3],
            loaded_from_disk: false,
            cancelled: false,
        };
        assert_eq!(join.entity_ref(&host), Some(player.entity()));
    }
}
