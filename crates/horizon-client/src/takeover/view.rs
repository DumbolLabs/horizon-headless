//! What a viewer is shown of the packets the player it watches receives, and where its view is.
use super::{Body, Joining, OwnScreen, Part, Screen, encoded, own_screen};
use horizon_core::nbt::Tag;
use horizon_protocol::buf::{Codec, Reader};
use horizon_protocol::entity_data::{Value, serializer};
use horizon_protocol::ids::play::clientbound as id;
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::sync::Arc;

/// GameType: spectator.
const SPECTATOR: i32 = 3;
/// `ClientboundPlayerAbilitiesPacket`: invulnerable, flying, may fly.
const SPECTATOR_ABILITIES: i8 = 1 | 2 | 4;
/// `Entity.DATA_SHARED_FLAGS_ID`: invisible, which spectators see through.
const INVISIBLE: i8 = 0x20;
/// How far past the chunks the player has loaded a free view may be before it is brought back.
const STRAY_CHUNKS: i32 = 3;

/// What the viewer's client did, from its reading thread.
#[derive(Debug)]
pub(crate) enum Did {
    /// Pressed sneak: off whatever it looks through.
    Sneaked,
    /// Clicked an entity: looks through it.
    Clicked(i32),
    /// Asked for a player in the spectator menu.
    WentTo(u128),
    Moved([f64; 3]),
    /// Typed a message or a command.
    Typed,
}

/// Why a viewer has to go.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Over {
    /// The player is on its way to another server: the client comes along.
    Moved,
    /// The client goes to this player instead, or does something else with the same one.
    Goes(super::Place, super::Port),
    /// The server's own words to the player.
    Kicked(Option<horizon_core::nbt::Tag>),
    Ended(String),
}

/// One viewer's view.
pub(crate) struct View {
    /// The viewer's own entity id, which the server doesn't know.
    viewer: i32,
    /// The watched player's.
    player: i32,
    player_uuid: u128,
    position: [f64; 3],
    rotation: (f32, f32),
    view_distance: i32,
    /// Looking through the player's eyes.
    following: bool,
    /// Looking through any entity's.
    attached: bool,
    /// Where a free view is, as the client last said.
    at: [f64; 3],
    teleports: i32,
    /// The player's screen now, and as much of it as the client has.
    screen: Arc<Screen>,
    shown: Screen,
}

/// The first packets of a view: the player's join made the viewer's, a spectator with an id of its
/// own, and the viewer's tab entry, which its client reads its game mode from.
pub(crate) fn opening(login: &play::Login, viewer: i32, uuid: u128, name: &str) -> Vec<Vec<u8>> {
    let join = C::Login(play::Login {
        player_id: viewer,
        spawn: spectating(&login.spawn),
        // Nothing it types is signed or sent on. `online_mode` stays the server's: a client draws
        // heads in its tab list only on an online-mode server.
        enforces_secure_chat: false,
        ..login.clone()
    });
    let entry = C::PlayerInfoUpdate(play::PlayerInfoUpdate {
        // ADD_PLAYER, UPDATE_GAME_MODE, UPDATE_LISTED: in the client's list, not on its screen.
        actions: 1 | 4 | 8,
        entries: vec![play::PlayerInfo {
            uuid,
            name: Some(name.to_owned()),
            game_mode: Some(SPECTATOR),
            listed: Some(false),
            ..play::PlayerInfo::default()
        }],
    });
    [join, entry].iter().filter_map(encoded).collect()
}

fn spectating(spawn: &play::SpawnInfo) -> play::SpawnInfo {
    play::SpawnInfo {
        game_type: SPECTATOR,
        previous_game_type: None,
        ..spawn.clone()
    }
}

impl View {
    pub(crate) fn new(viewer: i32, player_uuid: u128, joining: &Joining) -> Self {
        Self {
            viewer,
            player: joining.player,
            player_uuid,
            position: joining.position,
            rotation: joining.rotation,
            view_distance: joining.view_distance,
            following: true,
            attached: true,
            at: joining.position,
            teleports: 0,
            screen: Arc::default(),
            shown: Screen::new(),
        }
    }

    /// The end of the join: the viewer where the player is, looking through its eyes.
    pub(crate) fn start(&mut self, out: &mut Vec<Vec<u8>>) {
        self.abilities(out);
        self.put_at_player(out);
        self.look_through(self.player, out);
    }

    fn abilities(&self, out: &mut Vec<Vec<u8>>) {
        out.extend(encoded(&C::PlayerAbilities(play::PlayerAbilities {
            flags: SPECTATOR_ABILITIES,
            flying_speed: 0.05,
            walking_speed: 0.1,
        })));
    }

    fn put_at_player(&mut self, out: &mut Vec<Vec<u8>>) {
        self.teleports += 1;
        self.at = self.position;
        out.extend(encoded(&C::PlayerPosition(play::PlayerPosition {
            teleport: self.teleports,
            position: self.position,
            delta: [0.0; 3],
            yaw: self.rotation.0,
            pitch: self.rotation.1,
            relatives: 0,
        })));
        // As for any spectator (ServerPlayer.updateInvisibilityStatus): its head is see-through.
        out.extend(encoded(&C::SetEntityData(play::SetEntityData {
            id: self.viewer,
            values: vec![(0, serializer::BYTE, Value::Byte(INVISIBLE))],
        })));
    }

    fn look_through(&mut self, entity: i32, out: &mut Vec<Vec<u8>>) {
        self.following = entity == self.player;
        self.attached = entity != self.viewer;
        out.extend(encoded(&C::SetCamera(play::SetCamera {
            camera_id: entity,
        })));
        self.tell_screen(out);
    }

    /// A packet the server sent the player: what the viewer gets of it goes into `out`.
    pub(crate) fn received(
        &mut self,
        packet: i32,
        payload: &Arc<[u8]>,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), Over> {
        match packet {
            // The world, and everything in it that isn't the player's own.
            id::BUNDLE_DELIMITER
            | id::ADD_ENTITY
            | id::ANIMATE
            | id::BLOCK_DESTRUCTION
            | id::BLOCK_ENTITY_DATA
            | id::BLOCK_EVENT
            | id::BLOCK_UPDATE
            | id::BOSS_EVENT
            | id::CHANGE_DIFFICULTY
            | id::CLEAR_TITLES
            | id::DISGUISED_CHAT
            | id::ENTITY_EVENT
            | id::ENTITY_POSITION_SYNC
            | id::CHUNKS_BIOMES
            | id::FORGET_LEVEL_CHUNK
            | id::HURT_ANIMATION
            | id::DAMAGE_EVENT
            | id::INITIALIZE_BORDER
            | id::LEVEL_CHUNK_WITH_LIGHT
            | id::LEVEL_EVENT
            | id::LIGHT_UPDATE
            | id::MAP_ITEM_DATA
            | id::MOVE_ENTITY_POS
            | id::MOVE_ENTITY_POS_ROT
            | id::MOVE_ENTITY_ROT
            | id::PLAYER_INFO_REMOVE
            | id::PLAYER_INFO_UPDATE
            | id::REMOVE_ENTITIES
            | id::REMOVE_MOB_EFFECT
            | id::RESET_SCORE
            | id::ROTATE_HEAD
            | id::SECTION_BLOCKS_UPDATE
            | id::SET_ACTION_BAR_TEXT
            | id::SET_BORDER_CENTER
            | id::SET_BORDER_LERP_SIZE
            | id::SET_BORDER_SIZE
            | id::SET_BORDER_WARNING_DELAY
            | id::SET_BORDER_WARNING_DISTANCE
            | id::SET_CHUNK_CACHE_CENTER
            | id::SET_DEFAULT_SPAWN_POSITION
            | id::SET_DISPLAY_OBJECTIVE
            | id::SET_ENTITY_DATA
            | id::SET_ENTITY_MOTION
            | id::SET_ENTITY_LINK
            | id::SET_EQUIPMENT
            | id::SET_OBJECTIVE
            | id::SET_PASSENGERS
            | id::MOVE_MINECART_ALONG_TRACK
            | id::PROJECTILE_POWER
            | id::SET_PLAYER_TEAM
            | id::SET_SCORE
            | id::SET_SIMULATION_DISTANCE
            | id::SET_SUBTITLE_TEXT
            | id::SET_TIME
            | id::SET_TITLE_TEXT
            | id::SET_TITLES_ANIMATION
            | id::SOUND
            | id::SOUND_ENTITY
            | id::STOP_SOUND
            | id::SWING_ANIMATION
            | id::SYSTEM_CHAT
            | id::TAB_LIST
            | id::TAKE_ITEM_ENTITY
            | id::TELEPORT_ENTITY
            | id::TICKING_STATE
            | id::TICKING_STEP
            | id::UPDATE_ATTRIBUTES
            | id::UPDATE_MOB_EFFECT
            | id::UPDATE_TAGS
            | id::LEVEL_PARTICLES
            | id::ADD_TRANSIENT_BLOCK
            | id::WAYPOINT => out.push(framed(packet, payload)),
            id::SET_CHUNK_CACHE_RADIUS => {
                if let Some(p) = read::<play::Distance>(payload) {
                    self.view_distance = p.distance;
                }
                out.push(framed(packet, payload));
            }
            // The weather and the wait for the first chunks, not the player's game mode, the
            // credits or its respawn screen.
            id::GAME_EVENT => {
                if let Some(p) = read::<play::GameEvent>(payload)
                    && matches!(p.event, 1 | 2 | 7 | 8 | 13)
                {
                    out.push(framed(packet, payload));
                }
            }
            id::RESPAWN => {
                if let Some(p) = read::<play::Respawn>(payload) {
                    out.extend(encoded(&C::Respawn(play::Respawn {
                        spawn: spectating(&p.spawn),
                        keep: p.keep,
                    })));
                    self.abilities(out);
                    // Its client begins with an empty inventory again, and nothing open.
                    self.shown.clear();
                    self.tell_screen(out);
                }
            }
            // It throws whoever it is sent to.
            id::EXPLODE => {
                if let Some(p) = read::<play::Explode>(payload) {
                    out.extend(encoded(&C::Explode(play::Explode {
                        knockback: None,
                        ..p
                    })));
                }
            }
            // Signed chat is numbered from the start of the connection, which the viewer didn't
            // see: the same text, unsigned.
            id::PLAYER_CHAT => out.extend(super::playing::unsigned(payload)),
            id::START_CONFIGURATION | id::LOGIN | id::TRANSFER => {
                return Err(Over::Moved);
            }
            id::DISCONNECT => {
                let said = read::<horizon_protocol::packets::configuration::Disconnect>(payload);
                return Err(Over::Kicked(said.map(|p| p.reason)));
            }
            // The player's own: its position, inventory, menus, health, what it must answer.
            _ => {}
        }
        Ok(())
    }

    /// The player's body as the game has it.
    pub(crate) fn body(&mut self, body: Body, out: &mut Vec<Vec<u8>>) {
        (self.position, self.rotation) = (body.position, body.rotation);
        out.extend(body.packets);
        if body.fresh || (!self.attached && self.strayed()) {
            self.put_at_player(out);
            self.look_through(self.player, out);
        }
    }

    /// What the player has on its screen now.
    pub(crate) fn screen(&mut self, screen: Arc<Screen>, out: &mut Vec<Vec<u8>>) {
        self.screen = screen;
        self.tell_screen(out);
    }

    /// What the client doesn't have yet of the player's screen: nothing of it while the view isn't
    /// the player's.
    fn tell_screen(&mut self, out: &mut Vec<Vec<u8>>) {
        let outside = Screen::new();
        let now = if self.following {
            &*self.screen
        } else {
            &outside
        };
        if self.shown.get(&Part::Menu) != now.get(&Part::Menu) {
            if self.shown.contains_key(&Part::Menu) && !now.contains_key(&Part::Menu) {
                // The client doesn't look at which.
                let close = play::ContainerClose { container: 0 };
                out.extend(encoded(&C::ContainerClose(close)));
            }
            self.shown.retain(|part, _| !part.of_menu());
        }
        for (part, without) in [
            (
                Part::Dialog,
                C::ClearDialog(horizon_protocol::packets::Empty),
            ),
            (Part::Own, own_screen(&OwnScreen::Outside)),
        ] {
            if !now.contains_key(&part) && self.shown.remove(&part).is_some() {
                out.extend(encoded(&without));
            }
        }
        for (part, packet) in now {
            if self.shown.get(part) != Some(packet) {
                out.push(packet.clone());
                self.shown.insert(*part, packet.clone());
            }
        }
    }

    /// Whether a free view is where nothing is loaded (the player went elsewhere).
    fn strayed(&self) -> bool {
        let chunk = |v: f64| (v.floor() as i32) >> 4;
        let far = self.view_distance.max(2) + STRAY_CHUNKS;
        (chunk(self.at[0]) - chunk(self.position[0])).abs() > far
            || (chunk(self.at[2]) - chunk(self.position[2])).abs() > far
    }

    /// Something the viewer's client did. None of it goes any further than this.
    pub(crate) fn did(&mut self, did: &Did, out: &mut Vec<Vec<u8>>) {
        match *did {
            Did::Sneaked if self.attached => {
                self.look_through(self.viewer, out);
                self.put_at_player(out);
            }
            Did::Sneaked => {}
            Did::Clicked(entity) if entity != self.viewer => self.look_through(entity, out),
            Did::Clicked(_) => {}
            Did::WentTo(uuid) if uuid == self.player_uuid => {
                self.put_at_player(out);
                self.look_through(self.player, out);
            }
            Did::WentTo(_) => {}
            Did::Moved(at) => {
                if !self.attached {
                    self.at = at;
                }
            }
            Did::Typed => out.extend(encoded(&C::SystemChat(play::SystemChat {
                content: Tag::String("You're only watching: that wasn't sent".into()),
                overlay: false,
            }))),
        }
    }

    #[cfg(test)]
    pub(crate) fn following(&self) -> bool {
        self.following
    }
}

/// A packet's fields; a packet that can't be read is left out of the view.
pub(crate) fn read<T: Codec<T>>(payload: &[u8]) -> Option<T> {
    T::read(&mut Reader::new(payload)).ok()
}

/// `payload` with its id in front, as it is sent.
pub(crate) fn framed(packet: i32, payload: &[u8]) -> Vec<u8> {
    let mut w = horizon_protocol::buf::Writer::new();
    w.varint(packet);
    w.data.extend_from_slice(payload);
    w.data
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEWER: i32 = 2_000_000_000;
    const PLAYER: i32 = 42;

    fn spawn(dimension: &str) -> play::SpawnInfo {
        play::SpawnInfo {
            dimension_type: 0,
            dimension: dimension.into(),
            seed: 1,
            game_type: 0,
            previous_game_type: Some(1),
            debug: false,
            flat: false,
            last_death: None,
            portal_cooldown: 0,
            sea_level: 32,
        }
    }

    fn login() -> play::Login {
        play::Login {
            player_id: PLAYER,
            hardcore: false,
            levels: vec!["minecraft:overworld".into()],
            max_players: 20,
            chunk_radius: 2,
            simulation_distance: 2,
            reduced_debug_info: false,
            show_death_screen: true,
            limited_crafting: false,
            spawn: spawn("minecraft:overworld"),
            online_mode: true,
            enforces_secure_chat: true,
        }
    }

    fn view() -> View {
        View::new(
            VIEWER,
            5,
            &Joining {
                login: login(),
                packets: Vec::new(),
                player: PLAYER,
                player_uuid: 5,
                position: [0.0, 64.0, 0.0],
                rotation: (0.0, 0.0),
                view_distance: 2,
            },
        )
    }

    fn received(view: &mut View, packet: &C) -> Result<Vec<C>, Over> {
        let body = packet.encode();
        let mut r = Reader::new(&body);
        let id = r.varint().expect("an id");
        let mut out = Vec::new();
        view.received(id, &r.rest().into(), &mut out)?;
        Ok(decoded(out))
    }

    fn decoded(out: Vec<Vec<u8>>) -> Vec<C> {
        out.iter()
            .map(|body| {
                let mut r = Reader::new(body);
                let id = r.varint().expect("an id");
                C::decode(id, r.rest()).expect("a packet")
            })
            .collect()
    }

    /// A client draws no heads in its tab list on a server that isn't in online mode.
    #[test]
    fn the_client_is_told_the_servers_online_mode() {
        for online in [true, false] {
            let login = play::Login {
                online_mode: online,
                ..login()
            };
            for packets in [
                opening(&login, VIEWER, 9, "Bot"),
                super::super::playing::opening(&login),
            ] {
                let first = decoded(packets).swap_remove(0);
                assert!(matches!(first, C::Login(told) if told.online_mode == online));
            }
        }
    }

    /// What the server tells the player about itself would move the viewer, open menus over its
    /// view or change its game mode.
    #[test]
    fn what_is_the_players_own_stays_with_it() {
        let mut view = view();
        for own in [
            C::PlayerPosition(play::PlayerPosition {
                teleport: 1,
                position: [9.0; 3],
                delta: [0.0; 3],
                yaw: 0.0,
                pitch: 0.0,
                relatives: 0,
            }),
            C::SetHealth(play::SetHealth {
                health: 1.0,
                food: 1,
                saturation: 0.0,
            }),
            C::GameEvent(play::GameEvent {
                event: 3,
                param: 0.0,
            }),
            C::SetCamera(play::SetCamera { camera_id: 3 }),
            C::KeepAlive(horizon_protocol::packets::configuration::KeepAlive { id: 1 }),
            C::Ping(horizon_protocol::packets::configuration::Ping { id: 1 }),
        ] {
            assert_eq!(received(&mut view, &own).expect("goes on"), [], "{own:?}");
        }
        let rain = C::GameEvent(play::GameEvent {
            event: 7,
            param: 1.0,
        });
        assert_eq!(received(&mut view, &rain).expect("goes on"), [rain]);
    }

    #[test]
    fn a_respawn_keeps_the_viewer_a_spectator_and_the_new_body_takes_the_view_back() {
        let mut view = view();
        let mut out = Vec::new();
        view.did(&Did::Sneaked, &mut out);
        assert!(!view.following());
        let shown = received(
            &mut view,
            &C::Respawn(play::Respawn {
                spawn: spawn("minecraft:the_nether"),
                keep: 0,
            }),
        )
        .expect("goes on");
        assert!(matches!(&shown[0], C::Respawn(p) if p.spawn.game_type == SPECTATOR));
        let mut out = Vec::new();
        view.body(
            Body {
                fresh: true,
                packets: Vec::new(),
                position: [100.0, 70.0, 100.0],
                rotation: (0.0, 0.0),
            },
            &mut out,
        );
        assert!(view.following());
        let shown = decoded(out);
        assert!(
            shown
                .iter()
                .any(|p| matches!(p, C::SetEntityData(p) if p.id == VIEWER)),
            "the new body is see-through too"
        );
        assert!(matches!(
            shown.last(),
            Some(C::SetCamera(play::SetCamera { camera_id: PLAYER }))
        ));
    }

    #[test]
    fn a_free_view_left_behind_is_brought_back_and_one_nearby_is_not() {
        let mut view = view();
        view.did(&Did::Sneaked, &mut Vec::new());
        view.did(&Did::Moved([20.0, 64.0, 20.0]), &mut Vec::new());
        let body = |x: f64| Body {
            fresh: false,
            packets: Vec::new(),
            position: [x, 64.0, 0.0],
            rotation: (0.0, 0.0),
        };
        view.body(body(1.0), &mut Vec::new());
        assert!(!view.following());
        view.body(body(5000.0), &mut Vec::new());
        assert!(view.following());
    }

    #[test]
    fn signed_chat_is_shown_unsigned_and_a_server_switch_ends_the_view() {
        let mut view = view();
        assert!(
            received(
                &mut view,
                &C::StartConfiguration(horizon_protocol::packets::Empty)
            )
            .is_err()
        );
        let mut out = Vec::new();
        view.did(&Did::Typed, &mut out);
        assert!(matches!(&decoded(out)[..], [C::SystemChat(_)]));
    }

    fn screen(parts: &[(Part, u8)]) -> Arc<Screen> {
        Arc::new(
            parts
                .iter()
                .map(|(part, says)| (*part, vec![*says]))
                .collect(),
        )
    }

    #[test]
    fn the_players_screen_is_told_as_it_changes_and_only_from_its_eyes() {
        use Part::{Carried, Held, Menu, MenuSlot, Own};
        let mut view = view();
        let told = |view: &mut View, screen: Arc<Screen>| {
            let mut out = Vec::new();
            view.screen(screen, &mut out);
            out
        };
        let open = [
            (Held, 1),
            (Menu, 2),
            (MenuSlot(0), 3),
            (Carried, 4),
            (Own, 5),
        ];
        let all: Vec<Vec<u8>> = open.iter().map(|(_, says)| vec![*says]).collect();
        assert_eq!(told(&mut view, screen(&open)), all);
        assert!(told(&mut view, screen(&open)).is_empty());
        // One slot changed.
        let clicked = [
            (Held, 1),
            (Menu, 2),
            (MenuSlot(0), 9),
            (Carried, 4),
            (Own, 5),
        ];
        assert_eq!(told(&mut view, screen(&clicked)), [vec![9]]);
        // Another window with the same in it: all of it again.
        let other = [
            (Held, 1),
            (Menu, 7),
            (MenuSlot(0), 9),
            (Carried, 4),
            (Own, 5),
        ];
        assert_eq!(told(&mut view, screen(&other)), [vec![7], vec![9], vec![4]]);

        let close = encoded(&C::ContainerClose(play::ContainerClose { container: 0 })).unwrap();
        let outside = encoded(&own_screen(&OwnScreen::Outside)).unwrap();
        let mut out = Vec::new();
        view.did(&Did::Sneaked, &mut out);
        assert!(out.contains(&close) && out.contains(&outside));
        // From outside, nothing.
        assert!(told(&mut view, screen(&open)).is_empty());
        out.clear();
        view.did(&Did::Clicked(PLAYER), &mut out);
        assert!(out.ends_with(&all[1..]));
        assert!(!out.contains(&all[0]), "it still has the held slot");
    }
}
