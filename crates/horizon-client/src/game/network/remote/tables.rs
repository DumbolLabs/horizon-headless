//! Server gameplay item tags. Typed mod tag notices remain in remote_tags.
use super::super::Game;
use horizon_client::items::Items;
use horizon_client::lan::data::world::Definitions;
use horizon_client_core::shared::{Interned, Same, SharedTables};
use horizon_protocol::registry::{Builtin, Dynamic};
use std::{collections::HashMap, sync::Arc};

/// One copy of the registries that connections of this process received alike: every player of a
/// headless process on one server, usually. Compared whole, so a player the server sent anything
/// else keeps its own.
pub(in crate::game) fn shared_registries(registries: Arc<Dynamic>) -> Arc<Dynamic> {
    static REGISTRIES: Interned<Dynamic> = Interned::new();
    REGISTRIES.intern(registries)
}

/// [`Definitions::received`], once for the connections that share `registries`.
pub(super) fn shared_definitions(registries: &Arc<Dynamic>) -> Result<Arc<Definitions>, String> {
    static DEFINITIONS: SharedTables<Same<Dynamic>, Definitions> = SharedTables::new();
    DEFINITIONS.get(&Same::of(registries), || Definitions::received(registries))
}

impl Game<'_> {
    /// [`Self::server_items`], once for the games that share these resources and `registries`.
    pub(in crate::game) fn shared_server_items(
        &self,
        registries: &Arc<Dynamic>,
    ) -> Option<Arc<Items>> {
        type Key = (Same<crate::game::Resources>, Same<Builtin>, Same<Dynamic>);
        static ITEMS: SharedTables<Key, Items> = SharedTables::new();
        // As `server_items`: a game that hosts its world keeps its own table.
        let remote = self.remote.as_ref().filter(|_| self.integrated.is_none())?;
        let builtin = &remote.builtin;
        let key = (Same::of(&self.res), Same::of(builtin), Same::of(registries));
        ITEMS
            .get(&key, || self.server_items(registries).ok_or(()))
            .ok()
    }
    /// The game's items with the server's block, item, entity type and block
    /// entity type tags, by name: what a remote client's gameplay reads
    /// (`world_items!`), the redirectable tag included. The window's own server
    /// thread plays with the world's tables instead.
    pub(in crate::game) fn server_items(&self, registries: &Dynamic) -> Option<Items> {
        let r = self.remote.as_ref().filter(|_| self.integrated.is_none())?;
        let names = |registry: &str| -> Option<HashMap<String, Vec<String>>> {
            let ids = r.builtin.get(registry)?;
            let tags = registries
                .tags
                .get(registry)?
                .iter()
                .map(|(name, members)| {
                    // A synced custom item has no builtin entry: its name
                    // comes from the dynamic registry, or the tag loses it
                    // and every positional list built from the tag shifts
                    // (#21924).
                    let members = members
                        .iter()
                        .filter_map(|&id| ids.name(id).or_else(|| registries.name(registry, id)));
                    (name.clone(), members.map(str::to_owned).collect())
                });
            Some(tags.collect())
        };
        let (blocks, items, entities, block_entities) = (
            names("minecraft:block"),
            names("minecraft:item"),
            names("minecraft:entity_type"),
            names("minecraft:block_entity_type"),
        );
        let instruments: Vec<(&str, horizon_client::items::Instrument)> = registries
            .registries
            .get("minecraft:instrument")
            .into_iter()
            .flatten()
            .filter_map(|(name, data)| {
                let json = horizon_client::scoreboard::tag_to_json(data.as_ref()?);
                Some((
                    name.as_str(),
                    horizon_client::items::parse_instrument(&json),
                ))
            })
            .collect();
        let instrument_tags: Option<HashMap<String, Vec<String>>> = registries
            .registries
            .get("minecraft:instrument")
            .and_then(|entries| {
                let tags = registries.tags.get("minecraft:instrument")?;
                Some(
                    tags.iter()
                        .map(|(name, members)| {
                            let members = members
                                .iter()
                                .filter_map(|&id| entries.get(id as usize).map(|(n, _)| n.clone()))
                                .collect();
                            (name.clone(), members)
                        })
                        .collect(),
                )
            });
        if blocks.is_none()
            && items.is_none()
            && entities.is_none()
            && block_entities.is_none()
            && instruments.is_empty()
            && instrument_tags.is_none()
        {
            return None;
        }
        let mut table = self
            .res
            .items()
            .with_tags(blocks, items, entities, block_entities);
        for (name, instrument) in instruments {
            table.instruments.insert(name.to_owned(), instrument);
        }
        if let Some(tags) = instrument_tags {
            table.instrument_tag_order = tags;
        }
        Some(table)
    }
}
#[cfg(test)]
mod tests {
    use super::super::super::{
        Audio, Game, Options, Progress, Settings, execution_role::ExecutionRole, load_resources,
    };
    use horizon_protocol::{
        connection::Pipe,
        packets::configuration::{RegistryTags, TagEntry, UpdateTags},
    };
    use std::collections::HashSet;

    fn client<'a>(resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>) -> Game<'a> {
        clients(resources, &["TagTest"]).remove(0)
    }

    /// Players of one process, as a headless one runs them: each its own game over one copy of
    /// the resources.
    fn clients<'a>(
        resources: &'a mut Option<std::sync::Arc<crate::game::Resources>>,
        names: &[&str],
    ) -> Vec<Game<'a>> {
        let root = std::path::PathBuf::from(
            std::env::var_os("HORIZON_TEST_RESOURCES")
                .expect("set HORIZON_TEST_RESOURCES to prepared resources"),
        );
        let settings = Settings::default();
        let loaded = load_resources(
            horizon_assets::resource_source::ResourceRoot::directory(root.clone()),
            Vec::new(),
            None,
            &root,
            &settings,
            std::time::Instant::now(),
            false,
            crate::game::execution_role::ExecutionRole::IntegratedServer,
            &Progress::new(),
            &mut |_, _| unreachable!("no menu handoff"),
        )
        .unwrap();
        let mut options = Options::parse(std::iter::empty()).unwrap().unwrap();
        options.resources = root.clone();
        options.execution_role = ExecutionRole::Client;
        let res = &*resources.insert(loaded.resources);
        let source = horizon_assets::resource_source::ResourceSource::directory(root.clone());
        names
            .iter()
            .map(|name| {
                let mut game = Game::new(
                    res,
                    loaded.pack.clone(),
                    crate::game::UiResources::server(&source).unwrap(),
                    options.clone(),
                    settings.clone(),
                    Audio::silent(&source),
                    None,
                )
                .unwrap();
                let (client, _server) = Pipe::pair();
                game.connect_local(client, name).unwrap();
                game
            })
            .collect()
    }

    /// Players the server sent the same tags hold one copy of the tables made from them, and
    /// another set of tags sent to one of them changes nothing for the other.
    #[test]
    #[ignore = "daily"]
    fn players_share_equal_tags_and_never_each_others_changes() {
        use std::sync::Arc;
        let mut resources = None;
        let mut players = clients(&mut resources, &["One", "Two"]);
        let builtin = players[0].remote.as_ref().unwrap().builtin.clone();
        let climbable = |names: &[&str]| UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:block".into(),
                tags: vec![TagEntry {
                    name: "minecraft:climbable".into(),
                    ids: names
                        .iter()
                        .map(|name| builtin.get("minecraft:block").unwrap().id(name).unwrap())
                        .collect(),
                }],
            }],
        };
        let climbs = |game: &Game<'_>, block: &str| {
            let state = game.pack.assets.registry.default_state(block).unwrap();
            let climbable = game.world_climbing().get(state).unwrap().is_climbable();
            assert_eq!(
                game.items().block_tags["minecraft:climbable"].contains(block),
                climbable
            );
            climbable
        };
        let shared = |players: &[Game<'_>]| {
            let of = |i: usize| {
                let game = &players[i];
                (
                    game.remote.as_ref().unwrap().registries.clone(),
                    game.server_items.clone().unwrap(),
                    game.server_motion.clone().unwrap(),
                )
            };
            let (a, b) = (of(0), of(1));
            [
                Arc::ptr_eq(&a.0, &b.0),
                Arc::ptr_eq(&a.1, &b.1),
                Arc::ptr_eq(&a.2, &b.2),
            ]
        };

        for game in &mut players {
            game.remote_update_tags(&climbable(&["minecraft:ladder", "minecraft:stone"]));
        }
        assert_eq!(shared(&players), [true; 3]);
        assert!(players.iter().all(|game| climbs(game, "minecraft:stone")));

        players[1].remote_update_tags(&climbable(&["minecraft:ladder", "minecraft:dirt"]));
        assert_eq!(shared(&players), [false; 3]);
        assert!(climbs(&players[0], "minecraft:stone") && !climbs(&players[0], "minecraft:dirt"));
        assert!(!climbs(&players[1], "minecraft:stone") && climbs(&players[1], "minecraft:dirt"));

        // The same tags again, and one player leaving: the other keeps its tables.
        players[0].remote_update_tags(&climbable(&["minecraft:ladder", "minecraft:dirt"]));
        assert_eq!(shared(&players), [true; 3]);
        players.remove(0);
        assert!(climbs(&players[0], "minecraft:dirt"));
    }

    /// A server whose data pack makes stone climbable and sticks planks: the
    /// client reads its tags, not the game's own (#7843).
    #[test]
    #[ignore = "daily"]
    fn a_servers_block_and_item_tags_replace_the_games() {
        let mut resources = None;
        let mut game = client(&mut resources);
        assert!(!game.items().block_tags["minecraft:climbable"].contains("minecraft:stone"));
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let id = |registry: &str, name: &str| builtin.get(registry).unwrap().id(name).unwrap();
        let tag = |registry: &str, name: &str, members: &[&str]| RegistryTags {
            registry: registry.into(),
            tags: vec![TagEntry {
                name: name.into(),
                ids: members.iter().map(|m| id(registry, m)).collect(),
            }],
        };
        game.remote_update_tags(&UpdateTags {
            registries: vec![
                tag(
                    "minecraft:block",
                    "minecraft:climbable",
                    &["minecraft:ladder", "minecraft:stone"],
                ),
                tag(
                    "minecraft:item",
                    "minecraft:planks",
                    &["minecraft:stick", "minecraft:oak_planks"],
                ),
                // The server's pack puts arrows in the redirectable tag and
                // leaves the wind charge out.
                tag(
                    "minecraft:entity_type",
                    "minecraft:redirectable_projectile",
                    &["minecraft:arrow", "minecraft:fireball"],
                ),
            ],
        });

        let items = game.items();
        let set = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<HashSet<_>>();
        assert_eq!(
            items.block_tags["minecraft:climbable"],
            set(&["minecraft:ladder", "minecraft:stone"])
        );
        // The server's tags replace the game's: a tag it didn't send is gone.
        assert!(!items.block_tags.contains_key("minecraft:fences"));
        assert_eq!(
            items.item_tag_order["minecraft:planks"],
            ["minecraft:stick", "minecraft:oak_planks"]
        );
        assert!(items.item_tags["minecraft:planks"].contains("minecraft:stick"));
        // The sent entity type tags are installed by name and drive the
        // redirectable helper: the added arrow is in, the dropped wind
        // charge is out.
        assert!(items.entity_type_in_tag("minecraft:redirectable_projectile", "minecraft:arrow"));
        assert!(game.is_redirectable_type("minecraft:arrow"));
        assert!(game.is_redirectable_type("minecraft:fireball"));
        assert!(!game.is_redirectable_type("minecraft:wind_charge"));
        assert!(game.entity_type_is("minecraft:redirectable_projectile", "minecraft:arrow"));
        assert!(!game.entity_type_is("minecraft:redirectable_projectile", "minecraft:wind_charge"));
        assert!(game.entity_type_in_tag("minecraft:arrow", "minecraft:redirectable_projectile"));
        assert!(
            !game.entity_type_in_tag("minecraft:wind_charge", "minecraft:redirectable_projectile")
        );
        let registry = game.pack.assets.registry;
        let stone = registry.default_state("minecraft:stone").unwrap();
        let oak_fence = registry.default_state("minecraft:oak_fence").unwrap();
        assert!(game.world_climbing().get(stone).unwrap().is_climbable());
        assert!(!game.world_movement().get(oak_fence).unwrap().fence);
    }

    /// #21924: a server-synced custom item in an item tag keeps its place:
    /// resolving tag members through the builtin registry alone dropped it,
    /// shifting every positional list built from the tag.
    #[test]
    #[ignore = "daily"]
    fn a_servers_custom_item_tag_member_survives() {
        let mut resources = None;
        let mut game = client(&mut resources);
        let builtin = game.remote.as_ref().unwrap().builtin.clone();
        let base = builtin.get("minecraft:item").unwrap().names.len() as i32;
        let mut entries: Vec<(String, Option<horizon_core::nbt::Tag>)> = (0..base as usize)
            .map(|_| ("minecraft:air".to_string(), None))
            .collect();
        entries.push(("custom:thing".to_string(), None));
        let mut registries = std::collections::HashMap::new();
        registries.insert("minecraft:item".to_string(), entries);
        game.remote.as_mut().unwrap().registries =
            std::sync::Arc::new(horizon_protocol::registry::Dynamic {
                registries,
                ..Default::default()
            });
        game.remote_update_tags(&UpdateTags {
            registries: vec![RegistryTags {
                registry: "minecraft:item".into(),
                tags: vec![TagEntry {
                    name: "minecraft:planks".into(),
                    ids: vec![base],
                }],
            }],
        });
        let items = game.items();
        assert_eq!(
            items.item_tag_order["minecraft:planks"],
            ["custom:thing"],
            "the custom member resolves through the dynamic registry"
        );
    }

    /// A remote client whose server syncs overridden or custom `minecraft:instrument`
    /// entries predicts the pack's sound, range, cooldown, and held-up duration.
    #[test]
    #[ignore = "daily"]
    fn remote_horn_prediction_reads_synced_pack_instruments() {
        use horizon_client::items::ItemStack;
        use horizon_core::nbt::Tag;

        let mut resources = None;
        let mut game = client(&mut resources);
        let mut registries = (*game.remote.as_ref().unwrap().registries).clone();
        registries.registries.insert(
            "minecraft:instrument".into(),
            vec![
                (
                    "minecraft:ponder_goat_horn".into(),
                    Some(Tag::compound([
                        ("sound_event", Tag::String("test:ponder_override".into())),
                        ("use_duration", Tag::Float(3.0f32.to_bits())),
                        ("range", Tag::Float(32.0f32.to_bits())),
                    ])),
                ),
                (
                    "test:horn".into(),
                    Some(Tag::compound([
                        ("sound_event", Tag::String("test:custom_horn".into())),
                        ("use_duration", Tag::Float(5.0f32.to_bits())),
                        ("range", Tag::Float(48.0f32.to_bits())),
                    ])),
                ),
            ],
        );
        game.set_registries(std::sync::Arc::new(registries))
            .unwrap();
        // A predicted horn is bound to the local player, not a positional sound.
        let mut player = horizon_client::motion::PlayerMotion::new(
            game.motion,
            horizon_core::geometry::Vec3::ZERO,
        )
        .unwrap();
        player.entity_id = 42;
        game.player = Some(player);
        let remote = game.remote.as_mut().unwrap();
        remote.entity_id = 42;
        remote.logged_in = true;
        game.audio.engine.loaded = true;
        game.audio.engine.registry.add_file(
            "test",
            br#"{
                "ponder_override": {"sounds": ["test:ponder"]},
                "custom_horn": {"sounds": ["test:custom"]}
            }"#,
            &|_, _| true,
        );
        game.right = true;

        for (id, expected_sound, expected_volume, expected_ticks) in [
            (
                "minecraft:ponder_goat_horn",
                "test:ponder_override",
                2.0f32,
                60,
            ),
            ("test:horn", "test:custom_horn", 3.0f32, 100),
        ] {
            let mut stack = ItemStack::new("minecraft:goat_horn", 1);
            stack
                .data_mut()
                .set_other("minecraft:instrument", Some(Tag::String(id.into())));
            game.inventory[game.selected] = Some(stack.clone());
            game.cooldowns.remove("minecraft:goat_horn");
            game.using = None;
            // Client playback never enters the server's outbound sound queue.
            let before = game.audio.engine.active_instances();
            game.remote_use_instrument_body(&stack);

            let sounds: Vec<_> = game
                .audio
                .engine
                .active_instances()
                .into_iter()
                .filter(|id| !before.contains(id))
                .collect();
            assert_eq!(sounds.len(), 1, "{id}: expected one predicted horn sound");
            let sound = game.audio.engine.instance(sounds[0]).unwrap();
            assert_eq!(sound.identifier, expected_sound, "{id}");
            assert_eq!(sound.volume, expected_volume, "{id}");
            let cooldown = game
                .cooldowns
                .remaining()
                .find(|(group, _)| group.as_ref() == "minecraft:goat_horn")
                .map(|(_, ticks)| ticks);
            assert_eq!(cooldown, Some(expected_ticks), "{id}");
            assert!(game.using.is_some(), "{id}: predicted horn use started");
            for _ in 0..(expected_ticks - 1) {
                game.remote_tick_using_body();
                assert!(game.using.is_some(), "{id}: still held up");
            }
            game.remote_tick_using_body();
            assert!(game.using.is_none(), "{id}: stops after use_duration");
        }
    }
}
