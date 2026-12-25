//! The viewers of this player (`horizon_client::takeover`): the world a new one starts with, and
//! the player's own body, which its server never sends it.
use super::*;
use horizon_client::takeover::{
    self, Away, Body, Feed, Joining, Registries, Request, SessionMirror,
};

/// Equipment slots by `EquipmentSlot` ordinal: the hands, then feet to head.
type Worn = [Option<Stack>; 6];

#[derive(Default)]
pub(in crate::game) struct Viewers {
    pub(super) mirror: SessionMirror,
    pub(super) setup: takeover::Setup,
    pub(super) numbers: u64,
    /// Who plays this player, or is about to.
    pub(super) visit: Option<visit::Visit>,
    pub(super) settling: Option<visit::Settling>,
    /// The world (`SessionMirror::world`) the game's own player last ticked in, and how often.
    pub(super) ticked: (u64, u32),
    /// Asked to watch; their copy of the packets hasn't started.
    waiting: Vec<(u64, Feed)>,
    watching: Vec<Watcher>,
    pub(super) screen: super::viewers_screen::Watched,
}

struct Watcher {
    feed: Feed,
    shown: Shown,
    screen: Option<Arc<takeover::Screen>>,
}

/// The body as a viewer last got it.
#[derive(Clone, PartialEq)]
pub(super) struct Shown {
    /// `SessionMirror::respawns` when it was made: another, and it is made anew.
    respawns: u32,
    position: [f64; 3],
    rotation: (f32, f32),
    on_ground: bool,
    worn: Worn,
    /// The block it is breaking and how far it is: a server tells everyone else.
    crack: Option<([i32; 3], u8)>,
}

impl Remote {
    /// Whether anyone watches this player.
    pub(in crate::game) fn watched(&self) -> bool {
        !self.viewers.watching.is_empty()
    }

    /// Whether the player is still in `world` (`SessionMirror::world`).
    pub(super) fn is_in(&self, world: u64) -> bool {
        self.logged_in && self.reconfiguring.is_none() && self.viewers.mirror.world == world
    }

    /// A player's skin, as the server gave it.
    fn skin(&self, uuid: u128) -> Vec<horizon_protocol::packets::login::Property> {
        let property = self
            .skin_textures
            .get(&uuid)
            .and_then(|textures| textures.property.clone());
        property
            .map(
                |(value, signature)| horizon_protocol::packets::login::Property {
                    name: "textures".into(),
                    value,
                    signature,
                },
            )
            .into_iter()
            .collect()
    }
}

impl Game<'_> {
    /// Answers what viewers ask of this player.
    pub(super) fn answer_viewers(&mut self) {
        for request in takeover::requests(horizon_hooks::seat()) {
            let joining = self.remote.is_some();
            let playing = self.remote.as_ref().filter(|r| {
                r.logged_in && r.reconfiguring.is_none() && r.viewers.mirror.login().is_some()
            });
            match request {
                Request::Registries(answer) => {
                    let _ = answer.try_send(match playing {
                        Some(r) => Ok(Registries {
                            world: r.viewers.mirror.world,
                            registries: r.registries.clone(),
                            features: r.features.iter().map(|f| f.to_string()).collect(),
                            setup: r.viewers.setup.clone(),
                            profile: horizon_protocol::packets::login::GameProfile {
                                uuid: r.profile,
                                name: r.session.name.clone(),
                                properties: r.skin(r.profile),
                            },
                        }),
                        None => Err(Away {
                            why: "The bot isn't on its server".into(),
                            coming: joining,
                        }),
                    });
                }
                Request::Refusal { port, answer } => {
                    let away = (!joining).then(|| Away {
                        why: "The bot isn't on its server".into(),
                        coming: false,
                    });
                    let refusal = away.or_else(|| match port {
                        takeover::Port::Watch => None,
                        takeover::Port::Control => self.visit_refused(&std::sync::Weak::new()),
                    });
                    let _ = answer.try_send(refusal);
                }
                Request::Watch { feed, world } => self.copy_packets_to(feed, world),
                Request::Play {
                    feed,
                    world,
                    claim,
                    name,
                    settings,
                    answer,
                } => {
                    if let Some(visitor) = self.begin_visit(feed, world, claim, name, settings) {
                        let _ = answer.try_send(visitor);
                    }
                }
            }
        }
    }

    fn copy_packets_to(&mut self, feed: Feed, world: u64) {
        let Some(r) = self.remote.as_mut().filter(|r| r.is_in(world)) else {
            feed.moved();
            return;
        };
        r.viewers.numbers += 1;
        let number = r.viewers.numbers;
        r.session.tap(number, feed.tap());
        r.viewers.waiting.push((number, feed));
    }

    /// The network thread copies everything after this point to the viewer: here is the world up
    /// to it.
    pub(super) fn start_viewer(&mut self, number: u64) {
        if self.start_visit(number) {
            return;
        }
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let Some(i) = r.viewers.waiting.iter().position(|(n, _)| *n == number) else {
            return;
        };
        let (_, feed) = r.viewers.waiting.swap_remove(i);
        let Some((joining, shown)) = self.joining(true) else {
            feed.moved();
            return;
        };
        if feed.joined(joining)
            && let Some(r) = self.remote.as_mut()
        {
            r.viewers.watching.push(Watcher {
                feed,
                shown,
                screen: None,
            });
        }
    }

    /// `body`: with the player's body in it, for someone who isn't the player.
    pub(super) fn joining(&self, body: bool) -> Option<(Joining, Shown)> {
        // On its way to another server, the last one's world is over.
        let r = self.remote.as_ref().filter(|r| r.reconfiguring.is_none())?;
        let login = r.viewers.mirror.login()?.clone();
        let shown = self.shown()?;
        let mut packets = Vec::new();
        let mut say = |packet: C| packets.extend(takeover::encoded(&packet));
        // Before the players it names.
        say(r.viewers.mirror.tab_packet(|uuid| r.skin(uuid)));
        let session = self.session_snapshot_state(r);
        say(C::SetTime(play::SetTime {
            game_time: session.game_time,
            clocks: session.clocks,
        }));
        for packet in r.viewers.mirror.packets() {
            say(packet);
        }
        // GameEvent: 7 the rain's level, 8 the thunder's, 13 the wait for the first chunks.
        for (event, param) in [
            (7, session.rain_level),
            (8, session.thunder_level),
            (13, 0.0),
        ] {
            if event == 13 || param > 0.0 {
                say(C::GameEvent(play::GameEvent { event, param }));
            }
        }
        say(C::SetChunkCacheRadius(play::Distance {
            distance: r.view_distance,
        }));
        say(C::SetChunkCacheCenter(play::SetChunkCacheCenter {
            x: r.chunk_center.0,
            z: r.chunk_center.1,
        }));
        self.loaded_chunk_packets(&mut say);
        // After the chunks they stand in, the body with them: what it rides comes with the riders.
        if body {
            for packet in self.body_packets(&shown) {
                say(packet);
            }
            if let Some(packet) = r.viewers.mirror.attributes_packet() {
                say(packet);
            }
        }
        for packet in r.entity_mirror.packets() {
            say(packet);
        }
        // In frames as well as in the hand.
        for map in self.known_map_packets() {
            say(C::MapItemData(map));
        }
        Some((
            Joining {
                login,
                packets,
                player: r.entity_id,
                player_uuid: r.profile,
                position: shown.position,
                rotation: shown.rotation,
                view_distance: r.view_distance,
            },
            shown,
        ))
    }

    /// The body as it is now.
    fn shown(&self) -> Option<Shown> {
        let r = self.remote.as_ref()?;
        let p = self.player.as_ref()?;
        let held = self.inventory.get(self.selected)?;
        Some(Shown {
            respawns: r.viewers.mirror.respawns,
            position: [p.position.x, p.position.y, p.position.z],
            rotation: (self.yaw, self.pitch),
            on_ground: p.ground.on_ground,
            // `armor` is head first.
            worn: [
                held,
                &self.offhand,
                &self.armor[3],
                &self.armor[2],
                &self.armor[1],
                &self.armor[0],
            ]
            .map(|stack| self.to_network(stack).map(with_components)),
            crack: self.mining.as_ref().and_then(|m| Some((m.pos, m.stage()?))),
        })
    }

    /// The packets that put the body in the world.
    fn body_packets(&self, shown: &Shown) -> Vec<C> {
        let Some(r) = self.remote.as_ref() else {
            return Vec::new();
        };
        let Some(kind) = r
            .builtin
            .get("minecraft:entity_type")
            .and_then(|kinds| kinds.id("minecraft:player"))
        else {
            return Vec::new();
        };
        let (yaw, pitch) = shown.rotation;
        let mut out = vec![C::AddEntity(play::AddEntity {
            id: r.entity_id,
            uuid: r.profile,
            kind,
            position: shown.position,
            velocity: [0.0; 3],
            pitch: horizon_protocol::buf::pack_degrees(pitch),
            yaw: horizon_protocol::buf::pack_degrees(yaw),
            head_yaw: horizon_protocol::buf::pack_degrees(yaw),
            data: 0,
        })];
        let own = r.viewers.mirror.own_data();
        if !own.is_empty() {
            out.push(C::SetEntityData(play::SetEntityData {
                id: r.entity_id,
                values: own.to_vec(),
            }));
        }
        out.push(worn_packet(r.entity_id, &shown.worn, None));
        out.extend(crack_packet(r.entity_id, None, shown.crack));
        out
    }

    /// A packet about the body, to everyone watching.
    pub(in crate::game) fn show_viewers(&self, packet: &C) {
        let Some(r) = self.remote.as_ref().filter(|r| r.watched()) else {
            return;
        };
        let Some(packet) = takeover::encoded(packet) else {
            return;
        };
        for watcher in &r.viewers.watching {
            watcher.feed.body(Body {
                fresh: false,
                packets: vec![packet.clone()],
                position: watcher.shown.position,
                rotation: watcher.shown.rotation,
            });
        }
    }

    /// The end of the player's tick: what changed of its body, to everyone watching.
    pub(super) fn show_viewers_the_body(&mut self) {
        if !self.remote.as_ref().is_some_and(Remote::watched) {
            return;
        }
        let Some(now) = self.shown() else {
            return;
        };
        let Some(id) = self.remote.as_ref().map(|r| r.entity_id) else {
            return;
        };
        let mut watching = match self.remote.as_mut() {
            Some(r) => std::mem::take(&mut r.viewers.watching),
            None => return,
        };
        watching.retain_mut(|watcher| {
            let before = std::mem::replace(&mut watcher.shown, now.clone());
            let fresh = before.respawns != now.respawns;
            let packets = if fresh {
                let mut packets = vec![C::RemoveEntities(play::RemoveEntities { ids: vec![id] })];
                packets.extend(self.body_packets(&now));
                packets
            } else {
                moved(id, &before, &now)
            };
            if packets.is_empty() {
                return watcher.feed.open();
            }
            watcher.feed.body(Body {
                fresh,
                packets: packets.iter().filter_map(takeover::encoded).collect(),
                position: now.position,
                rotation: now.rotation,
            })
        });
        if let Some(r) = self.remote.as_mut() {
            r.viewers.watching = watching;
        }
        self.show_viewers_the_screen();
    }

    /// What the player has on its screen, to everyone who doesn't have it yet.
    fn show_viewers_the_screen(&mut self) {
        let Some(screen) = self.screen_shown() else {
            return;
        };
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        r.viewers.watching.retain_mut(|watcher| {
            let has = watcher.screen.as_ref();
            if has.is_some_and(|has| Arc::ptr_eq(has, &screen)) {
                return true;
            }
            watcher.screen = Some(screen.clone());
            watcher.feed.screen(screen.clone())
        });
    }
}

/// `stack` with its components as values: `to_network` keeps the ones the server sent as they came,
/// which only the packets to a server are written from.
pub(super) fn with_components(mut stack: Stack) -> Stack {
    if let Some(patch) = stack.wire.0.take() {
        match horizon_protocol::item::WirePatch::decode(&patch) {
            Ok((added, removed)) => (stack.added, stack.removed) = (added, removed),
            Err(error) => log::warn!("takeover: an item shown without its components: {error}"),
        }
    }
    stack
}

/// What a tick changed of the body.
fn moved(id: i32, before: &Shown, now: &Shown) -> Vec<C> {
    let mut out = Vec::new();
    if before.position != now.position
        || before.rotation != now.rotation
        || before.on_ground != now.on_ground
    {
        let (yaw, pitch) = now.rotation;
        out.push(C::EntityPositionSync(play::EntityPositionSync {
            id,
            path: play::PositionPath::Linear(now.position),
            yaw,
            pitch,
            on_ground: now.on_ground,
        }));
        if before.rotation.0 != yaw {
            out.push(C::RotateHead(play::RotateHead {
                id,
                head_yaw: horizon_protocol::buf::pack_degrees(yaw),
            }));
        }
    }
    if before.worn != now.worn {
        out.push(worn_packet(id, &now.worn, Some(&before.worn)));
    }
    if before.crack != now.crack {
        out.extend(crack_packet(id, before.crack, now.crack));
    }
    out
}

/// The crack in the block it is breaking now, else that the last one's is gone.
fn crack_packet(id: i32, before: Option<([i32; 3], u8)>, now: Option<([i32; 3], u8)>) -> Option<C> {
    // ServerLevel.destroyBlockProgress: -1 for none.
    let gone = before.map(|(pos, _)| (pos, u8::MAX));
    let (pos, progress) = now.or(gone)?;
    Some(C::BlockDestruction(play::BlockDestruction {
        id,
        pos,
        progress,
    }))
}

/// What the body holds and wears: all of it, or what differs from `before`.
fn worn_packet(id: i32, worn: &Worn, before: Option<&Worn>) -> C {
    C::SetEquipment(play::SetEquipment {
        id,
        slots: worn
            .iter()
            .enumerate()
            .filter(|(slot, stack)| before.is_none_or(|before| before[*slot] != **stack))
            .map(|(slot, stack)| (slot as u8, stack.clone()))
            .collect(),
    })
}
