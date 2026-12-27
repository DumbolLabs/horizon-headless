//! Watching a player this process runs: a Minecraft client joins the takeover port and sees what
//! that player sees, from its eyes or flying free. On the control port it takes the player over
//! instead, on the same connection to the server, and gives it back when it leaves ([`Hands`]).
//!
//! A viewer only reads the player's connection. The network thread copies each packet to
//! the viewers ([`crate::net::PacketTap`]); the game gives each one the world as it stood when the
//! copying began ([`Joining`]) and, each tick, where the player's body is. A viewer holds nothing
//! it could send to the server with.
//!
//! Off unless [`open`] or [`listen`] is called.
mod access;
mod hands;
mod mirror;
mod playing;
mod server;
mod view;

pub use access::seat_given;
pub use access::{PASS_FOR, Place};
pub use hands::{Hands, Known, Left, Outlet, Played, Turn};
pub use mirror::SessionMirror;
pub use playing::place;
pub use server::{Port, listen, listen_from_env, open};

use horizon_protocol::connection::Closer;
use horizon_protocol::packets::configuration::{ClientInformation, ResourcePackPush, ServerLink};
use horizon_protocol::packets::play::{self, Clientbound};
use horizon_protocol::registry::Dynamic;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Sender, SyncSender};
use std::sync::{Arc, Mutex, Weak};

/// The most a viewer may have waiting to be sent: more, and its connection is too slow to keep.
/// The first view of a world is a few megabytes at most.
const QUEUE_LIMIT: usize = 64 << 20;

static ENABLED: AtomicBool = AtomicBool::new(false);

/// Whether viewers can join: the games then keep what a snapshot needs ([`SessionMirror`]).
pub fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

/// What a viewer's writing thread is told.
pub(crate) enum ToViewer {
    /// A packet the server sent the player, as it came.
    Received(i32, Arc<[u8]>),
    /// The world as it stood when the copying began.
    Joined(Box<Joining>),
    /// The player's body, made by the game: the server never sends a player its own.
    Body(Body),
    /// What the player has on its screen.
    Screen(Arc<Screen>),
    /// Packets from the game to the client that takes the player over.
    Told(Vec<Vec<u8>>),
    /// What the viewer's client did.
    Client(view::Did),
    /// The player goes to another server.
    Moved,
    /// The client has a new pass, and asks to use it on the connection it's on.
    Go,
    /// The end, and why.
    End(String),
}

/// What the game gives a viewer to start with.
pub struct Joining {
    /// The player's own join, at the level it is in now.
    pub login: play::Login,
    /// The packets that build the world after it, in order.
    pub packets: Vec<Vec<u8>>,
    /// The entity id of the player watched.
    pub player: i32,
    pub player_uuid: u128,
    pub position: [f64; 3],
    pub rotation: (f32, f32),
    pub view_distance: i32,
}

/// The watched player's body.
pub struct Body {
    /// Made anew (a respawn, another level): the view goes back onto it.
    pub fresh: bool,
    pub packets: Vec<Vec<u8>>,
    pub position: [f64; 3],
    pub rotation: (f32, f32),
}

/// What the player has on its own screen, for who looks through its eyes: each part as the packet
/// that puts it there. They go out in this order.
pub type Screen = std::collections::BTreeMap<Part, Vec<u8>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Part {
    Health,
    Experience,
    Held,
    /// A slot of the player's own inventory.
    Slot(i16),
    /// The window the server opened.
    Menu,
    Data(i16),
    Offers,
    /// A slot of that window's.
    MenuSlot(i16),
    /// On the mouse pointer.
    Carried,
    Dialog,
    /// What only the client knows of ([`own_screen`]).
    Own,
}

impl Part {
    /// Whether it is gone when another window opens or this one closes.
    pub fn of_menu(self) -> bool {
        use Part::{Carried, Data, Menu, MenuSlot, Offers};
        matches!(self, Menu | Data(_) | Offers | MenuSlot(_) | Carried)
    }
}

/// The screens no server knows of. The Donut Bots mod reads it; any other client ignores it.
pub enum OwnScreen<'a> {
    /// The view isn't the player's.
    Outside,
    None,
    Inventory,
    /// With this typed in it.
    Chat(&'a str),
}

pub fn own_screen(screen: &OwnScreen) -> Clientbound {
    let mut w = horizon_protocol::buf::Writer::new();
    w.varint(match screen {
        OwnScreen::Outside => 0,
        OwnScreen::None => 1,
        OwnScreen::Inventory => 2,
        OwnScreen::Chat(_) => 3,
    });
    if let OwnScreen::Chat(typed) = screen {
        w.string(typed);
    }
    Clientbound::CustomPayload(horizon_protocol::packets::custom_payload::CustomPayload {
        channel: "donut-bots:screen".into(),
        data: w.data,
    })
}

/// The way to one viewer, for the network thread and the game. It never waits: a viewer too slow
/// to keep up is dropped instead.
#[derive(Clone)]
pub struct Feed {
    /// Each message with its bytes.
    tx: Sender<(usize, ToViewer)>,
    /// Bytes handed over and not sent yet.
    queued: Arc<AtomicUsize>,
    closed: Arc<AtomicBool>,
    closer: Arc<Closer>,
}

impl Feed {
    /// Whether the viewer is still there.
    pub fn open(&self) -> bool {
        !self.closed.load(Ordering::Acquire)
    }

    pub fn joined(&self, joining: Joining) -> bool {
        let bytes = size(&joining.packets);
        self.send(ToViewer::Joined(Box::new(joining)), bytes)
    }

    pub fn body(&self, body: Body) -> bool {
        let bytes = size(&body.packets);
        self.send(ToViewer::Body(body), bytes)
    }

    pub fn screen(&self, screen: Arc<Screen>) -> bool {
        let bytes = screen.values().map(Vec::len).sum();
        self.send(ToViewer::Screen(screen), bytes)
    }

    pub fn end(&self, why: impl Into<String>) {
        self.say(ToViewer::End(why.into()));
    }

    /// The player is, or is about to be, in another world than the one asked for: to be asked for
    /// again.
    pub fn moved(&self) {
        self.say(ToViewer::Moved);
    }

    /// Something that takes no room.
    fn say(&self, message: ToViewer) {
        let _ = self.tx.send((0, message));
    }

    /// Nothing more comes this way, though the connection stays.
    fn retire(&self) {
        self.closed.store(true, Ordering::Release);
    }

    fn send(&self, message: ToViewer, bytes: usize) -> bool {
        if !self.open() {
            return false;
        }
        if self.queued.fetch_add(bytes, Ordering::AcqRel) + bytes > QUEUE_LIMIT {
            log::info!("takeover: a viewer is too slow to keep up: dropped");
            self.close();
            return false;
        }
        self.tx.send((bytes, message)).is_ok()
    }

    /// Ends the viewer's connection now, whatever its threads wait on.
    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.closer.close();
    }

    /// Packets for a client that takes the player over, as they are.
    pub fn tell(&self, packets: Vec<Vec<u8>>) -> bool {
        let bytes = size(&packets);
        self.send(ToViewer::Told(packets), bytes)
    }

    /// The viewer's copy of the connection's packets.
    pub fn tap(&self) -> Box<dyn crate::net::PacketTap> {
        Box::new(Tap(self.clone()))
    }
}

fn size(packets: &[Vec<u8>]) -> usize {
    packets.iter().map(Vec::len).sum()
}

/// The connection's packets, to the client that takes the player over.
struct Handover {
    feed: Feed,
    visitor: Visitor,
}

impl crate::net::PacketTap for Handover {
    fn received(&mut self, id: i32, payload: &[u8]) -> bool {
        self.visitor
            .hands
            .server_sent(self.visitor.visit, id, payload, |payload| {
                self.feed
                    .send(ToViewer::Received(id, payload.into()), payload.len())
            })
    }
}

impl Drop for Handover {
    fn drop(&mut self) {
        self.visitor.release();
        self.feed.end(LOST);
    }
}

/// One client's hold on the player.
#[derive(Clone)]
pub struct Visitor {
    hands: Arc<Hands>,
    visit: u64,
}

impl Visitor {
    pub fn new(hands: Arc<Hands>, visit: u64) -> Self {
        Self { hands, visit }
    }

    /// The copy of the connection's packets for the visitor behind `feed`.
    pub fn tap(&self, feed: &Feed) -> Box<dyn crate::net::PacketTap> {
        Box::new(Handover {
            feed: feed.clone(),
            visitor: self.clone(),
        })
    }

    pub(crate) fn sent(&self, packet: &play::Serverbound, body: &[u8]) -> Turn {
        self.hands.client_sent(self.visit, packet, body)
    }

    /// Whether the player is no longer this client's.
    pub(crate) fn over(&self) -> bool {
        self.hands.turn(self.visit) == Turn::Over
    }

    /// Ends the visit: the player is the game's.
    pub fn release(&self) {
        self.hands.release(self.visit);
    }
}

struct Tap(Feed);

impl crate::net::PacketTap for Tap {
    fn received(&mut self, id: i32, payload: &[u8]) -> bool {
        self.0
            .send(ToViewer::Received(id, payload.into()), payload.len())
    }
}

impl Drop for Tap {
    /// The connection copied is over.
    fn drop(&mut self) {
        self.0.end(LOST);
    }
}

/// What a viewer asks of the game it wants to watch.
pub enum Request {
    /// The registries its client needs before it can be in any world.
    Registries(SyncSender<Result<Registries, Away>>),
    /// Whether a client could come to `port`: why not, if it couldn't.
    Refusal {
        port: Port,
        answer: SyncSender<Option<Away>>,
    },
    /// To start watching `world`, with the registries it was given for it.
    Watch { feed: Feed, world: u64 },
    /// To take the player over.
    Play {
        feed: Feed,
        world: u64,
        /// The client's claim to the player from one server to the next.
        claim: Weak<Claim>,
        name: String,
        /// The options its client has the server know.
        settings: ClientInformation,
        /// Dropped if it can't be: `feed` hears why.
        answer: SyncSender<Visitor>,
    },
}

/// Held as long as a client that plays the player is there: while the player changes servers it
/// stays that client's, though there is nothing to play.
pub struct Claim;

/// Why the player can't be had.
pub struct Away {
    pub why: String,
    /// It may be soon: it is joining a server, or someone who plays it may be leaving.
    pub coming: bool,
}

/// A client's options with a view distance a server takes.
pub fn within_reason(settings: ClientInformation) -> ClientInformation {
    ClientInformation {
        view_distance: settings.view_distance.clamp(2, 32),
        ..settings
    }
}

/// Why it ends when the bot's connection does, without a word of the server's.
pub(crate) const LOST: &str = "The bot lost its connection";

/// What a server says once, before the player is in a world, and a client keeps from one world to
/// the next.
#[derive(Clone, Debug, Default)]
pub struct Setup {
    pub brand: String,
    pub links: Vec<ServerLink>,
    /// The resource packs the player has now.
    pub packs: Vec<ResourcePackPush>,
}

impl Setup {
    pub fn push(&mut self, pack: ResourcePackPush) {
        self.packs.retain(|held| held.id != pack.id);
        self.packs.push(pack);
    }

    /// One pack gone, or all.
    pub fn pop(&mut self, id: Option<u128>) {
        self.packs.retain(|held| id.is_some_and(|id| held.id != id));
    }
}

pub struct Registries {
    /// `SessionMirror::world`: the join they are for.
    pub world: u64,
    pub registries: Arc<Dynamic>,
    pub features: Vec<String>,
    pub setup: Setup,
    /// The player's own.
    pub profile: horizon_protocol::packets::login::GameProfile,
}

/// What a bot's job is told while `name` plays the bot: it sees a disconnect,
/// though the bot is still on its server. Jobs know it by its first two words.
pub fn visit_reason(name: &str) -> String {
    format!("Played by {name}")
}

static WAITING: AtomicUsize = AtomicUsize::new(0);
static REQUESTS: Mutex<Option<HashMap<usize, Vec<Request>>>> = Mutex::new(None);

pub(crate) fn ask(seat: usize, request: Request) {
    let mut requests = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    requests
        .get_or_insert_with(HashMap::new)
        .entry(seat)
        .or_default()
        .push(request);
    WAITING.fetch_add(1, Ordering::Release);
}

/// What viewers ask of the game in `seat`, for its thread to answer.
pub fn requests(seat: usize) -> Vec<Request> {
    if WAITING.load(Ordering::Acquire) == 0 {
        return Vec::new();
    }
    let mut requests = REQUESTS.lock().unwrap_or_else(|e| e.into_inner());
    let taken = requests
        .as_mut()
        .and_then(|r| r.remove(&seat))
        .unwrap_or_default();
    WAITING.fetch_sub(taken.len(), Ordering::Release);
    taken
}

/// `packet` as it goes on the wire, or nothing when it can't be written.
pub fn encoded(packet: &Clientbound) -> Option<Vec<u8>> {
    match packet.try_encode() {
        Ok(body) => Some(body),
        Err(error) => {
            log::warn!("takeover: a packet left out of a view: {error}");
            None
        }
    }
}
