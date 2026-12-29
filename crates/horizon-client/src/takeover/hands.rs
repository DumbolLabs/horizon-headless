//! Whose hands the connection is in: the game's, or those of a client that took the player over.
//!
//! The server sees one player on one connection throughout. What it waits for an answer to (a
//! ping, a teleport, a batch of chunks) is answered once, by whoever has the player when the
//! answer is due, and a key held by one side is let go of by the other. Everything here happens
//! under one lock, so nothing is sent by both sides or by neither around a change of hands.
use horizon_protocol::ids::play::clientbound as id;
use horizon_protocol::ids::play::serverbound::COMMAND_SUGGESTION;
use horizon_protocol::packets::play::{self, Serverbound as S};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

/// The host's own teleports, which only the visiting client hears of, count up from here: a
/// server's count up from 0.
const HOST_TELEPORTS: i32 = i32::MIN;
/// Ticks a client has, once it has loaded, to stand on the ground: its new player takes itself for
/// in the air until it has moved once, and the server knows better. In water it never does.
const LANDS_WITHIN: u32 = 3;

/// The way out to the server.
pub trait Outlet: Send {
    /// Sends an encoded play packet, or drops it if the connection isn't in the play phase it was
    /// in when the visit began. False if it was dropped.
    fn send(&self, body: &[u8]) -> bool;
}

/// What the server gets one answer to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Owed {
    Ping(i32),
    Teleport(i32),
    Batch,
    /// The server takes the time till the answer as the player's ping.
    Alive(i64),
}

impl Owed {
    fn answered_by(packet: &S) -> Option<Self> {
        match packet {
            S::Pong(p) => Some(Self::Ping(p.id)),
            S::AcceptTeleportation(p) => Some(Self::Teleport(p.id)),
            S::ChunkBatchReceived(_) => Some(Self::Batch),
            S::KeepAlive(p) => Some(Self::Alive(p.id)),
            _ => None,
        }
    }
}

/// An answer the server still waits for, with what each side has said to it so far.
struct Waiting {
    what: Owed,
    game: Option<Vec<u8>>,
    client: Option<Vec<u8>>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    /// The game plays; a visiting client, if any, is still loading.
    #[default]
    Game,
    /// The game stands still and the client is told where: it plays once it answers that.
    Handing,
    Client,
}

/// Where a visit is, for the game.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Turn {
    /// The client loads the world.
    Loading,
    /// It has, and waits to be given the player.
    Ready,
    Handing,
    Playing,
    /// The visit is over: the player is the game's.
    Over,
}

/// The keys and the slot as the server knows them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Known {
    /// `ServerboundPlayerInputPacket`'s flags.
    pub input: u8,
    pub sprinting: bool,
    /// The last one sent, as `MultiPlayerGameMode.carriedIndex` keeps it: also where the server
    /// has chosen another since.
    pub slot: Option<i16>,
    /// The look the server was told last; none since a teleport, after which it is said again.
    pub look: Option<(f32, f32)>,
    /// The game's last click (`ServerboundUseItemOnPacket.sequence`): the client's go on from it.
    pub sequence: i32,
}

/// What the client did since the game last asked.
#[derive(Debug, Default)]
pub struct Played {
    pub position: Option<[f64; 3]>,
    pub rotation: Option<(f32, f32)>,
    /// How far it went in its last tick.
    pub velocity: [f64; 3],
    /// Where it steered what it rides, and the way that faces.
    pub vehicle: Option<([f64; 3], f32, f32)>,
    /// On the ground, against a wall (`ServerboundMovePlayerPacket`'s flags).
    pub ground: Option<u8>,
    pub flying: Option<bool>,
    pub swung: bool,
    /// The window it closed.
    pub closed: Option<i32>,
    /// Chat lines, and commands with their `/`: the game says them, as only it can sign them.
    pub said: Vec<String>,
    pub settings: Option<horizon_protocol::packets::configuration::ClientInformation>,
    /// The highest block prediction it made.
    pub sequence: i32,
}

/// What went between a client that plays and the server, said once when the visit ends: whether the
/// server heard of what a player says did nothing, and what it did about it.
#[derive(Debug, Default)]
struct Tally {
    moves: u32,
    digs: u32,
    uses: u32,
    clicks: u32,
    /// Of all it sent, what the connection didn't take.
    dropped: std::cell::Cell<u32>,
    /// The server's: teleports of the player, answers to digs and uses, changed blocks, windows.
    teleports: u32,
    acks: u32,
    blocks: u32,
    windows: u32,
    last_move: Option<[f64; 3]>,
    last_teleport: Option<[f64; 3]>,
    /// Lines said of single clicks and their answers.
    lines: usize,
    /// The blocks clicked last.
    clicked: std::collections::VecDeque<[i32; 3]>,
}

/// Of one visit, so that a long one doesn't fill the log.
const LINES: usize = 300;

impl Tally {
    /// A line on a single click or its answer.
    fn line(&mut self, line: Option<String>) {
        if let Some(line) = line
            && self.lines < LINES
        {
            self.lines += 1;
            log::info!("takeover: {line}");
        }
    }

    /// What the client did with its hands: on DonutSMP it could walk but not break, place or eat
    /// though the server answered every click (2026-12-27).
    fn clicks(&mut self, packet: &S, known: &Known) {
        let line = match packet {
            S::PlayerAction(p) => {
                self.clicks_on(p.pos);
                format!(
                    "action {} on {:?} face {} seq {}",
                    p.action, p.pos, p.direction, p.sequence
                )
            }
            S::UseItemOn(p) => {
                self.clicks_on(p.pos);
                format!(
                    "use on {:?} face {} hand {} seq {}",
                    p.pos, p.face, p.hand, p.sequence
                )
            }
            S::UseItem(p) => format!(
                "use hand {} seq {} look {:?}",
                p.hand,
                p.sequence,
                (p.yaw, p.pitch)
            ),
            S::SetCarriedItem(p) => format!("slot {}", p.slot),
            S::ContainerClose(p) => format!("closes window {}", p.container),
            _ => return,
        };
        let (slot, look, at) = (known.slot, known.look, self.last_move);
        self.line(Some(format!(
            "client: {line}; slot {slot:?}, look {look:.1?}, at {at:.2?}"
        )));
    }

    fn clicks_on(&mut self, pos: [i32; 3]) {
        if self.clicked.back() != Some(&pos) {
            self.clicked.push_back(pos);
            if self.clicked.len() > 8 {
                self.clicked.pop_front();
            }
        }
    }

    /// The server's word on what the client clicked, held or ate.
    fn answers(&mut self, packet: i32, payload: &[u8]) {
        use super::view::read;
        let line = match packet {
            id::BLOCK_CHANGED_ACK => {
                read::<play::BlockChangedAck>(payload).map(|p| format!("ack {}", p.sequence))
            }
            id::BLOCK_UPDATE => read::<play::BlockUpdate>(payload)
                .filter(|p| {
                    let near =
                        |c: &[i32; 3]| (0..3).map(|i| (c[i] - p.pos[i]).abs()).sum::<i32>() <= 1;
                    self.clicked.iter().any(near)
                })
                .map(|p| format!("block {:?} is {}", p.pos, p.state)),
            id::OPEN_SCREEN => {
                read::<play::OpenScreen>(payload).map(|p| format!("opens window {}", p.container))
            }
            id::PLAYER_POSITION => read::<play::PlayerPosition>(payload).map(|p| {
                format!(
                    "teleport {} to {:.2?} relative {}",
                    p.teleport, p.position, p.relatives
                )
            }),
            id::CONTAINER_CLOSE => Some("closes the window".into()),
            id::SET_HELD_SLOT => {
                read::<play::SetHeldSlot>(payload).map(|p| format!("slot {}", p.slot))
            }
            id::SET_HEALTH => read::<play::SetHealth>(payload)
                .map(|p| format!("health {} food {}", p.health, p.food)),
            _ => None,
        };
        self.line(line.map(|line| format!("server: {line}")));
    }

    fn count(&mut self, packet: &S) {
        match packet {
            S::MovePlayerPos(play::MovePlayerPos { x, y, z, .. })
            | S::MovePlayerPosRot(play::MovePlayerPosRot { x, y, z, .. }) => {
                self.moves += 1;
                self.last_move = Some([*x, *y, *z]);
            }
            S::PlayerAction(_) => self.digs += 1,
            S::UseItem(_) | S::UseItemOn(_) => self.uses += 1,
            S::ContainerClick(_) => self.clicks += 1,
            _ => {}
        }
    }
}

impl std::fmt::Display for Tally {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "sent {} moves, {} digs, {} uses, {} window clicks ({} packets dropped); the server \
             answered with {} acks, {} block changes, {} windows, {} teleports; last move {:.1?}, \
             last teleport {:.1?}",
            self.moves,
            self.digs,
            self.uses,
            self.clicks,
            self.dropped.get(),
            self.acks,
            self.blocks,
            self.windows,
            self.teleports,
            self.last_move,
            self.last_teleport
        )
    }
}

/// What a client left behind.
#[derive(Debug, Default)]
pub struct Left {
    pub known: Known,
    /// The block it was breaking.
    pub digging: Option<[i32; 3]>,
    pub played: Played,
    /// The visit ended as the server sent the player to another one: the client comes along.
    pub moved: bool,
}

#[derive(Default)]
struct State {
    /// The visit's number; none is 0.
    visit: u64,
    /// The player's entity id.
    player: i32,
    out: Option<Box<dyn Outlet>>,
    phase: Phase,
    /// In the order the server asked.
    waiting: Vec<Waiting>,
    /// What the client answered before the game got to it: the game's own answer isn't sent.
    answered: Vec<Owed>,
    /// The game's `PlayerLoaded`, unsent.
    loaded: Option<Vec<u8>>,
    client_loaded: bool,
    ready: bool,
    /// Ticks since the visiting client has loaded, until it is ready.
    landing: Option<u32>,
    /// The teleport the client takes the player over with.
    offered: Option<i32>,
    offers: i32,
    known: Known,
    /// The keys the client held before the player was its own.
    held: Known,
    digging: Option<[i32; 3]>,
    /// The client's last position, and how far it went since its last tick.
    last: Option<[f64; 3]>,
    step: [f64; 3],
    /// The game says something for the client.
    speaking: bool,
    played: Played,
    left: Option<Left>,
    tally: Tally,
}

/// One connection's.
#[derive(Default)]
pub struct Hands {
    /// Whether the game's packets have to be looked at at all.
    engaged: AtomicBool,
    state: Mutex<State>,
}

/// Held while the game sends one packet ([`Hands::game_sends`]).
pub struct Sending<'a>(#[expect(dead_code)] Option<MutexGuard<'a, State>>);

impl Hands {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    // The game's side.

    /// Whether the game may send `packet`: nothing if not, else what to hold while it is sent.
    /// An answer refused is kept for when the player is the game's again.
    pub fn game_sends(&self, packet: &S) -> Option<Sending<'_>> {
        if !self.engaged.load(Ordering::Acquire) {
            return Some(Sending(None));
        }
        let mut state = self.lock();
        let sent = state.game_sends(packet);
        self.settle(&state);
        sent.then_some(Sending(Some(state)))
    }

    /// Whether the game may send something that answers nothing.
    pub fn game_plays(&self) -> bool {
        !self.engaged.load(Ordering::Acquire) || self.lock().phase == Phase::Game
    }

    /// A visit begins. False while there is one.
    pub fn begin(&self, visit: u64, player: i32, out: Box<dyn Outlet>) -> bool {
        let mut state = self.lock();
        if state.visit != 0 {
            return false;
        }
        *state = State {
            visit,
            player,
            out: Some(out),
            answered: std::mem::take(&mut state.answered),
            ..State::default()
        };
        self.engaged.store(true, Ordering::Release);
        true
    }

    pub fn turn(&self, visit: u64) -> Turn {
        let state = self.lock();
        if state.visit != visit {
            return Turn::Over;
        }
        match state.phase {
            Phase::Game if state.ready => Turn::Ready,
            Phase::Game => Turn::Loading,
            Phase::Handing => Turn::Handing,
            Phase::Client => Turn::Playing,
        }
    }

    /// Gives the player to the client, `known` being what the server knows of it. `tell` sends the
    /// client the teleport of the given id to where the player is; its answer is the change of
    /// hands. False if the server has just moved the player and the game doesn't know yet: to be
    /// tried again.
    pub fn offer(&self, visit: u64, known: Known, tell: impl FnOnce(i32)) -> bool {
        let mut state = self.lock();
        if state.visit != visit
            || state.phase != Phase::Game
            || state.owes(|what| matches!(what, Owed::Teleport(_)))
        {
            return false;
        }
        state.offers += 1;
        let teleport = HOST_TELEPORTS + state.offers;
        state.offered = Some(teleport);
        state.known = known;
        state.phase = Phase::Handing;
        // Under the lock: whatever the server sends next reaches the client after it.
        tell(teleport);
        true
    }

    /// The game got the server's teleport `id`. False if the client answered it already, and has
    /// been wherever it went since.
    pub fn teleported(&self, id: i32) -> bool {
        if !self.engaged.load(Ordering::Acquire) {
            return true;
        }
        let mut state = self.lock();
        if take(&mut state.answered, Owed::Teleport(id)) {
            self.settle(&state);
            return false;
        }
        // Where the client was before it.
        state.last = None;
        state.step = [0.0; 3];
        state.played.velocity = [0.0; 3];
        state.played.position = None;
        state.played.rotation = None;
        // Nor is the player where a client that left just before it had it: the server has moved it
        // since (kviserrr believed itself 17 blocks from where it was put, 2026-12-27).
        if let Some(left) = &mut state.left {
            left.played.position = None;
            left.played.rotation = None;
            left.played.velocity = [0.0; 3];
            left.known.look = None;
        }
        true
    }

    /// What the client did since the last call, and its keys.
    pub fn played(&self, visit: u64) -> Option<(Played, Known)> {
        let mut state = self.lock();
        if state.visit != visit {
            return None;
        }
        let velocity = state.played.velocity;
        let played = std::mem::replace(
            &mut state.played,
            Played {
                velocity,
                ..Played::default()
            },
        );
        Some((played, state.known))
    }

    /// Sends what `say` does although the client has the player.
    pub fn speaking(&self, say: impl FnOnce()) {
        self.lock().speaking = true;
        say();
        self.lock().speaking = false;
    }

    /// What the last client left behind, once its visit is over.
    pub fn left(&self) -> Option<Left> {
        let mut state = self.lock();
        let left = state.left.take();
        self.settle(&state);
        left
    }

    /// Stops looking at the game's packets once no answer is outstanding between the two.
    fn settle(&self, state: &State) {
        // What the client left has yet to hear of a teleport the game gets to first.
        if state.visit == 0 && state.answered.is_empty() && state.left.is_none() {
            self.engaged.store(false, Ordering::Release);
        }
    }

    // The visiting client's side.

    /// A packet from the server; `pass` hands it to the client. Under the lock, so the client
    /// can't answer it before it is known.
    pub(super) fn server_sent(
        &self,
        visit: u64,
        packet: i32,
        payload: &[u8],
        pass: impl FnOnce(&[u8]) -> bool,
    ) -> bool {
        let mut state = self.lock();
        if state.visit != visit {
            return false;
        }
        state.server_sent(packet, payload);
        if packet == id::BLOCK_CHANGED_ACK
            && let Some(p) = super::view::read::<play::BlockChangedAck>(payload)
        {
            // As the client numbers its own; one of the game's says nothing to it.
            let sequence = p.sequence - state.known.sequence;
            return sequence <= 0 || pass(&acked(sequence));
        }
        // Reconfigured: the visit has ended, but the client is to hear why.
        pass(payload)
    }

    /// A packet from the client, `body` being all of it.
    pub(super) fn client_sent(&self, visit: u64, packet: &S, body: &[u8]) -> Turn {
        let mut state = self.lock();
        if state.visit != visit {
            return Turn::Over;
        }
        state.client_sent(packet, body);
        match state.phase {
            Phase::Client => Turn::Playing,
            Phase::Handing => Turn::Handing,
            Phase::Game => Turn::Loading,
        }
    }

    /// The client is gone: the player is the game's from here on.
    pub(super) fn release(&self, visit: u64) {
        let mut state = self.lock();
        if state.visit == visit {
            state.release();
        }
    }
}

/// `ClientboundBlockChangedAckPacket`'s fields.
fn acked(sequence: i32) -> Vec<u8> {
    let body = play::Clientbound::BlockChangedAck(play::BlockChangedAck { sequence }).encode();
    let mut fields = horizon_protocol::buf::Reader::new(&body);
    let _ = fields.varint();
    fields.rest().to_vec()
}

/// A click of the client's, numbered on from the game's `last`. A client that just joined starts at
/// 1, and a player's never go back. (Likely why DonutSMP answered each and placed nothing,
/// 2026-12-27; a test server doesn't mind.) None: `packet` has no number, as one that lets go of a dig.
fn numbered(packet: &S, last: i32) -> Option<S> {
    let mut packet = packet.clone();
    let sequence = match &mut packet {
        S::PlayerAction(p) => &mut p.sequence,
        S::UseItem(p) => &mut p.sequence,
        S::UseItemOn(p) => &mut p.sequence,
        _ => return None,
    };
    if *sequence <= 0 || last == 0 {
        return None;
    }
    *sequence += last;
    Some(packet)
}

fn take(list: &mut Vec<Owed>, what: Owed) -> bool {
    let found = list.iter().position(|w| *w == what);
    found.map(|i| list.remove(i)).is_some()
}

impl State {
    fn send(&self, body: &[u8]) {
        if let Some(out) = &self.out
            && !out.send(body)
        {
            self.tally.dropped.set(self.tally.dropped.get() + 1);
        }
    }

    fn say(&self, packet: &S) {
        match packet.try_encode() {
            Ok(body) => self.send(&body),
            Err(error) => log::warn!("takeover: not sent: {error}"),
        }
    }

    fn owes(&self, is: impl Fn(Owed) -> bool) -> bool {
        self.waiting.iter().any(|w| is(w.what))
    }

    fn game_sends(&mut self, packet: &S) -> bool {
        if let Some(what) = Owed::answered_by(packet) {
            if take(&mut self.answered, what) {
                return false;
            }
            let Some(i) = self.waiting.iter().position(|w| w.what == what) else {
                return true;
            };
            if self.phase == Phase::Client {
                // The first of a kind it hasn't answered yet.
                let mut same = self.waiting.iter_mut().filter(|w| w.what == what);
                if let Some(waiting) = same.find(|w| w.game.is_none()) {
                    waiting.game = packet.try_encode().ok();
                }
                return false;
            }
            self.waiting.remove(i);
            return true;
        }
        match packet {
            // The connection's own business, which the client has no part in.
            S::ChatAck(_)
            | S::ChatSessionUpdate(_)
            | S::ResourcePack(_)
            | S::CookieResponse(_)
            | S::ClientInformation(_) => true,
            S::PlayerLoaded(_) if self.phase != Phase::Game => {
                if !self.client_loaded {
                    self.loaded = packet.try_encode().ok();
                }
                false
            }
            _ => self.phase == Phase::Game || self.speaking,
        }
    }

    fn server_sent(&mut self, packet: i32, payload: &[u8]) {
        let owed = match packet {
            id::PING => {
                super::view::read::<horizon_protocol::packets::configuration::Ping>(payload)
                    .map(|p| Owed::Ping(p.id))
            }
            id::PLAYER_POSITION => super::view::read::<play::PlayerPosition>(payload)
                .map(|p| Owed::Teleport(p.teleport)),
            id::CHUNK_BATCH_FINISHED => Some(Owed::Batch),
            id::KEEP_ALIVE => {
                super::view::read::<horizon_protocol::packets::configuration::KeepAlive>(payload)
                    .map(|p| Owed::Alive(p.id))
            }
            _ => None,
        };
        if let Some(what) = owed {
            self.waiting.push(Waiting {
                what,
                game: None,
                client: None,
            });
        }
        if self.phase == Phase::Client {
            let tally = &mut self.tally;
            tally.answers(packet, payload);
            match packet {
                id::PLAYER_POSITION => {
                    tally.teleports += 1;
                    tally.last_teleport =
                        super::view::read::<play::PlayerPosition>(payload).map(|p| p.position);
                }
                id::BLOCK_CHANGED_ACK => tally.acks += 1,
                id::BLOCK_UPDATE | id::SECTION_BLOCKS_UPDATE => tally.blocks += 1,
                id::OPEN_SCREEN => tally.windows += 1,
                _ => {}
            }
        }
        match packet {
            id::RESPAWN => {
                self.loaded = None;
                self.client_loaded = false;
                self.digging = None;
            }
            // The connection leaves the play phase, and what was owed in it goes with it.
            id::START_CONFIGURATION | id::TRANSFER | id::LOGIN => {
                self.waiting.clear();
                self.loaded = None;
                self.release();
                self.answered.clear();
                if let Some(left) = &mut self.left {
                    left.moved = true;
                }
            }
            _ => {}
        }
    }

    /// The client's answer to something the server asked.
    fn client_answers(&mut self, what: Owed, body: &[u8]) -> bool {
        let Some(i) = self
            .waiting
            .iter()
            .position(|w| w.what == what && w.client.is_none())
        else {
            return false;
        };
        if self.phase != Phase::Client {
            // The game's to answer yet; should it not get to it, this is.
            self.waiting[i].client = Some(body.to_vec());
            return false;
        }
        self.send(body);
        let waiting = self.waiting.remove(i);
        if waiting.game.is_none() {
            self.answered.push(what);
        }
        true
    }

    fn client_sent(&mut self, packet: &S, body: &[u8]) {
        if let Some(what) = Owed::answered_by(packet) {
            if let (Owed::Teleport(teleport), S::AcceptTeleportation(p)) = (what, packet) {
                if self.offered == Some(teleport) {
                    self.change_hands();
                    return;
                }
                if self.client_answers(what, body) {
                    self.tally.line(Some(format!(
                        "client: accepts teleport {teleport} at {:.2?}",
                        [p.x, p.y, p.z]
                    )));
                    self.known.look = None;
                    self.moved(Some([p.x, p.y, p.z]), Some((p.yaw, p.pitch)), None);
                }
                return;
            }
            self.client_answers(what, body);
            return;
        }
        if let S::ClientInformation(p) = packet {
            self.played.settings = Some(p.clone());
            return;
        }
        if self.phase != Phase::Client {
            match packet {
                S::PlayerLoaded(_) => self.landing = Some(0),
                S::ClientTickEnd(_) => {
                    if let Some(ticks) = &mut self.landing {
                        *ticks += 1;
                        self.ready |= *ticks >= LANDS_WITHIN;
                    }
                }
                S::MovePlayerPos(play::MovePlayerPos { flags, .. })
                | S::MovePlayerPosRot(play::MovePlayerPosRot { flags, .. })
                | S::MovePlayerRot(play::MovePlayerRot { flags, .. })
                | S::MovePlayerStatus(play::MovePlayerStatus { flags }) => {
                    self.ready |= self.landing.is_some() && flags & 1 != 0;
                }
                S::PlayerInput(p) => self.held.input = p.flags,
                S::PlayerCommand(p) if matches!(p.action, 1 | 2) => {
                    self.held.sprinting = p.action == 1;
                }
                _ => {}
            }
            return;
        }
        let numbered = numbered(packet, self.known.sequence).map(|p| (p.encode(), p));
        let (packet, body) = match &numbered {
            Some((body, packet)) => (packet, body.as_slice()),
            None => (packet, body),
        };
        let looked = match packet {
            S::MovePlayerPosRot(p) => Some((p.yaw, p.pitch)),
            S::MovePlayerRot(p) => Some((p.yaw, p.pitch)),
            _ => None,
        };
        let again = looked.is_some() && looked == self.known.look;
        self.known.look = looked.or(self.known.look);
        if !self.client_plays(packet) {
            return;
        }
        self.tally.count(packet);
        self.tally.clicks(packet, &self.known);
        // A client that just joined says its look though it is what it was: no player does that in
        // the middle of a game.
        match packet {
            S::MovePlayerPosRot(p) if again => self.say(&S::MovePlayerPos(play::MovePlayerPos {
                x: p.x,
                y: p.y,
                z: p.z,
                flags: p.flags,
            })),
            S::MovePlayerRot(p) if again => {
                self.say(&S::MovePlayerStatus(play::MovePlayerStatus {
                    flags: p.flags,
                }));
            }
            _ => self.send(body),
        }
    }

    /// Whether the server gets `packet`, from the client that has the player.
    fn client_plays(&mut self, packet: &S) -> bool {
        match packet {
            // The game keeps the connection itself: its chat session, its brand and channels, its
            // resource packs and cookies.
            S::CookieResponse(_)
            | S::ResourcePack(_)
            | S::CustomPayload(_)
            | S::ChatSessionUpdate(_)
            | S::ChatAck(_)
            | S::ConfigurationAcknowledged(_)
            | S::DebugSubscriptionRequest(_) => return false,
            // What chat could complete to: the one packet of a client that has no model here.
            S::Unknown(COMMAND_SUGGESTION, _) => {}
            S::Unknown(id, _) => {
                log::warn!("takeover: packet {id} isn't known here: not sent");
                return false;
            }
            S::Chat(p) => {
                self.played.said.push(p.message.clone());
                return false;
            }
            S::ChatCommand(p) => {
                self.played.said.push(format!("/{}", p.command));
                return false;
            }
            S::ChatCommandSigned(p) => {
                self.played.said.push(format!("/{}", p.command));
                return false;
            }
            // Only what changes: a client says them once too.
            S::PlayerInput(p) => {
                return std::mem::replace(&mut self.known.input, p.flags) != p.flags;
            }
            S::PlayerCommand(p) if matches!(p.action, 1 | 2) => {
                let sprinting = p.action == 1;
                return std::mem::replace(&mut self.known.sprinting, sprinting) != sprinting;
            }
            S::SetCarriedItem(p) => return self.known.slot.replace(p.slot) != Some(p.slot),
            S::MovePlayerPos(p) => self.moved(Some([p.x, p.y, p.z]), None, Some(p.flags)),
            S::MovePlayerPosRot(p) => {
                self.moved(Some([p.x, p.y, p.z]), Some((p.yaw, p.pitch)), Some(p.flags));
            }
            S::MovePlayerRot(p) => self.moved(None, Some((p.yaw, p.pitch)), Some(p.flags)),
            S::MovePlayerStatus(p) => self.moved(None, None, Some(p.flags)),
            S::PlayerAction(p) => {
                self.predicted(p.sequence);
                match p.action {
                    0 => self.digging = Some(p.pos),
                    // Of a block it began before the player was its own.
                    2 | 3 => return self.digging.take().is_some(),
                    _ => {}
                }
            }
            S::UseItem(p) => self.predicted(p.sequence),
            S::UseItemOn(p) => self.predicted(p.sequence),
            S::Punch(_) => self.played.swung = true,
            S::PlayerAbilities(p) => self.played.flying = Some(p.flags & 2 != 0),
            S::ContainerClose(p) => self.played.closed = Some(p.container),
            S::MoveVehicle(p) => self.played.vehicle = Some((p.position, p.yaw, p.pitch)),
            S::ClientTickEnd(_) => self.played.velocity = std::mem::take(&mut self.step),
            S::PlayerLoaded(_) => {
                self.client_loaded = true;
                self.loaded = None;
            }
            _ => {}
        }
        true
    }

    fn predicted(&mut self, sequence: i32) {
        self.played.sequence = self.played.sequence.max(sequence);
    }

    fn moved(
        &mut self,
        position: Option<[f64; 3]>,
        rotation: Option<(f32, f32)>,
        ground: Option<u8>,
    ) {
        // The server takes no move before its teleport is answered.
        if self.owes(|what| matches!(what, Owed::Teleport(_))) {
            return;
        }
        if let Some(to) = position
            && let Some(from) = self.last.replace(to)
        {
            self.step = std::array::from_fn(|axis| self.step[axis] + to[axis] - from[axis]);
        }
        let played = &mut self.played;
        played.position = position.or(played.position);
        played.rotation = rotation.or(played.rotation);
        played.ground = ground.or(played.ground);
    }

    /// The client stands where the player does: it is its own.
    fn change_hands(&mut self) {
        self.phase = Phase::Client;
        self.offered = None;
        self.played = Played {
            settings: self.played.settings.take(),
            ..Played::default()
        };
        // What it answered while the game had yet to: the game's answers aren't sent from here on.
        for waiting in std::mem::take(&mut self.waiting) {
            match &waiting.client {
                Some(body) => {
                    self.send(body);
                    self.answered.push(waiting.what);
                }
                None => self.waiting.push(waiting),
            }
        }
        // The keys it already holds.
        if self.held.input != self.known.input {
            self.known.input = self.held.input;
            self.say(&S::PlayerInput(play::PlayerInput {
                flags: self.known.input,
            }));
        }
        if self.held.sprinting != self.known.sprinting {
            self.known.sprinting = self.held.sprinting;
            self.say(&S::PlayerCommand(play::PlayerCommand {
                id: self.player,
                action: if self.known.sprinting { 1 } else { 2 },
                data: 0,
            }));
        }
    }

    fn release(&mut self) {
        // The game's answers so far; it goes on with the rest.
        for waiting in std::mem::take(&mut self.waiting) {
            if let Some(body) = &waiting.game {
                self.send(body);
            }
        }
        if let Some(body) = self.loaded.take() {
            self.send(&body);
        }
        if self.phase == Phase::Client {
            log::info!("takeover: while played: {}", self.tally);
        }
        self.left = Some(Left {
            known: self.known,
            digging: self.digging.take(),
            played: std::mem::take(&mut self.played),
            moved: false,
        });
        self.phase = Phase::Game;
        self.visit = 0;
        self.offered = None;
        self.out = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_protocol::packets::{Empty, configuration as cfg};
    use std::sync::Arc;

    const VISIT: u64 = 7;
    const PLAYER: i32 = 42;

    #[derive(Clone, Default)]
    struct Wire(Arc<Mutex<Vec<S>>>);

    impl Wire {
        fn took(&self) -> Vec<String> {
            let sent = std::mem::take(&mut *self.0.lock().unwrap());
            sent.iter().map(|packet| format!("{packet:?}")).collect()
        }
    }

    impl Outlet for Wire {
        fn send(&self, body: &[u8]) -> bool {
            let mut r = horizon_protocol::buf::Reader::new(body);
            let id = r.varint().unwrap();
            self.0
                .lock()
                .unwrap()
                .push(S::decode(id, r.rest()).unwrap());
            true
        }
    }

    #[test]
    fn the_ping_is_that_of_who_plays() {
        let alive = |id| S::KeepAlive(cfg::KeepAlive { id });
        let asks = |id| play::Clientbound::KeepAlive(cfg::KeepAlive { id });
        let line = Line::playing();
        line.server(asks(5));
        line.game(alive(5));
        assert!(line.wire.took().is_empty());
        line.client(alive(5));
        assert_eq!(line.wire.took(), shown(&[alive(5)]));
        // Gone before it answered: the connection stays alive.
        line.server(asks(6));
        line.game(alive(6));
        line.hands.release(VISIT);
        assert_eq!(line.wire.took(), shown(&[alive(6)]));
    }

    /// The server's end, with what each side sent it in order.
    struct Line {
        hands: Hands,
        wire: Wire,
    }

    fn ping(id: i32) -> S {
        S::Pong(cfg::Ping { id })
    }

    fn accept(id: i32, x: f64) -> S {
        S::AcceptTeleportation(play::AcceptTeleportation {
            id,
            x,
            y: 64.0,
            z: 0.0,
            yaw: 0.0,
            pitch: 0.0,
        })
    }

    fn walk(x: f64) -> S {
        S::MovePlayerPos(play::MovePlayerPos {
            x,
            y: 64.0,
            z: 0.0,
            flags: 1,
        })
    }

    fn shown(packets: &[S]) -> Vec<String> {
        packets.iter().map(|packet| format!("{packet:?}")).collect()
    }

    impl Line {
        fn new() -> Self {
            let line = Self {
                hands: Hands::default(),
                wire: Wire::default(),
            };
            assert!(line.hands.begin(VISIT, PLAYER, Box::new(line.wire.clone())));
            line
        }

        fn playing() -> Self {
            let line = Self::new();
            line.client(S::PlayerLoaded(Empty));
            line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
            line.hand_over();
            line
        }

        fn hand_over(&self) {
            assert_eq!(self.hands.turn(VISIT), Turn::Ready);
            let mut teleport = 0;
            assert!(self.hands.offer(
                VISIT,
                Known {
                    slot: Some(0),
                    ..Known::default()
                },
                |id| teleport = id
            ));
            assert_eq!(self.hands.turn(VISIT), Turn::Handing);
            self.client(accept(teleport, 0.0));
            assert_eq!(self.hands.turn(VISIT), Turn::Playing);
        }

        fn server(&self, packet: play::Clientbound) {
            let body = packet.encode();
            let mut r = horizon_protocol::buf::Reader::new(&body);
            let id = r.varint().unwrap();
            self.hands.server_sent(VISIT, id, r.rest(), |_| true);
        }

        fn asks(&self, id: i32) {
            self.server(play::Clientbound::Ping(cfg::Ping { id }));
        }

        fn moves(&self, id: i32) {
            self.server(super::super::place(
                id,
                [9.0, 64.0, 0.0],
                [0.0; 3],
                (0.0, 0.0),
            ));
        }

        fn client(&self, packet: S) {
            self.hands.client_sent(VISIT, &packet, &packet.encode());
        }

        fn game(&self, packet: S) {
            if self.hands.game_sends(&packet).is_some() {
                self.wire.send(&packet.encode());
            }
        }
    }

    #[test]
    fn chat_is_completed_by_the_server() {
        // ServerboundCommandSuggestionPacket: its number, and what's typed so far.
        let mut asked = horizon_protocol::buf::Writer::new();
        asked.varint(3);
        asked.string("/msg No");
        let completes = S::Unknown(COMMAND_SUGGESTION, asked.data);
        let line = Line::new();
        line.client(completes.clone());
        assert!(line.wire.took().is_empty());
        let line = Line::playing();
        line.wire.took();
        line.client(completes.clone());
        assert_eq!(line.wire.took(), shown(&[completes]));
        // Any other that isn't known stays here.
        line.client(S::Unknown(250, vec![1]));
        assert!(line.wire.took().is_empty());
    }

    #[test]
    fn a_look_the_server_has_is_not_said_again() {
        let line = Line::new();
        line.client(S::PlayerLoaded(Empty));
        line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
        let mut teleport = 0;
        let known = Known {
            look: Some((90.0, 10.0)),
            ..Known::default()
        };
        assert!(line.hands.offer(VISIT, known, |id| teleport = id));
        line.client(accept(teleport, 0.0));
        line.wire.took();
        let at = |yaw| {
            S::MovePlayerPosRot(play::MovePlayerPosRot {
                x: 1.0,
                y: 2.0,
                z: 3.0,
                yaw,
                pitch: 10.0,
                flags: 1,
            })
        };
        let only_position = S::MovePlayerPos(play::MovePlayerPos {
            x: 1.0,
            y: 2.0,
            z: 3.0,
            flags: 1,
        });
        line.client(at(90.0));
        line.client(at(91.0));
        assert_eq!(line.wire.took(), shown(&[only_position, at(91.0)]));
        // The server's own teleport: it is told the look again, as every client does.
        line.moves(7);
        line.client(accept(7, 0.0));
        line.wire.took();
        line.client(at(91.0));
        assert_eq!(line.wire.took(), shown(&[at(91.0)]));
    }

    #[test]
    fn every_question_gets_one_answer_whoever_has_the_player() {
        let line = Line::new();
        line.client(S::PlayerLoaded(Empty));
        line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
        // The game's while the client loads, whichever is first.
        line.asks(1);
        line.client(ping(1));
        assert!(line.wire.took().is_empty());
        line.game(ping(1));
        line.asks(2);
        line.game(ping(2));
        line.client(ping(2));
        assert_eq!(line.wire.took(), shown(&[ping(1), ping(2)]));
        // Answered by the client only, before the change of hands: it goes with it.
        line.asks(3);
        line.asks(4);
        line.client(ping(3));
        line.hand_over();
        assert_eq!(line.wire.took(), shown(&[ping(3)]));
        line.client(ping(4));
        line.game(ping(3));
        line.game(ping(4));
        assert_eq!(line.wire.took(), shown(&[ping(4)]));
        // Left with one answered by each side and one by neither.
        for id in 5..=7 {
            line.asks(id);
        }
        line.client(ping(5));
        line.game(ping(5));
        line.game(ping(6));
        assert_eq!(line.wire.took(), shown(&[ping(5)]));
        line.hands.release(VISIT);
        assert_eq!(line.wire.took(), shown(&[ping(6)]));
        line.game(ping(7));
        line.game(ping(8));
        assert_eq!(line.wire.took(), shown(&[ping(7), ping(8)]));
    }

    #[test]
    fn an_answer_the_game_gives_after_the_visit_is_not_given_twice() {
        let line = Line::playing();
        line.asks(1);
        line.server(play::Clientbound::ChunkBatchFinished(
            play::ChunkBatchFinished { size: 1 },
        ));
        line.client(ping(1));
        let batch = || {
            S::ChunkBatchReceived(play::ChunkBatchReceived {
                chunks_per_tick: 9.0,
            })
        };
        line.client(batch());
        line.hands.release(VISIT);
        line.hands.left().unwrap();
        line.wire.took();
        line.game(ping(1));
        line.game(batch());
        assert!(line.wire.took().is_empty());
        assert!(!line.hands.engaged.load(Ordering::Acquire));
        // The same id, asked again later.
        line.game(ping(1));
        assert_eq!(line.wire.took(), shown(&[ping(1)]));
    }

    #[test]
    fn only_one_side_plays() {
        let line = Line::new();
        line.client(walk(1.0));
        line.game(walk(0.0));
        assert_eq!(line.wire.took(), shown(&[walk(0.0)]));
        line.client(S::PlayerLoaded(Empty));
        line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
        line.hand_over();
        line.game(walk(0.0));
        line.game(S::ClientTickEnd(Empty));
        assert!(!line.hands.game_plays());
        line.client(walk(0.2));
        assert_eq!(line.wire.took(), shown(&[walk(0.2)]));
        line.hands.release(VISIT);
        line.client(walk(0.4));
        line.game(walk(0.3));
        assert_eq!(line.wire.took(), shown(&[walk(0.3)]));
        assert_eq!(line.hands.turn(VISIT), Turn::Over);
    }

    #[test]
    fn a_teleport_the_game_has_not_seen_puts_the_offer_off() {
        let line = Line::new();
        line.client(S::PlayerLoaded(Empty));
        line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
        line.moves(1);
        assert!(!line.hands.offer(VISIT, Known::default(), |_| panic!()));
        assert!(line.hands.teleported(1));
        line.game(accept(1, 9.0));
        line.hand_over();
    }

    #[test]
    fn a_teleport_the_client_is_past_does_not_move_the_player_back() {
        let line = Line::playing();
        line.moves(5);
        // Not taken by the server before the answer.
        line.client(walk(0.2));
        assert_eq!(line.hands.played(VISIT).unwrap().0.position, None);
        line.client(accept(5, 9.0));
        line.client(walk(9.2));
        line.hands.release(VISIT);
        assert_eq!(
            line.hands.left().unwrap().played.position,
            Some([9.2, 64.0, 0.0])
        );
        assert!(!line.hands.teleported(5));
        assert!(line.hands.teleported(6));
    }

    #[test]
    fn a_teleport_the_client_left_unanswered_is_the_games() {
        let line = Line::playing();
        line.client(walk(0.2));
        line.moves(5);
        assert!(line.hands.teleported(5));
        line.game(accept(5, 9.0));
        line.wire.took();
        line.hands.release(VISIT);
        assert_eq!(line.wire.took(), shown(&[accept(5, 9.0)]));
        // Not where the client was before it.
        assert_eq!(line.hands.left().unwrap().played.position, None);
    }

    /// The server moves the player as the client goes, and the game hears of it first.
    #[test]
    fn a_teleport_as_the_client_leaves_is_where_the_player_is() {
        let line = Line::playing();
        line.client(walk(0.2));
        line.moves(5);
        line.server(play::Clientbound::Ping(cfg::Ping { id: 3 }));
        line.wire.took();
        line.hands.release(VISIT);
        line.game(ping(3));
        assert!(line.hands.teleported(5));
        line.game(accept(5, 9.0));
        assert_eq!(line.wire.took(), shown(&[ping(3), accept(5, 9.0)]));
        let left = line.hands.left().unwrap();
        assert_eq!(left.played.position, None);
        assert_eq!(left.known.look, None);
        assert!(line.hands.teleported(6));
    }

    #[test]
    fn held_keys_change_hands_once() {
        let line = Line::new();
        let input = |flags| S::PlayerInput(play::PlayerInput { flags });
        let sprint = |action| {
            S::PlayerCommand(play::PlayerCommand {
                id: PLAYER,
                action,
                data: 0,
            })
        };
        line.client(S::PlayerLoaded(Empty));
        line.client(S::MovePlayerStatus(play::MovePlayerStatus { flags: 1 }));
        line.client(input(65));
        line.client(sprint(1));
        assert!(line.wire.took().is_empty());
        line.hand_over();
        assert_eq!(line.wire.took(), shown(&[input(65), sprint(1)]));
        line.client(sprint(1));
        line.client(S::SetCarriedItem(play::SetCarriedItem { slot: 0 }));
        assert!(line.wire.took().is_empty());
        line.client(S::SetCarriedItem(play::SetCarriedItem { slot: 3 }));
        line.wire.took();
        line.hands.release(VISIT);
        let known = line.hands.left().unwrap().known;
        assert_eq!((known.input, known.sprinting), (65, true));
        assert_eq!(known.slot, Some(3));
    }

    #[test]
    fn a_slot_the_server_chooses_is_sent_once_and_only_if_new() {
        let line = Line::playing();
        let chosen = |slot| play::Clientbound::SetHeldSlot(play::SetHeldSlot { slot });
        let slot = |slot| S::SetCarriedItem(play::SetCarriedItem { slot });
        line.server(chosen(0));
        line.client(slot(0));
        assert_eq!(line.wire.took(), shown(&[]));
        line.server(chosen(4));
        line.client(slot(4));
        line.client(slot(4));
        assert_eq!(line.wire.took(), shown(&[slot(4)]));
    }

    #[test]
    fn what_went_through_is_counted_while_it_plays() {
        let line = Line::playing();
        line.client(walk(5.0));
        line.client(S::UseItem(play::UseItem {
            hand: 0,
            sequence: 1,
            yaw: 0.0,
            pitch: 0.0,
        }));
        line.server(play::Clientbound::BlockChangedAck(play::BlockChangedAck {
            sequence: 1,
        }));
        let said = line.hands.lock().tally.to_string();
        assert!(said.starts_with("sent 1 moves, 0 digs, 1 uses"), "{said}");
        assert!(said.contains("(0 packets dropped)"), "{said}");
        assert!(
            said.contains("with 1 acks, 0 block changes, 0 windows, 0 teleports"),
            "{said}"
        );
        assert!(said.contains("last move Some([5.0, 64.0, 0.0])"), "{said}");
    }

    /// A bot that clicked 1945 times is clicked on with from 1946, and its player hears of its own.
    #[test]
    fn a_players_clicks_go_on_from_the_bots() {
        let line = Line::playing();
        line.hands.lock().known.sequence = 1945;
        line.wire.took();
        let dig = |action, sequence| {
            S::PlayerAction(play::PlayerAction {
                action,
                pos: [1, 2, 3],
                direction: 1,
                sequence,
            })
        };
        line.client(dig(0, 1));
        line.client(dig(1, 0));
        line.client(dig(2, 2));
        assert_eq!(
            line.wire.took(),
            shown(&[dig(0, 1946), dig(1, 0), dig(2, 1947)])
        );
        assert_eq!(line.hands.played(VISIT).unwrap().0.sequence, 1947);

        let hears = |sequence| {
            let mut heard = None;
            assert!(line.hands.server_sent(
                VISIT,
                id::BLOCK_CHANGED_ACK,
                &acked(sequence),
                |payload| {
                    heard = super::super::view::read::<play::BlockChangedAck>(payload)
                        .map(|p| p.sequence);
                    true
                }
            ));
            heard
        };
        assert_eq!(hears(1945), None);
        assert_eq!(hears(1947), Some(2));
    }

    #[test]
    fn a_click_and_its_answer_are_each_a_line_and_other_blocks_none() {
        let line = Line::playing();
        let lines = || line.hands.lock().tally.lines;
        let before = lines();
        line.client(S::UseItemOn(play::UseItemOn {
            hand: 0,
            pos: [1, 2, 3],
            face: 1,
            cursor: [0.5; 3],
            inside: false,
            world_border: false,
            sequence: 1,
        }));
        let block = |pos| play::Clientbound::BlockUpdate(play::BlockUpdate { pos, state: 0 });
        line.server(block([1, 3, 3]));
        line.server(block([1, 5, 3]));
        assert_eq!(lines() - before, 2);
        for _ in 0..2 * LINES {
            line.server(block([1, 3, 3]));
        }
        assert_eq!(lines(), LINES);
    }

    #[test]
    fn the_game_speaks_for_the_client() {
        let line = Line::playing();
        let command = || {
            S::ChatCommand(play::ChatCommand {
                command: "home".into(),
            })
        };
        line.client(command());
        line.game(command());
        assert!(line.wire.took().is_empty());
        assert_eq!(line.hands.played(VISIT).unwrap().0.said, ["/home"]);
        line.hands.speaking(|| line.game(command()));
        assert_eq!(line.wire.took(), shown(&[command()]));
        line.game(command());
        assert!(line.wire.took().is_empty());
    }

    #[test]
    fn the_client_does_not_answer_for_the_connection() {
        let line = Line::playing();
        // One the host sent to keep the client itself.
        line.client(S::KeepAlive(cfg::KeepAlive { id: 1 }));
        line.client(S::ChatAck(play::ChatAck { offset: 1 }));
        line.client(S::ConfigurationAcknowledged(Empty));
        assert!(line.wire.took().is_empty());
        line.game(S::ChatAck(play::ChatAck { offset: 1 }));
        assert_eq!(line.wire.took().len(), 1);
    }

    #[test]
    fn a_client_is_ready_once_it_stands() {
        let step = |flags| S::MovePlayerStatus(play::MovePlayerStatus { flags });
        let line = Line::new();
        line.client(step(1));
        line.client(S::PlayerLoaded(Empty));
        line.client(step(0));
        line.client(S::ClientTickEnd(Empty));
        assert_eq!(line.hands.turn(VISIT), Turn::Loading);
        line.client(step(1));
        assert_eq!(line.hands.turn(VISIT), Turn::Ready);
        // In water it never does.
        let line = Line::new();
        line.client(S::PlayerLoaded(Empty));
        for _ in 0..LANDS_WITHIN {
            assert_eq!(line.hands.turn(VISIT), Turn::Loading);
            line.client(S::ClientTickEnd(Empty));
        }
        assert_eq!(line.hands.turn(VISIT), Turn::Ready);
        assert!(line.wire.took().is_empty());
    }

    #[test]
    fn a_dig_goes_on_only_where_it_began() {
        let line = Line::playing();
        let dig = |action| {
            S::PlayerAction(play::PlayerAction {
                action,
                pos: [1, 2, 3],
                direction: 1,
                sequence: 1,
            })
        };
        line.client(dig(2));
        assert!(line.wire.took().is_empty());
        line.client(dig(0));
        assert_eq!(line.wire.took().len(), 1);
        line.hands.release(VISIT);
        assert_eq!(line.hands.left().unwrap().digging, Some([1, 2, 3]));
    }

    #[test]
    fn a_change_of_server_ends_the_visit() {
        let line = Line::playing();
        line.asks(1);
        line.client(ping(1));
        line.wire.took();
        line.server(play::Clientbound::StartConfiguration(Empty));
        line.client(walk(1.0));
        assert!(line.wire.took().is_empty());
        assert_eq!(line.hands.turn(VISIT), Turn::Over);
        assert!(line.hands.left().unwrap().moved);
        // Another visit can begin.
        assert!(
            line.hands
                .begin(VISIT + 1, PLAYER, Box::new(line.wire.clone()))
        );
    }

    #[test]
    fn the_last_tick_says_how_fast_it_went() {
        let line = Line::playing();
        for x in [0.0, 0.2, 0.4] {
            line.client(walk(x));
            line.client(S::ClientTickEnd(Empty));
        }
        let velocity = line.hands.played(VISIT).unwrap().0.velocity;
        assert!((velocity[0] - 0.2).abs() < 1e-9);
        line.client(S::ClientTickEnd(Empty));
        assert_eq!(line.hands.played(VISIT).unwrap().0.velocity, [0.0; 3]);
    }
}
