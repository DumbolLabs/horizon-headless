//! A client that plays this player for a while (`horizon_client::takeover`): the game stands
//! still, follows what the client does, and goes on from there once it leaves. The server sees one
//! player on one connection throughout, and the bot's job a disconnect.
use super::*;
use horizon_client::takeover::{
    self, Away, Claim, Feed, Joining, Known, Left, Played, Turn, Visitor, encoded, place,
};
use horizon_protocol::packets::configuration::ClientInformation;
use std::sync::Weak;

/// How long the client has to load the world, and the game to be ready for it.
const LOADED_WITHIN: Duration = Duration::from_secs(30);
/// How long it has to answer where the player is: the player stands still meanwhile.
const TAKEN_WITHIN: Duration = Duration::from_secs(5);
/// How long the job sees nothing once the connection is lost under a client: it takes the visit
/// for a disconnect already, and this one has to be a new one.
const BETWEEN: Duration = Duration::from_millis(300);
/// Between the job's last key and the client's first, nobody steers the elytra.
const FLIES: &str = "The bot is flying: spectate it, or play it once it has landed";
/// Ticks the player stands still for once a client is gone, before it touches its inventory: nobody
/// clicks in one while walking.
const STILL_FOR: u32 = 10;
/// Ticks the server has to say what the inventory is.
const SETTLED_WITHIN: u32 = 100;
/// Ticks the player takes on a new server to say that it stands on the ground: its first says that
/// it doesn't, and a client that has stood there while it loaded takes it as said.
const LANDED_AFTER: u32 = 3;
/// Ticks a moving player has to come to a stand before a client gets it: from a sprint it takes 9.
const STOPS_WITHIN: u32 = 20;
/// `LivingEntity.travel` on the ground (ordinary blocks) and in the air.
const GROUND_FRICTION: f64 = 0.546;
const AIR_FRICTION: f64 = 0.91;

pub(super) struct Visit {
    number: u64,
    feed: Feed,
    visitor: Visitor,
    claim: Weak<Claim>,
    name: String,
    /// When it began, then when the player was offered.
    since: Instant,
    /// The game stands still for it.
    held: bool,
    /// Ticks the player has been coming to a stand for it, its job told already.
    stopping: u32,
    /// The client's options, as the server knows a client's.
    settings: ClientInformation,
}

/// A client that played the player when its server sent it to another, and comes along: the player
/// stays its own till it is there or gone.
pub(in crate::game) struct Moving {
    name: String,
    claim: Weak<Claim>,
}

/// The end of a visit: the player is the game's, but its job waits till the inventory is known.
pub(super) struct Settling {
    name: String,
    ticks: u32,
    /// `SessionMirror::inventories` when the server was asked.
    asked: Option<u32>,
}

/// What the job is told of a visit, kept past the connection.
#[derive(Clone, Copy, Debug, Default)]
pub(in crate::game) enum Seen {
    #[default]
    Nothing,
    /// A disconnect, for a visit.
    Visit,
    /// Nothing, since then: the connection was lost during one.
    Lost(Instant),
}

impl Seen {
    /// Whether the job may see the disconnect there really is.
    pub(in crate::game) fn disconnect(seen: &std::cell::Cell<Self>) -> bool {
        match seen.get() {
            Self::Nothing => true,
            Self::Visit => {
                seen.set(Self::Lost(Instant::now()));
                false
            }
            Self::Lost(since) if since.elapsed() < BETWEEN => false,
            Self::Lost(_) => {
                seen.set(Self::Nothing);
                true
            }
        }
    }
}

impl Game<'_> {
    fn visit(&self) -> Option<&Visit> {
        self.remote.as_ref()?.viewers.visit.as_ref()
    }

    fn visit_mut(&mut self) -> Option<&mut Visit> {
        self.remote.as_mut()?.viewers.visit.as_mut()
    }

    /// Whether a client plays this player instead of the game.
    pub(super) fn client_plays(&self) -> bool {
        self.visit().is_some_and(|visit| visit.held)
    }

    /// Who the job is told plays its bot, if anyone does.
    pub(in crate::game) fn played_by(&self) -> Option<&str> {
        let viewers = &self.remote.as_ref()?.viewers;
        let moving = self.moving_for();
        let visit = self
            .visit()
            .filter(|visit| visit.held || visit.stopping > 0);
        let settling = viewers.settling.as_ref();
        visit
            .map(|visit| visit.name.as_str())
            .or(settling.map(|settling| settling.name.as_str()))
            .or(moving.map(|moving| moving.name.as_str()))
    }

    /// The client that comes along with the player to another server, while it is there.
    fn moving_for(&self) -> Option<&Moving> {
        let moving = self.extras.moving.as_ref();
        moving.filter(|moving| moving.claim.strong_count() > 0)
    }

    /// The options to tell the server: the client's while it plays, but never its view distance.
    /// The bot's stays, or the server would send all the chunks in between, on every change of
    /// hands and over the bot's proxy.
    pub(super) fn wanted_information(&self) -> ClientInformation {
        let distance = client_view_distance(self.settings.render_distance);
        self.visit().filter(|visit| visit.held).map_or_else(
            || self.settings.client_information(distance),
            |visit| ClientInformation {
                view_distance: distance,
                ..visit.settings.clone()
            },
        )
    }

    /// Why the player can't be played now by who holds `claim`, if it can't.
    pub(super) fn visit_refused(&self, claim: &Weak<Claim>) -> Option<Away> {
        if self.flies() {
            return Some(Away {
                why: FLIES.into(),
                coming: false,
            });
        }
        let visit = self.visit().map(|visit| &visit.name);
        let moving = self.moving_for().filter(|m| !m.claim.ptr_eq(claim));
        visit
            .or(moving.map(|moving| &moving.name))
            .map(|name| Away {
                why: format!("{name} is playing this bot"),
                coming: true,
            })
    }

    pub(super) fn begin_visit(
        &mut self,
        feed: Feed,
        world: u64,
        claim: Weak<Claim>,
        name: String,
        settings: ClientInformation,
    ) -> Option<Visitor> {
        let refused = self.visit_refused(&claim);
        let Some(r) = self.remote.as_mut().filter(|r| r.is_in(world)) else {
            feed.moved();
            return None;
        };
        if let Some(away) = refused {
            feed.end(away.why);
            return None;
        }
        r.viewers.numbers += 1;
        let number = r.viewers.numbers;
        let hands = r.session.hands().clone();
        if !hands.begin(number, r.entity_id, r.session.outlet()) {
            feed.end("Someone is playing this bot");
            return None;
        }
        let visitor = Visitor::new(hands, number);
        r.session.tap(number, visitor.tap(&feed));
        r.viewers.visit = Some(Visit {
            number,
            feed,
            visitor: visitor.clone(),
            claim,
            name,
            since: Instant::now(),
            held: false,
            stopping: 0,
            settings,
        });
        Some(visitor)
    }

    /// The network thread copies everything after this point to the client: here is the world up
    /// to it. False if `number` isn't the visit's.
    pub(super) fn start_visit(&mut self, number: u64) -> bool {
        let Some(visit) = self.visit().filter(|visit| visit.number == number) else {
            return false;
        };
        match self.joining_player() {
            Some(joining) => {
                visit.feed.joined(joining);
            }
            None => visit.feed.moved(),
        }
        true
    }

    /// The world as a spectator gets it, with the player itself in place of its body.
    fn joining_player(&self) -> Option<Joining> {
        let r = self.remote.as_ref()?;
        let (mut joining, _) = self.joining(false)?;
        joining.login.spawn.game_type = r.game_mode;
        let own = r.viewers.mirror.own_packets();
        let packets = own.into_iter().chain(self.player_packets()?);
        joining
            .packets
            .extend(packets.filter_map(|packet| encoded(&packet)));
        Some(joining)
    }

    /// The inventory, the hand and what the player may do.
    fn player_packets(&self) -> Option<Vec<C>> {
        let r = self.remote.as_ref()?;
        // InventoryMenu: the crafting grid, the armor from the head down, the inventory, the
        // hotbar, the off hand.
        let mut items = vec![None; 5];
        let stacks = self
            .armor
            .iter()
            .chain(self.inventory.get(9..36)?)
            .chain(self.inventory.get(..9)?)
            .chain(std::iter::once(&self.offhand));
        items.extend(stacks.map(|stack| self.to_network(stack).map(viewers::with_components)));
        let mut out = vec![
            C::ContainerSetContent(play::ContainerSetContent {
                container: 0,
                state: r.inventory_state_id,
                items,
                carried: None,
            }),
            C::SetHeldSlot(play::SetHeldSlot {
                slot: self.selected as i32,
            }),
        ];
        out.extend(r.abilities.clone().map(C::PlayerAbilities));
        out.extend(self.known_recipe_packets());
        let cooldowns = self.cooldowns.remaining().filter(|(_, left)| *left > 0);
        out.extend(cooldowns.map(|(group, left)| {
            C::Cooldown(play::Cooldown {
                group: group.to_string(),
                duration: left,
            })
        }));
        Some(out)
    }

    /// As a tick begins, where a player's own actions are: gives the player to a client that is ready, and takes it back.
    pub(super) fn tend_visit(&mut self) {
        if self.extras.moving.is_some() && self.moving_for().is_none() {
            log::info!("takeover: nobody came along with the bot");
            self.extras.moving = None;
            self.extras.seen.set(Seen::Nothing);
        }
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        let Some(visit) = &r.viewers.visit else {
            return;
        };
        let (waited, feed, visitor) = (
            visit.since.elapsed(),
            visit.feed.clone(),
            visit.visitor.clone(),
        );
        match r.session.hands().turn(visit.number) {
            Turn::Loading | Turn::Ready if waited > LOADED_WITHIN => {
                feed.end("The bot's world took too long");
                visitor.release();
            }
            Turn::Ready => self.hand_over(),
            Turn::Handing if waited > TAKEN_WITHIN => {
                feed.end("Your game took too long");
                visitor.release();
            }
            Turn::Loading | Turn::Handing | Turn::Playing => {}
            Turn::Over => self.take_back(),
        }
    }

    fn flies(&self) -> bool {
        self.player.as_ref().is_some_and(|p| p.fall_flying)
    }

    /// The game lets go of everything and tells the client where the player stands.
    fn hand_over(&mut self) {
        // It took off while the client loaded.
        if self.flies() {
            if let Some(visit) = self.visit() {
                visit.feed.end(FLIES);
                visit.visitor.release();
            }
            return;
        }
        let ready = self.remote.as_ref().is_some_and(|r| {
            // The last visit's end first: the client is told what the inventory is.
            r.viewers.settling.is_none()
                && r.joined
                && r.loaded_sent
                && r.viewers.ticked.0 == r.viewers.mirror.world
                && r.viewers.ticked.1 >= LANDED_AFTER
                && r.reconfiguring.is_none()
                && !r.level_load.is_active()
        });
        // Also a dead player: the client has the Respawn button.
        if !ready || self.player.is_none() {
            return;
        }
        self.let_go();
        if self.still_moves() {
            return;
        }
        self.remote_close_open_container();
        self.close_screens();
        self.remote_send_carried();
        let Some(packets) = self.player_packets() else {
            return;
        };
        let (Some(r), Some(p)) = (self.remote.as_ref(), self.player.as_ref()) else {
            return;
        };
        let Some(visit) = &r.viewers.visit else {
            return;
        };
        let known = Known {
            input: r.last_input,
            sprinting: r.was_sprinting,
            slot: r.carried.get().map(|slot| slot as i16),
            look: Some(r.position_sender.rotation()),
            sequence: r.sequence,
        };
        let mut packets: Vec<Vec<u8>> = packets.iter().filter_map(encoded).collect();
        let offered = r.session.hands().offer(visit.number, known, |teleport| {
            packets.extend(encoded(&place(
                teleport,
                [p.position.x, p.position.y, p.position.z],
                [p.velocity.x, p.velocity.y, p.velocity.z],
                (self.yaw, self.pitch),
            )));
            visit.feed.tell(packets);
        });
        if !offered {
            return;
        }
        self.extras.seen.set(Seen::Visit);
        let viewers = self.remote.as_mut().map(|r| &mut r.viewers);
        if let Some(viewers) = viewers
            && let Some(visit) = viewers.visit.as_mut()
        {
            viewers.settling = None;
            self.extras.moving = None;
            visit.held = true;
            visit.since = Instant::now();
            log::info!("takeover: {} plays the bot", visit.name);
        }
    }

    /// Whether the player still slides or falls with its keys up. A client's own player takes itself
    /// for in the air in its first tick: given a moving one, it would slide on as nobody does on
    /// the ground, and the server sees that.
    fn still_moves(&mut self) -> bool {
        let moves = self.player.as_ref().is_some_and(|p| {
            // Its tick makes the last bit of speed nothing; the server's anticheat sees even that.
            !p.ground.on_ground || p.velocity.x != 0.0 || p.velocity.z != 0.0
        });
        let Some(visit) = self.visit_mut() else {
            return false;
        };
        // In water or on a ladder it never stands.
        if !moves || visit.stopping >= STOPS_WITHIN {
            return false;
        }
        visit.stopping += 1;
        self.extras.seen.set(Seen::Visit);
        true
    }

    /// Every key and button up, nothing being broken or used.
    fn let_go(&mut self) {
        self.stop_mining();
        self.stop_remote_mining();
        if self.using.is_some() {
            self.release_remote_use();
        }
        self.keys_up();
        self.release_sent_keys();
    }

    /// The game's own; the server isn't told.
    fn keys_up(&mut self) {
        self.keys.clear();
        (self.left, self.right) = (false, false);
        self.native_input.mappings.release_all();
    }

    /// The keys and the sprint the server still has go up now, not at the next tick: what follows
    /// touches a window, which nobody does while walking.
    fn release_sent_keys(&mut self) {
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let (input, sprinting, id) = (
            std::mem::take(&mut r.last_input),
            std::mem::take(&mut r.was_sprinting),
            r.entity_id,
        );
        if input != 0 {
            self.send(S::PlayerInput(play::PlayerInput { flags: 0 }));
        }
        if sprinting {
            self.send(S::PlayerCommand(play::PlayerCommand {
                id,
                action: 2,
                data: 0,
            }));
        }
        if let Some(player) = self.player.as_mut() {
            player.sprinting = false;
        }
    }

    /// The player's tick while a client plays it: the game's copy of it goes where it went.
    pub(super) fn follow_client(&mut self) {
        let Some(r) = self.remote.as_ref() else {
            return;
        };
        let Some(visit) = &r.viewers.visit else {
            return;
        };
        let hands = r.session.hands().clone();
        if let Some((mut played, known)) = hands.played(visit.number) {
            let said = std::mem::take(&mut played.said);
            if let Some(settings) = played.settings.take()
                && let Some(visit) = self.visit_mut()
            {
                visit.settings = takeover::within_reason(settings);
            }
            self.follow(played, known);
            for line in said {
                hands.speaking(|| match line.strip_prefix('/') {
                    Some(command) => self.send_command(command),
                    None => self.send_signed_chat(&line),
                });
            }
        }
        self.show_viewers_the_body();
    }

    fn follow(&mut self, played: Played, known: Known) {
        if let Some(player) = self.player.as_mut() {
            self.previous_position = player.position;
            if let Some([x, y, z]) = played.position {
                player.position = Vec3::new(x, y, z);
            }
            if let Some(flags) = played.ground {
                player.ground.on_ground = flags & 1 != 0;
                player.collision.horizontal = flags & 2 != 0;
            }
            if let Some(flying) = played.flying {
                player.flying = flying;
            }
            player.sprinting = known.sprinting;
        }
        if let Some((yaw, pitch)) = played.rotation {
            (self.yaw, self.pitch) = (yaw, pitch);
        }
        if let Some((position, yaw, pitch)) = played.vehicle {
            self.remote_move_vehicle_and_file(position, yaw, pitch);
        }
        if let Some(slot) = known.slot
            && let Ok(slot) = usize::try_from(slot)
            && slot < 9
        {
            self.selected = slot;
        }
        if let Some(r) = self.remote.as_mut() {
            r.sequence = r.sequence.max(played.sequence);
        }
        if played.swung {
            self.swing_arm();
        }
        if played.closed.is_some()
            && self
                .remote
                .as_ref()
                .is_some_and(|r| r.menu.as_ref().is_some())
        {
            self.remote_client_side_close_container();
        }
    }

    /// The client is gone: the player goes on from where it left it, on the same connection.
    pub(super) fn take_back(&mut self) {
        let Some(visit) = self.remote.as_mut().and_then(|r| r.viewers.visit.take()) else {
            return;
        };
        let left = self
            .remote
            .as_ref()
            .and_then(|r| r.session.hands().left())
            .unwrap_or_default();
        if !visit.held {
            // Its job goes on.
            if visit.stopping > 0 {
                self.extras.seen.set(Seen::Nothing);
            }
            // Not given yet: if it isn't gone, it is to ask again where the player is next.
            visit.feed.moved();
            visit.visitor.release();
            return;
        }
        // Another server: what the client did on this one is over, and it comes along.
        if left.moved {
            log::info!("takeover: {}'s bot goes to another server", visit.name);
            self.keys_up();
            (self.using, self.mining) = (None, None);
            self.extras.moving = Some(Moving {
                name: visit.name,
                claim: visit.claim,
            });
            return;
        }
        log::info!("takeover: {} gave the bot back", visit.name);
        let Left {
            known,
            digging,
            mut played,
            moved: _,
        } = left;
        let velocity = played.velocity;
        // Lines typed in its last moment are not said for it.
        played.said.clear();
        self.follow(played, known);
        if let Some(player) = self.player.as_mut() {
            // What the client's last tick left the player with.
            let ground = player.ground.on_ground;
            let friction = if ground {
                GROUND_FRICTION
            } else {
                AIR_FRICTION
            };
            let fall = if ground { 0.0 } else { velocity[1] };
            player.velocity = Vec3::new(
                velocity[0] * friction,
                (fall - 0.08) * 0.98,
                velocity[2] * friction,
            );
        }
        self.keys_up();
        (self.using, self.mining) = (None, None);
        let (yaw, pitch) = (self.yaw, self.pitch);
        let (Some(r), Some(p)) = (self.remote.as_mut(), self.player.as_ref()) else {
            return;
        };
        r.last_input = known.input;
        r.was_sprinting = known.sprinting;
        r.carried
            .set(known.slot.and_then(|slot| usize::try_from(slot).ok()));
        r.position_sender.resume(
            [p.position.x, p.position.y, p.position.z],
            known.look.unwrap_or((yaw, pitch)),
            p.ground.on_ground,
            p.collision.horizontal,
        );
        r.viewers.settling = Some(Settling {
            name: visit.name,
            ticks: 0,
            asked: None,
        });
        // LivingEntity's flags: an item in use.
        let using = r.viewers.mirror.own_data().iter().any(|(index, _, value)| {
            *index == 8
                && matches!(value, horizon_protocol::entity_data::Value::Byte(b) if b & 1 != 0)
        });
        self.release_sent_keys();
        if let Some(pos) = digging {
            self.send(S::PlayerAction(play::PlayerAction {
                action: 2,
                pos,
                direction: 0,
                sequence: 0,
            }));
        }
        if using {
            self.send_action(6);
        }
        // Also with no window open: the client may hold a stack, or have one in its crafting grid.
        self.remote_close_container();
        self.close_screens();
        self.show_viewers_the_body();
    }

    /// No screen is open but a dead player's.
    fn close_screens(&mut self) {
        if self.screen != Screen::Dead {
            self.set_screen(Screen::Playing);
        }
    }

    /// The player's tick after a visit, till its job may go on.
    pub(super) fn settle(&mut self) {
        let alive = self
            .player
            .as_ref()
            .is_some_and(|p| p.health.health() > 0.0);
        let Some(r) = self.remote.as_mut() else {
            return;
        };
        let world = r.viewers.mirror.world;
        r.viewers.ticked = match r.viewers.ticked {
            (last, ticks) if last == world => (last, ticks.saturating_add(1)),
            _ => (world, 1),
        };
        let (inventories, state) = (r.viewers.mirror.inventories, r.inventory_state_id);
        let Some(settling) = r.viewers.settling.as_mut() else {
            return;
        };
        settling.ticks += 1;
        let known = settling.asked.is_some_and(|asked| asked != inventories);
        // Dead, it is given its things again when its job has it respawn.
        if known || !alive || settling.ticks > SETTLED_WITHIN {
            r.viewers.settling = None;
            self.extras.seen.set(Seen::Nothing);
            return;
        }
        if settling.ticks != STILL_FOR {
            return;
        }
        settling.asked = Some(inventories);
        // A click on nothing, made with an old state: the server answers with the whole
        // inventory, of which the game knows only what the server didn't leave to the client.
        self.send(S::ContainerClick(play::ContainerClick {
            container: 0,
            state: (state + 1) & 0x7fff,
            slot: -999,
            button: 0,
            input: 0,
            changed: Vec::new(),
            carried: None,
        }));
        // The click opened the inventory, as far as anyone can tell.
        self.send(S::ContainerClose(play::ContainerClose { container: 0 }));
    }

    /// The job's disconnect while a client plays the bot (`takeover::visit_reason`).
    pub(in crate::game) fn visit_disconnect(&self) -> Option<(String, bool)> {
        self.played_by()
            .map(|name| (takeover::visit_reason(name), true))
    }
}
