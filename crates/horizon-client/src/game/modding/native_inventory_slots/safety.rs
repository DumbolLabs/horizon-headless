//! What a provider or a swap must not leave behind.
use super::*;

#[test]
#[ignore = "daily"]
fn zero_insert_report_rolls_back_writes_made_elsewhere() {
    with_inv_mod(|game| {
        LEAK_OPEN.set(true);
        open_to_lan(game);
        let mut p = guest(1);
        p.sender.menu_extra_rev = 2;
        p.carried = Some(ItemStack::new("minecraft:stone", 5));
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.sync_guest_inventory_extra_slots(1, true);
        let pickup = menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
            generation: 0,
            id: "inv_slot_fixture:leak".into(),
            right: false,
        })
        .unwrap();
        // The view is empty, then holds the carried item: each takes its own insert.
        for view in [None, Some(ItemStack::new("minecraft:stone", 1))] {
            game.lan
                .as_mut()
                .unwrap()
                .hub
                .guests
                .update(0, |g| g.inventory[23] = view.clone());
            game.lan_guest_packet(
                1,
                S::CustomPayload(CustomPayload {
                    channel: menu_extra::CHANNEL.into(),
                    data: pickup.clone(),
                }),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!(g.inventory[22], None, "view {view:?}");
            assert_eq!(g.carried.as_ref().map(|s| s.count), Some(5));
        }
    });
}

#[test]
#[ignore = "daily"]
fn swapping_a_look_alike_container_closes_another_players_backed_menu() {
    with_inv_mod(|game| {
        OWN_OPEN.set(true);
        open_to_lan(game);
        game.world
            .block_entities
            .insert((0, 64, 0), BlockEntity::Chest(vec![None; 27]));
        let mut first = ItemStack::new("minecraft:shulker_box", 1);
        first.data_mut().container = vec![(0, ItemStack::new("minecraft:dirt", 1))];
        first.tidy();
        let mut second = ItemStack::new("minecraft:shulker_box", 1);
        second.data_mut().container = vec![(0, ItemStack::new("minecraft:stone", 1))];
        second.tidy();
        if let Some(BlockEntity::Chest(slots)) = game.world.block_entities.get_mut(&(0, 64, 0)) {
            slots[0] = Some(first.clone());
        }
        let mut p = guest(1);
        p.sender.menu_extra_rev = 2;
        p.carried = Some(second.clone());
        let viewer = guest(2);
        let viewer_uuid = viewer.uuid;
        game.lan.as_mut().unwrap().hub.guests.push(p);
        game.lan.as_mut().unwrap().hub.guests.push(viewer);
        game.sync_guest_inventory_extra_slots(1, true);

        // The second player's menu shows the first player's mod place.
        let host: &mut dyn ServerHost = game;
        let player = host.player(viewer_uuid).unwrap();
        let window = host
            .open_menu(
                viewer_uuid,
                3,
                mod_api::Text::literal("Pack"),
                Vec::new(),
                mod_api::MenuReplace::CloseFirst,
            )
            .unwrap()
            .unwrap();
        let places = (0..27)
            .map(|slot| MenuSlotPlace::ModItem {
                provider: OWN_PROVIDER,
                key: 123,
                slot,
            })
            .collect();
        game.player_back_mod_menu_slots(player, window, places)
            .unwrap();
        assert!(game.menu(viewer_uuid, window).is_some());

        game.lan_guest_packet(
            1,
            S::CustomPayload(CustomPayload {
                channel: menu_extra::CHANNEL.into(),
                data: menu_extra_inventory::encode_pickup(&menu_extra_inventory::Pickup {
                    generation: 0,
                    id: "inv_slot_fixture:own".into(),
                    right: false,
                })
                .unwrap(),
            }),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(g.carried.as_ref(), Some(&first), "the swap happened");
        assert!(game.menu(viewer_uuid, window).is_none());
    });
}

/// A guest who negotiated shift-clicks, with `edit` applied, once the slots were shown to them.
fn quick_move_guest(
    game: &mut Game<'_>,
    edit: impl FnOnce(&mut horizon_client::lan::guest::Guest),
) {
    DYNAMIC_OPEN.set(true);
    open_to_lan(game);
    let (mut p, _rx) = lan_guest_rev(1, 3);
    edit(&mut p);
    game.lan.as_mut().unwrap().hub.guests.push(p);
    game.sync_guest_inventory_extra_slots(1, true);
}

fn count_of(slot: &Option<ItemStack>) -> u32 {
    slot.as_ref().map_or(0, |s| s.count)
}

/// Only what finds room leaves the slot: nothing is dropped or lost when the inventory is full.
#[test]
#[ignore = "daily"]
fn shift_click_out_of_a_slot_with_a_full_inventory_drops_nothing() {
    with_inv_mod(|game| {
        quick_move_guest(game, |p| {
            p.inventory.fill(Some(ItemStack::new("minecraft:dirt", 64)));
            p.inventory[0] = Some(ItemStack::new("minecraft:stone", 64));
            p.inventory[9] = Some(ItemStack::new("minecraft:stone", 60));
            p.inventory[20] = Some(ItemStack::new("minecraft:stone", 10));
        });
        let dropped = game.dropped.len();
        for _ in 0..3 {
            send_extra(
                game,
                1,
                menu_extra_inventory::encode_quick_move(&menu_extra_inventory::QuickMove {
                    generation: 0,
                    id: "inv_slot_fixture:dynamic".into(),
                })
                .unwrap(),
            );
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            assert_eq!([0, 9, 20].map(|i| count_of(&g.inventory[i])), [64, 64, 6]);
        }
        assert_eq!(game.dropped.len(), dropped);
    });
}

/// A slot that holds one takes one of a stack; a slot whose provider sends the rest elsewhere
/// keeps only what landed in it.
#[test]
#[ignore = "daily"]
fn shift_click_moves_only_what_the_registered_slot_holds() {
    for (id, slot) in [("minecraft:dirt", 20), ("minecraft:stone", 21)] {
        with_inv_mod(|game| {
            quick_move_guest(game, |p| {
                p.inventory[9] = Some(ItemStack::new(id, 5));
            });
            if slot == 21 {
                DYNAMIC_OPEN.set(false);
            }
            send_inventory_quick_move(game, 1, 9);
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            let total: u32 = g.inventory.iter().map(count_of).sum();
            assert_eq!(
                (
                    count_of(&g.inventory[9]),
                    count_of(&g.inventory[slot]),
                    total
                ),
                (4, 1, 5),
                "{id}"
            );
        });
    }
}

/// Vanilla's own rules come first: worn armour leaves as its slot allows (a curse of binding
/// keeps it on), and a shield goes to the empty off hand.
#[test]
#[ignore = "daily"]
fn shift_click_leaves_worn_armour_and_offhand_items_to_vanilla() {
    with_inv_mod(|game| {
        quick_move_guest(game, |p| {
            let mut helmet = ItemStack::new("minecraft:iron_helmet", 1);
            helmet.enchant("minecraft:binding_curse", 1);
            p.armor[0] = Some(helmet);
            p.inventory[9] = Some(ItemStack::new("minecraft:shield", 1));
        });
        send_inventory_quick_move(game, 1, 5);
        send_inventory_quick_move(game, 1, 9);
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!(count_of(&g.armor[0]), 1, "the cursed helmet stays on");
        assert_eq!(
            g.offhand.as_ref().map(|s| &*s.item),
            Some("minecraft:shield")
        );
        assert!(g.inventory.iter().all(Option::is_none));
    });
}

/// A mod that panics in a click fails that click only: the server goes on, nothing is lost or
/// doubled, the client is told what it really has, and the next click works.
#[test]
#[ignore = "daily"]
fn a_panicking_slot_callback_fails_the_click_and_keeps_the_items() {
    let dynamic = "inv_slot_fixture:dynamic";
    with_inv_mod(|game| {
        DYNAMIC_OPEN.set(true);
        open_to_lan(game);
        let (p, rx) = lan_guest_rev(1, 3);
        game.lan.as_mut().unwrap().hub.guests.push(p);
        for (callback, shift, from_slot) in [
            ("may_place", false, false),
            ("insert", false, false),
            ("extract", false, true),
            ("may_place", true, false),
            ("insert", true, false),
            ("extract", true, true),
        ] {
            game.lan.as_mut().unwrap().hub.guests.update(0, |p| {
                p.inventory.fill(None);
                p.carried = None;
                let dirt = Some(ItemStack::new("minecraft:dirt", 1));
                if from_slot {
                    p.inventory[20] = dirt;
                } else if shift {
                    p.inventory[9] = dirt;
                } else {
                    p.carried = dirt;
                }
            });
            game.sync_guest_inventory_extra_slots(1, true);
            let _ = sent_packets(&rx);

            let click = |game: &mut Game<'_>| {
                if !shift {
                    let pickup = menu_extra_inventory::Pickup {
                        generation: 0,
                        id: dynamic.into(),
                        right: false,
                    };
                    let data = menu_extra_inventory::encode_pickup(&pickup).unwrap();
                    send_extra(game, 1, data);
                } else if from_slot {
                    let quick = menu_extra_inventory::QuickMove {
                        generation: 0,
                        id: dynamic.into(),
                    };
                    let data = menu_extra_inventory::encode_quick_move(&quick).unwrap();
                    send_extra(game, 1, data);
                } else {
                    let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
                    let at = g.inventory.iter().position(Option::is_some).unwrap();
                    send_inventory_quick_move(game, 1, if at < 9 { at + 36 } else { at } as i16);
                }
            };
            // In the registered slot, and anywhere on the player.
            let counts = |game: &Game<'_>| {
                let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
                let held: u32 = g.inventory.iter().map(count_of).sum();
                (count_of(&g.inventory[20]), held + count_of(&g.carried))
            };
            let case = format!("{callback}, shift {shift}");
            PANIC_IN.set(callback);
            click(game);
            assert_eq!(counts(game), (u32::from(from_slot), 1), "{case}");
            // Shift-clicks into a slot go on to vanilla's quick move, which answers itself.
            if from_slot || !shift {
                let sent = sent_packets(&rx);
                assert!(last_snapshot(&sent).is_some(), "{case}");
                assert!(
                    sent.iter()
                        .any(|p| matches!(p, C::ContainerSetContent(c) if c.container == 0)),
                    "{case}"
                );
            }
            PANIC_IN.set("");
            click(game);
            assert_eq!(counts(game), (u32::from(!from_slot), 1), "{case}");
        }
    });
}

/// A shift-click moves nothing out of a slot whose stack a mod holds there, and only ends a drag
/// in progress; the same click then moves the stack.
#[test]
#[ignore = "daily"]
fn shift_click_respects_a_held_stack_and_an_open_drag() {
    with_inv_mod(|game| {
        quick_move_guest(game, |p| {
            p.inventory[9] = Some(ItemStack::new("minecraft:dirt", 1));
            p.carried = Some(ItemStack::new("minecraft:stone", 5));
        });
        let slots = |game: &Game<'_>| {
            let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
            [9, 20].map(|i| count_of(&g.inventory[i]))
        };
        HELD.set(Some(9));
        send_inventory_quick_move(game, 1, 9);
        assert_eq!(slots(game), [1, 0], "held by a mod");
        HELD.set(None);

        let start_drag = |game: &mut Game<'_>| {
            game.lan_guest_packet(
                1,
                S::ContainerClick(play::ContainerClick {
                    container: 0,
                    state: 0,
                    slot: -999,
                    button: 0,
                    input: 5,
                    changed: Vec::new(),
                    carried: None,
                }),
            );
        };
        start_drag(game);
        send_inventory_quick_move(game, 1, 9);
        assert_eq!(slots(game), [1, 0], "only ends the drag");
        send_inventory_quick_move(game, 1, 9);
        assert_eq!(slots(game), [0, 1]);

        // Out of the registered slot as well.
        let out = |game: &mut Game<'_>| {
            let quick = menu_extra_inventory::QuickMove {
                generation: 0,
                id: "inv_slot_fixture:dynamic".into(),
            };
            let data = menu_extra_inventory::encode_quick_move(&quick).unwrap();
            send_extra(game, 1, data);
        };
        start_drag(game);
        out(game);
        assert_eq!(slots(game), [0, 1], "only ends the drag");
        out(game);
        assert_eq!(slots(game), [1, 0]);
    });
}

/// A registered slot kept in the player's own inventory is not its own destination.
#[test]
#[ignore = "daily"]
fn shift_click_out_of_a_slot_skips_the_slot_that_backs_it() {
    with_inv_mod(|game| {
        quick_move_guest(game, |p| {
            p.inventory[9..20].fill(Some(ItemStack::new("minecraft:dirt", 64)));
            p.inventory[20] = Some(ItemStack::new("minecraft:shulker_box", 1));
        });
        let quick = menu_extra_inventory::QuickMove {
            generation: 0,
            id: "inv_slot_fixture:back".into(),
        };
        send_extra(
            game,
            1,
            menu_extra_inventory::encode_quick_move(&quick).unwrap(),
        );
        let g = game.lan.as_ref().unwrap().hub.guest(1).unwrap();
        assert_eq!([20, 21].map(|i| count_of(&g.inventory[i])), [0, 1]);
    });
}
