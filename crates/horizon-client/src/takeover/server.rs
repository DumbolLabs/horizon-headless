//! The takeover port: a client's join, then the two threads that serve it.
use super::access::{self, Place, Stranger};
use super::view::{Did, Over, View};
use super::{
    Claim, ENABLED, Feed, Joining, Registries, Request, ToViewer, Turn, Visitor, ask, playing,
};
use crate::lan::{OnlineMode, data::CORE_PACK};
use crate::server_packs::action;
use horizon_core::nbt::Tag;
use horizon_protocol::connection::{ConnReader, ConnWriter, Connection};
use horizon_protocol::packets::{Empty, configuration as cfg, handshake, login, play};
use horizon_protocol::{
    PROTOCOL_VERSION,
    buf::{Codec, Writer},
    crypto,
};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a client may take over each step of its join, and be silent after it.
const READ_TIMEOUT: Duration = Duration::from_secs(30);
/// How long a client at the door may take to say who it is.
const KNOWN_WITHIN: Duration = Duration::from_secs(10);
/// How long a write may wait on a client that doesn't read.
const WRITE_TIMEOUT: Duration = Duration::from_secs(15);
const KEEP_ALIVE_EVERY: Duration = Duration::from_secs(10);
/// How long the game has to answer: it looks once a tick.
const GAME_WITHIN: Duration = Duration::from_secs(5);
/// How often the game is asked for a world the player isn't in yet.
const ASK_EVERY: Duration = Duration::from_millis(50);
/// How long a client waits for a player that is joining its server.
const JOINING_WITHIN: Duration = Duration::from_secs(15);
/// How long one that has seen it leave for the next waits for it there: the player stays its own.
const MOVED_WITHIN: Duration = Duration::from_secs(30);
/// How long the world may take to come: the copying starts with the server's next packet.
const WORLD_WITHIN: Duration = Duration::from_secs(20);
const COMPRESSION: i32 = 256;
/// What a client in a world says to use the new pass its account has, on the connection it's on.
const GO: &str = "donut-bots:go";
/// Who the client is from here on, a `GameProfile`, as it knows from its login otherwise; and
/// whether it stays in the world it's in, which it then says it does ([`STAYS`]).
const YOU: &str = "donut-bots:you";
/// What a client says that knows it stays: nothing of before comes after it.
const STAYS: &str = "donut-bots:stays";
/// `ServerboundPlayerInputPacket`: sneak.
const SHIFT: u8 = 32;
/// The first viewer's entity id: servers count theirs up from 0.
const FIRST_VIEWER: i32 = 2_000_000_000;

static VIEWERS: AtomicI32 = AtomicI32::new(0);

/// How long a client that has the player may be silent: it says something every tick.
const SILENT_AFTER: Duration = Duration::from_secs(5);
/// How long a client has to load the server's resource packs, its prompt answered.
const PACKS_WITHIN: Duration = Duration::from_secs(60);

/// What joining a port does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    Watch,
    Control,
}

/// How a client comes in.
#[derive(Clone)]
enum Way {
    /// Whoever can reach the port, to one seat.
    Open(Place, Port),
    /// An account with a pass, to the player the pass is for.
    Door(Arc<OnlineMode>, Arc<AtomicUsize>),
}

/// Lets the accounts [`Place::admit`] names in on `address`, each to the player it was admitted to.
pub fn open(address: SocketAddr) -> std::io::Result<SocketAddr> {
    let online = OnlineMode::generate(false).map_err(std::io::Error::other)?;
    let way = Way::Door(Arc::new(online), Arc::default());
    let address = accept(address, way)?;
    log::info!("takeover: open to who is let in on {address}");
    Ok(address)
}

/// Lets clients on this machine watch or play the player in `seat`, on `address`, to try things out.
/// Nobody's account is checked, so an address other machines could reach is refused.
pub fn listen(address: SocketAddr, seat: usize, port: Port) -> std::io::Result<SocketAddr> {
    if !address.ip().is_loopback() {
        return Err(std::io::Error::other(
            "this port checks no account: only a loopback address will do",
        ));
    }
    let address = accept(address, Way::Open(Place::any(seat), port))?;
    log::info!("takeover: {port:?} seat {seat} on {address}");
    Ok(address)
}

/// [`listen`], as the environment says. `HORIZON_TAKEOVER=127.0.0.1:25580`: a client that joins
/// there watches the player in seat `HORIZON_TAKEOVER_SEAT` (0).
/// `HORIZON_TAKEOVER_CONTROL=127.0.0.1:25590`: one that joins there plays it.
/// `HORIZON_TAKEOVER_SEATS=3`: that seat and the two after it, each on the next port.
pub fn listen_from_env() {
    let number = |key: &str| std::env::var(key).ok().and_then(|v| v.parse::<u16>().ok());
    let first = number("HORIZON_TAKEOVER_SEAT").unwrap_or(0);
    let seats = number("HORIZON_TAKEOVER_SEATS").unwrap_or(1);
    for (key, port) in [
        ("HORIZON_TAKEOVER", Port::Watch),
        ("HORIZON_TAKEOVER_CONTROL", Port::Control),
    ] {
        let Ok(address) = std::env::var(key) else {
            continue;
        };
        for seat in 0..seats {
            let listening = address.parse().map_err(std::io::Error::other).and_then(
                |mut address: SocketAddr| {
                    address.set_port(address.port().saturating_add(seat));
                    listen(address, usize::from(first + seat), port)
                },
            );
            if let Err(error) = listening {
                log::error!("takeover: not listening on {address}: {error}");
            }
        }
    }
}

fn accept(address: SocketAddr, way: Way) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind(address)?;
    let address = listener.local_addr()?;
    ENABLED.store(true, Ordering::Relaxed);
    std::thread::Builder::new()
        .name("takeover".into())
        .spawn(move || {
            for stream in listener.incoming() {
                match stream {
                    Ok(stream) => {
                        let stranger = match &way {
                            Way::Open(..) => None,
                            Way::Door(_, door) => match Stranger::at(door) {
                                None => continue,
                                stranger => stranger,
                            },
                        };
                        let way = way.clone();
                        let served = std::thread::Builder::new()
                            .name("takeover viewer".into())
                            .spawn(move || serve(stream, &way, stranger));
                        if let Err(error) = served {
                            log::warn!("takeover: no thread for a viewer: {error}");
                        }
                    }
                    Err(error) => {
                        log::warn!("takeover: {error}");
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        })?;
    Ok(address)
}

fn serve(stream: TcpStream, way: &Way, stranger: Option<Stranger>) {
    let from = stream.peer_addr().map(|a| a.to_string());
    if let Err(why) = join(stream, way, stranger) {
        let from = from.unwrap_or_default();
        log::info!("takeover: a viewer from {from} didn't join: {why}");
    }
}

fn text(error: horizon_protocol::Error) -> String {
    error.to_string()
}

/// What a client that is to log in says it is: None for one that only asks after the server.
fn hello(c: &mut Connection) -> Result<Option<login::ServerHello>, String> {
    let (id, payload) = c.recv().map_err(text)?;
    let handshake::Serverbound::Intention(intention) =
        handshake::Serverbound::decode(id, &payload).map_err(text)?
    else {
        return Err("no handshake".into());
    };
    if intention.intent != handshake::LOGIN {
        // A server list's ping: there is nothing to say.
        return Ok(None);
    }
    if intention.protocol != PROTOCOL_VERSION {
        return refuse(
            c,
            &format!("This needs Minecraft {}", horizon_protocol::GAME_VERSION),
        );
    }
    let (id, payload) = c.recv().map_err(text)?;
    let login::Serverbound::Hello(hello) =
        login::Serverbound::decode(id, &payload).map_err(text)?
    else {
        return Err("no login".into());
    };
    Ok(Some(hello))
}

/// Tells a client that is logging in why it can't.
fn refuse<T>(c: &mut Connection, why: &str) -> Result<T, String> {
    let reason_json = serde_json::json!({ "text": why }).to_string();
    let _ = c.send(&login::Clientbound::Disconnect(login::Disconnect { reason_json }).encode());
    Err(why.to_owned())
}

fn join(stream: TcpStream, way: &Way, stranger: Option<Stranger>) -> Result<(), String> {
    let mut c = Connection::from_stream(stream).map_err(text)?;
    c.reader
        .set_read_timeout(Some(READ_TIMEOUT))
        .map_err(text)?;
    c.writer
        .set_write_timeout(Some(WRITE_TIMEOUT))
        .map_err(text)?;
    if stranger.is_some() {
        let until = Instant::now() + KNOWN_WITHIN;
        c.reader
            .set_deadline(Some(until), READ_TIMEOUT)
            .map_err(text)?;
    }
    let hello = match hello(&mut c) {
        Ok(Some(hello)) => hello,
        Ok(None) => return Ok(()),
        // Anyone can knock at a door.
        Err(why) if stranger.is_some() => {
            log::debug!("takeover: no hello: {why}");
            return Ok(());
        }
        Err(why) => return Err(why),
    };
    let (account, mut place, mut port) = match way {
        Way::Open(place, port) => (None, *place, *port),
        Way::Door(online, _) => match access::let_in(&mut c, online, &hello)? {
            Ok((account, place, port)) => (Some(account), place, port),
            Err(why) => return refuse(&mut c, &format!("{}: {why}", hello.name)),
        },
    };
    c.reader.set_deadline(None, READ_TIMEOUT).map_err(text)?;
    drop(stranger);
    let mut given = match world(&place, 0, JOINING_WITHIN, asleep) {
        Ok(given) => given,
        Err(why) => return refuse(&mut c, &why),
    };
    c.send(
        &login::Clientbound::Compression(login::Compression {
            threshold: COMPRESSION,
        })
        .encode(),
    )
    .map_err(text)?;
    c.set_compression(COMPRESSION);
    // An id of its own: under its account's, a player of the same account standing by the bot
    // would be taken for the viewer.
    let mut uuid = [0u8; 16];
    crypto::random_bytes(&mut uuid).map_err(text)?;
    let uuid = u128::from_be_bytes(uuid);
    let viewer = Viewer {
        id: FIRST_VIEWER + VIEWERS.fetch_add(1, Ordering::Relaxed),
        account,
        uuid,
        name: hello.name,
        claim: Arc::new(Claim),
        settings: Arc::new(Mutex::new(cfg::ClientInformation::new(2))),
        packs: Mutex::default(),
    };
    c.send(
        &login::Clientbound::LoginFinished(login::LoginFinished {
            profile: viewer.profile(port, &given),
            session: uuid,
        })
        .encode(),
    )
    .map_err(text)?;
    let (id, payload) = c.recv().map_err(text)?;
    if !matches!(
        login::Serverbound::decode(id, &payload).map_err(text)?,
        login::Serverbound::LoginAcknowledged(_)
    ) {
        return Err("no login acknowledgement".into());
    }
    let mut since = Instant::now();
    log::info!(
        "takeover: {} joins seat {} ({port:?}), {}",
        viewer.name,
        place.seat,
        given.profile.name
    );
    // Only ever between playing and watching the same one.
    let mut stays = false;
    let why = loop {
        if !stays && let Err(why) = configure(&mut c, &given, &viewer) {
            break why;
        }
        let went;
        (c, went) = match show(c, place.seat, port, &given, &viewer) {
            Ok(on) => on,
            Err(why) => break why,
        };
        if let Some(there) = went {
            log::info!(
                "takeover: {} left seat {} after {} s for seat {} ({:?}), {}",
                viewer.name,
                place.seat,
                since.elapsed().as_secs(),
                there.place.seat,
                there.port,
                there.given.profile.name
            );
            since = Instant::now();
            (place, port, given, stays) = (there.place, there.port, there.given, there.stays);
            continue;
        }
        stays = false;
        let moved = Instant::now();
        given = match follow(&mut c, &place, given.world, &viewer) {
            Ok(given) => given,
            Err(why) => {
                let _ = c.send(&cfg::Clientbound::Disconnect(told(&why)).encode());
                break why;
            }
        };
        log::info!(
            "takeover: {} comes along to seat {}'s next server, there after {} ms",
            viewer.name,
            place.seat,
            moved.elapsed().as_millis()
        );
    };
    log::info!(
        "takeover: {} left seat {} after {} s, {}: {why}",
        viewer.name,
        place.seat,
        since.elapsed().as_secs(),
        given.profile.name
    );
    Ok(())
}

/// What a client is told as it is put out.
fn told(why: &str) -> cfg::Disconnect {
    // As the player itself would read it.
    let reason = if why == super::LOST {
        let key = Tag::String("disconnect.endOfStream".into());
        Tag::Compound([("translate".into(), key)].into_iter().collect())
    } else {
        Tag::String(why.into())
    };
    cfg::Disconnect { reason }
}

fn asleep() -> Result<(), String> {
    std::thread::sleep(ASK_EVERY);
    Ok(())
}

/// The world the player in `place` is in, once it isn't `last`. `wait` passes the time between two
/// looks, and fails if there is nobody left to wait for.
fn world(
    place: &Place,
    last: u64,
    within: Duration,
    mut wait: impl FnMut() -> Result<(), String>,
) -> Result<Registries, String> {
    let until = Instant::now() + within;
    loop {
        let (answer, answered) = mpsc::sync_channel(1);
        ask(place.seat, Request::Registries(answer));
        let answer = answered.recv_timeout(GAME_WITHIN);
        let why = match answer {
            _ if !place.holds() => return Err("The bot isn't running".into()),
            Ok(Ok(given)) if given.world != last => return Ok(given),
            Ok(Ok(_)) => "The bot didn't get to its next server".into(),
            Ok(Err(away)) if away.coming => away.why,
            Ok(Err(away)) => return Err(away.why),
            Err(_) => return Err("The bot isn't running".into()),
        };
        if Instant::now() >= until {
            return Err(why);
        }
        wait()?;
    }
}

/// A client in configuration that has to wait: hears it for a moment, and keeps it there.
struct Waiting<'a> {
    c: &'a mut Connection,
    viewer: &'a Viewer,
    kept_alive: Instant,
}

impl<'a> Waiting<'a> {
    fn new(c: &'a mut Connection, viewer: &'a Viewer) -> Result<Self, String> {
        c.reader.set_read_timeout(Some(ASK_EVERY)).map_err(text)?;
        let kept_alive = Instant::now();
        Ok(Self {
            c,
            viewer,
            kept_alive,
        })
    }

    /// What it said, if anything.
    fn hear(&mut self) -> Result<Option<cfg::Serverbound>, String> {
        let said = match self.c.recv() {
            Ok((id, payload)) => {
                let packet = cfg::Serverbound::decode(id, &payload).map_err(text)?;
                self.viewer.heard(&packet);
                Some(packet)
            }
            Err(error) if error.is_timed_out() => None,
            Err(error) => return Err(format!("disconnected ({error})")),
        };
        if self.kept_alive.elapsed() >= KEEP_ALIVE_EVERY {
            self.kept_alive = Instant::now();
            let id = i64::from(self.viewer.id);
            let alive = cfg::Clientbound::KeepAlive(cfg::KeepAlive { id });
            self.c.send(&alive.encode()).map_err(text)?;
        }
        Ok(said)
    }

    fn done(self) -> Result<(), String> {
        let reader = &self.c.reader;
        reader.set_read_timeout(Some(READ_TIMEOUT)).map_err(text)
    }
}

/// Keeps a client that is in configuration waiting till the player is on its next server.
fn follow(
    c: &mut Connection,
    place: &Place,
    last: u64,
    viewer: &Viewer,
) -> Result<Registries, String> {
    let mut waiting = Waiting::new(c, viewer)?;
    let given = world(place, last, MOVED_WITHIN, || waiting.hear().map(drop))?;
    waiting.done()?;
    Ok(given)
}

/// Where a client goes on the connection it's on.
struct There {
    place: Place,
    port: Port,
    given: Registries,
    /// In the world it is in already, whose configuration it has.
    stays: bool,
}

/// Shows a client, whose configuration is done, one world. The connection back if the player goes
/// on to another server, or the client to what is returned with it: in configuration again, unless
/// it stays. Else why it ended.
fn show(
    c: Connection,
    seat: usize,
    port: Port,
    given: &Registries,
    viewer: &Viewer,
) -> Result<(Connection, Option<There>), String> {
    let closer = Arc::new(c.reader.closer().map_err(text)?);
    let (reader, mut writer) = c.split();
    let (tx, rx) = mpsc::channel();
    let feed = Feed {
        tx,
        queued: Arc::new(AtomicUsize::new(0)),
        closed: Arc::new(AtomicBool::new(false)),
        closer,
    };
    let visitor = match port {
        Port::Watch => {
            ask(
                seat,
                Request::Watch {
                    feed: feed.clone(),
                    world: given.world,
                },
            );
            None
        }
        Port::Control => {
            let (answer, answered) = mpsc::sync_channel(1);
            ask(
                seat,
                Request::Play {
                    feed: feed.clone(),
                    world: given.world,
                    claim: Arc::downgrade(&viewer.claim),
                    name: viewer.name.clone(),
                    settings: viewer.settings(),
                    answer,
                },
            );
            match answered.recv_timeout(GAME_WITHIN) {
                Ok(visitor) => Some(visitor),
                Err(RecvTimeoutError::Timeout) => {
                    feed.end("The bot doesn't answer");
                    None
                }
                // The feed has why.
                Err(RecvTimeoutError::Disconnected) => None,
            }
        }
    };
    let (acknowledged, acknowledges) = mpsc::sync_channel(1);
    let (feeding, playing) = (feed.clone(), visitor.clone());
    let settings = viewer.settings.clone();
    let reading = std::thread::Builder::new()
        .name("takeover input".into())
        .spawn(move || {
            let reader = match (&playing, port) {
                (Some(visitor), _) => read_player(reader, &feeding, visitor, &settings),
                (None, Port::Watch) => read(reader, &feeding, &settings),
                (None, Port::Control) => till_it_goes(reader, &feeding),
            };
            if let Some(reader) = reader {
                let _ = acknowledged.send(reader);
            }
        });
    let over = match reading {
        Ok(_) => write(&mut writer, &rx, &feed, viewer, &given.profile.name, port),
        Err(error) => Over::Ended(error.to_string()),
    };
    // The player goes back first: closing can wait.
    if let Some(visitor) = visitor {
        visitor.release();
    }
    let (over, there) = match over {
        Over::Goes(place, port) => {
            feed.retire();
            let there = world(&place, 0, JOINING_WITHIN, asleep).and_then(|to| {
                let stays = place.seat == seat && to.world == given.world;
                let you = you(&viewer.profile(port, &to), stays);
                let sent = you.and_then(|body| writer.send(&body));
                sent.map_err(text)?;
                Ok(There {
                    place,
                    port,
                    given: to,
                    stays,
                })
            });
            match there {
                Ok(there) => (Over::Moved, Some(there)),
                Err(why) => (Over::Ended(why), None),
            }
        }
        over => (over, None),
    };
    let why = match over {
        Over::Moved | Over::Goes(..) => {
            feed.retire();
            let sent = if there.as_ref().is_some_and(|there| there.stays) {
                Ok(())
            } else {
                writer.send(&play::Clientbound::StartConfiguration(Empty).encode())
            };
            match sent.map(|()| acknowledges.recv_timeout(READ_TIMEOUT)) {
                Ok(Ok(reader)) => return Ok((Connection { reader, writer }, there)),
                Ok(Err(RecvTimeoutError::Timeout)) => "it didn't follow the bot".into(),
                Ok(Err(RecvTimeoutError::Disconnected)) => "disconnected".into(),
                Err(error) => error.to_string(),
            }
        }
        Over::Kicked(reason) => {
            let why = "The bot was disconnected";
            let kick = reason.map_or_else(|| told(why), |reason| cfg::Disconnect { reason });
            let body = play::Clientbound::Disconnect(kick).try_encode();
            let _ = body.and_then(|body| writer.send(&body));
            why.into()
        }
        Over::Ended(why) => {
            let _ = writer.send(&play::Clientbound::Disconnect(told(&why)).encode());
            why
        }
    };
    feed.close();
    Err(why)
}

/// Tells a client in a world who it is from here on, and whether it stays in that world.
fn you(profile: &login::GameProfile, stays: bool) -> horizon_protocol::Result<Vec<u8>> {
    let mut w = Writer::new();
    <login::GameProfile as Codec<login::GameProfile>>::write(profile, &mut w);
    w.bool(stays);
    play::Clientbound::CustomPayload(cfg::CustomPayload {
        channel: YOU.into(),
        data: w.data,
    })
    .try_encode()
}

fn keep(settings: &Mutex<cfg::ClientInformation>, said: &cfg::ClientInformation) {
    settings
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone_from(said);
}

struct Viewer {
    id: i32,
    /// Its account, if that was checked.
    account: Option<u128>,
    uuid: u128,
    name: String,
    claim: Arc<Claim>,
    /// Its options, as the client last said them: it doesn't again on a new server.
    settings: Arc<Mutex<cfg::ClientInformation>>,
    /// The server's resource packs it was sent.
    packs: Mutex<Vec<cfg::ResourcePackPush>>,
}

impl Viewer {
    /// Who the client is: the player it plays, or someone else by that player's name who watches.
    fn profile(&self, port: Port, given: &Registries) -> login::GameProfile {
        match port {
            Port::Watch => login::GameProfile {
                uuid: self.uuid,
                name: given.profile.name.clone(),
                properties: Vec::new(),
            },
            Port::Control => given.profile.clone(),
        }
    }

    fn heard(&self, packet: &cfg::Serverbound) {
        if let cfg::Serverbound::ClientInformation(p) = packet {
            keep(&self.settings, p);
        }
    }

    /// A packet of the server's it is about to be passed: the packs it then has.
    fn sees(&self, id: i32, payload: &[u8]) {
        use horizon_protocol::ids::play::clientbound as from;
        match id {
            from::RESOURCE_PACK_PUSH => {
                if let Some(p) = super::view::read::<cfg::ResourcePackPush>(payload) {
                    let mut packs = self.packs();
                    packs.retain(|held| held.id != p.id);
                    packs.push(p);
                }
            }
            from::RESOURCE_PACK_POP => {
                if let Some(p) = super::view::read::<cfg::ResourcePackPop>(payload) {
                    self.packs()
                        .retain(|held| p.id.is_some_and(|id| held.id != id));
                }
            }
            _ => {}
        }
    }

    fn settings(&self) -> cfg::ClientInformation {
        let held = self.settings.lock().unwrap_or_else(|e| e.into_inner());
        super::within_reason(held.clone())
    }

    fn packs(&self) -> MutexGuard<'_, Vec<cfg::ResourcePackPush>> {
        self.packs.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The configuration phase: the registries the bot's server gave it.
fn configure(c: &mut Connection, given: &Registries, viewer: &Viewer) -> Result<(), String> {
    let send = |c: &mut Connection, packet: cfg::Clientbound| {
        packet
            .try_encode()
            .and_then(|body| c.send(&body))
            .map_err(text)
    };
    let mut brand = Writer::new();
    brand.string(match given.setup.brand.as_str() {
        "" => "vanilla",
        brand => brand,
    });
    send(
        c,
        cfg::Clientbound::CustomPayload(cfg::CustomPayload {
            channel: "minecraft:brand".into(),
            data: brand.data,
        }),
    )?;
    send(
        c,
        cfg::Clientbound::UpdateEnabledFeatures(cfg::UpdateEnabledFeatures {
            features: given.features.clone(),
        }),
    )?;
    // What the bot has from this pack came to it without its data, and goes on so.
    let core = cfg::KnownPack {
        namespace: CORE_PACK.0.into(),
        id: CORE_PACK.1.into(),
        version: CORE_PACK.2.into(),
    };
    send(
        c,
        cfg::Clientbound::SelectKnownPacks(cfg::SelectKnownPacks {
            packs: vec![core.clone()],
        }),
    )?;
    loop {
        let (id, payload) = c.recv().map_err(text)?;
        let packet = cfg::Serverbound::decode(id, &payload).map_err(text)?;
        viewer.heard(&packet);
        if let cfg::Serverbound::SelectKnownPacks(p) = packet {
            if p.packs.contains(&core) {
                break;
            }
            let why = "The client doesn't have vanilla's data";
            let _ = send(c, cfg::Clientbound::Disconnect(told(why)));
            return Err(why.into());
        }
    }
    for packet in crate::studio::configuration::packets(&given.registries) {
        c.send(&super::view::framed(packet.id, &packet.payload))
            .map_err(text)?;
    }
    if !given.setup.links.is_empty() {
        let links = given.setup.links.clone();
        send(c, cfg::Clientbound::ServerLinks(cfg::ServerLinks { links }))?;
    }
    load_packs(c, &given.setup.packs, viewer)?;
    send(c, cfg::Clientbound::FinishConfiguration(Empty))?;
    loop {
        let (id, payload) = c.recv().map_err(text)?;
        match cfg::Serverbound::decode(id, &payload).map_err(text)? {
            cfg::Serverbound::FinishConfiguration(_) => return Ok(()),
            packet => viewer.heard(&packet),
        }
    }
}

/// Has the client take the server's resource packs and drop the ones it no longer has, as a server
/// does before anyone is in its world: the bot goes on with its work meanwhile.
fn load_packs(
    c: &mut Connection,
    packs: &[cfg::ResourcePackPush],
    viewer: &Viewer,
) -> Result<(), String> {
    let held = std::mem::replace(&mut *viewer.packs(), packs.to_vec());
    let same = |a: &cfg::ResourcePackPush, b: &cfg::ResourcePackPush| {
        a.id == b.id && a.url == b.url && a.hash == b.hash
    };
    for pack in &held {
        if !packs.iter().any(|p| same(p, pack)) {
            let pop = cfg::ResourcePackPop { id: Some(pack.id) };
            c.send(&cfg::Clientbound::ResourcePackPop(pop).encode())
                .map_err(text)?;
        }
    }
    let mut waiting: Vec<u128> = Vec::new();
    for pack in packs {
        if held.iter().any(|p| same(p, pack)) {
            continue;
        }
        waiting.push(pack.id);
        let body = cfg::Clientbound::ResourcePackPush(pack.clone())
            .try_encode()
            .map_err(text)?;
        c.send(&body).map_err(text)?;
    }
    if waiting.is_empty() {
        return Ok(());
    }
    let since = Instant::now();
    let mut client = Waiting::new(c, viewer)?;
    while !waiting.is_empty() && since.elapsed() < PACKS_WITHIN {
        if let Some(cfg::Serverbound::ResourcePack(p)) = client.hear()?
            && !matches!(p.action, action::ACCEPTED | action::DOWNLOADED)
        {
            waiting.retain(|id| *id != p.id);
        }
    }
    client.done()
}

/// Whether the client is done with this visit and goes on: to configuration, or, if it was told
/// so, in the world it's in.
fn goes(packet: &play::Serverbound, feed: &Feed) -> bool {
    match packet {
        play::Serverbound::ConfigurationAcknowledged(_) => true,
        play::Serverbound::CustomPayload(p) => p.channel == STAYS && !feed.open(),
        _ => false,
    }
}

/// Reads on till a client that isn't to play goes on.
fn till_it_goes(mut reader: ConnReader, feed: &Feed) -> Option<ConnReader> {
    loop {
        let (id, payload) = reader.recv().ok()?;
        if play::Serverbound::decode(id, &payload).is_ok_and(|packet| goes(&packet, feed)) {
            return Some(reader);
        }
    }
}

/// The packets of a client that takes the player over, till it leaves or falls silent; the reader
/// back once it goes on.
fn read_player(
    mut reader: ConnReader,
    feed: &Feed,
    visitor: &Visitor,
    settings: &Mutex<cfg::ClientInformation>,
) -> Option<ConnReader> {
    let mut playing = false;
    let why = loop {
        let (id, payload) = match reader.recv() {
            Ok(packet) => packet,
            // It is on its way elsewhere, or out: it may take its time.
            Err(error) if error.is_timed_out() && visitor.over() && feed.open() => continue,
            Err(error) if playing => break format!("disconnected ({error})"),
            Err(_) => break "disconnected".into(),
        };
        let packet = match play::Serverbound::decode(id, &payload) {
            Ok(packet) => packet,
            Err(error) => {
                log::warn!("takeover: packet {id} can't be read, not sent: {error}");
                continue;
            }
        };
        if goes(&packet, feed) {
            return Some(reader);
        }
        match &packet {
            play::Serverbound::ClientInformation(p) => keep(settings, p),
            // For the host: the server never gets it.
            play::Serverbound::CustomPayload(p) if p.channel == GO => {
                feed.say(ToViewer::Go);
                continue;
            }
            _ => {}
        }
        match visitor.sent(&packet, &super::view::framed(id, &payload)) {
            // Whoever ended it has said why, or that the player moved.
            Turn::Over => feed.end("the visit is over"),
            Turn::Playing if !playing => {
                playing = true;
                if reader.set_read_timeout(Some(SILENT_AFTER)).is_err() {
                    break "disconnected".into();
                }
            }
            _ => {}
        }
    };
    visitor.release();
    // What the server or the game said of the end comes first.
    feed.end(why);
    None
}

/// The client's packets: a few steer its own view, the rest are read and forgotten. The reader
/// back once it goes on.
fn read(
    mut reader: ConnReader,
    feed: &Feed,
    settings: &Mutex<cfg::ClientInformation>,
) -> Option<ConnReader> {
    use play::Serverbound as S;
    while let Ok((id, payload)) = reader.recv() {
        let did = match S::decode(id, &payload) {
            Ok(packet) if goes(&packet, feed) => return Some(reader),
            Ok(S::ClientInformation(p)) => {
                keep(settings, &p);
                continue;
            }
            Ok(S::CustomPayload(p)) if p.channel == GO => {
                feed.say(ToViewer::Go);
                continue;
            }
            Ok(S::PlayerInput(p)) if p.flags & SHIFT != 0 => Did::Sneaked,
            Ok(S::SpectatorAction(p)) => match p.target {
                Some(entity) => Did::Clicked(entity),
                None => continue,
            },
            Ok(S::Attack(p)) => Did::Clicked(p.id),
            Ok(S::TeleportToEntity(p)) => Did::WentTo(p.uuid),
            Ok(S::MovePlayerPos(p)) => Did::Moved([p.x, p.y, p.z]),
            Ok(S::MovePlayerPosRot(p)) => Did::Moved([p.x, p.y, p.z]),
            Ok(S::Chat(_) | S::ChatCommand(_) | S::ChatCommandSigned(_)) => Did::Typed,
            _ => continue,
        };
        feed.say(ToViewer::Client(did));
    }
    feed.retire();
    feed.end("disconnected");
    None
}

/// What a client is shown.
enum Shown {
    Watching(View),
    Playing,
}

impl Shown {
    /// The start of it, into `out`.
    fn new(
        viewer: &Viewer,
        name: &str,
        port: Port,
        joining: Joining,
        out: &mut Vec<Vec<u8>>,
    ) -> Self {
        match port {
            Port::Watch => {
                let mut view = View::new(viewer.id, joining.player_uuid, &joining);
                out.extend(super::view::opening(
                    &joining.login,
                    viewer.id,
                    viewer.uuid,
                    name,
                ));
                out.extend(joining.packets);
                view.start(out);
                Self::Watching(view)
            }
            Port::Control => {
                out.extend(playing::opening(&joining.login));
                let start = playing::start(&joining);
                out.extend(joining.packets);
                out.extend(start);
                Self::Playing
            }
        }
    }

    fn received(
        &mut self,
        packet: i32,
        payload: &Arc<[u8]>,
        out: &mut Vec<Vec<u8>>,
    ) -> Result<(), Over> {
        match self {
            Self::Watching(view) => view.received(packet, payload, out),
            Self::Playing => playing::received(packet, payload, out),
        }
    }
}

/// Everything the client is sent of one world, till one side is done; how it ended. `name` is the
/// player's.
fn write(
    writer: &mut ConnWriter,
    rx: &Receiver<(usize, ToViewer)>,
    feed: &Feed,
    viewer: &Viewer,
    name: &str,
    port: Port,
) -> Over {
    let mut view: Option<Shown> = None;
    // What was copied before the world came: it goes after it.
    let mut early: Vec<(i32, Arc<[u8]>)> = Vec::new();
    let mut out: Vec<Vec<u8>> = Vec::new();
    let started = Instant::now();
    let mut kept_alive = Instant::now();
    loop {
        let mut bytes = 0;
        let step = match rx.recv_timeout(Duration::from_secs(1)) {
            Ok((size, message)) => {
                bytes = size;
                match (message, &mut view) {
                    (ToViewer::Received(id, payload), Some(view)) => {
                        viewer.sees(id, &payload);
                        view.received(id, &payload, &mut out)
                    }
                    (ToViewer::Received(id, payload), None) => {
                        early.push((id, payload));
                        Ok(())
                    }
                    (ToViewer::Joined(joining), _) => {
                        log::info!(
                            "takeover: {}'s world: {} packets, {} KB, {} ms after its login",
                            viewer.name,
                            joining.packets.len(),
                            bytes >> 10,
                            started.elapsed().as_millis()
                        );
                        let mut joined = Shown::new(viewer, name, port, *joining, &mut out);
                        let caught_up =
                            std::mem::take(&mut early)
                                .iter()
                                .try_for_each(|(id, payload)| {
                                    viewer.sees(*id, payload);
                                    joined.received(*id, payload, &mut out)
                                });
                        view = Some(joined);
                        caught_up
                    }
                    (ToViewer::Body(body), Some(Shown::Watching(view))) => {
                        view.body(body, &mut out);
                        Ok(())
                    }
                    (ToViewer::Screen(screen), Some(Shown::Watching(view))) => {
                        view.screen(screen, &mut out);
                        Ok(())
                    }
                    (ToViewer::Client(did), Some(Shown::Watching(view))) => {
                        view.did(&did, &mut out);
                        Ok(())
                    }
                    (ToViewer::Told(packets), Some(_)) => {
                        out.extend(packets);
                        Ok(())
                    }
                    (
                        ToViewer::Body(_)
                        | ToViewer::Screen(_)
                        | ToViewer::Told(_)
                        | ToViewer::Client(_),
                        _,
                    ) => Ok(()),
                    (ToViewer::Moved, _) => Err(Over::Moved),
                    // Without a pass it stays where it is.
                    (ToViewer::Go, _) => match viewer.account.and_then(access::take) {
                        Some((place, port)) => Err(Over::Goes(place, port)),
                        None => {
                            log::info!("takeover: {} has no pass to go on with", viewer.name);
                            Ok(())
                        }
                    },
                    (ToViewer::End(why), _) => Err(Over::Ended(why)),
                }
            }
            Err(RecvTimeoutError::Timeout) => Ok(()),
            Err(RecvTimeoutError::Disconnected) => Err(Over::Ended("the bot is gone".into())),
        };
        if view.is_none() && started.elapsed() > WORLD_WITHIN {
            return Over::Ended("The bot's server sends nothing".into());
        }
        if kept_alive.elapsed() >= KEEP_ALIVE_EVERY {
            kept_alive = Instant::now();
            out.push(
                play::Clientbound::KeepAlive(cfg::KeepAlive {
                    id: started.elapsed().as_millis() as i64,
                })
                .encode(),
            );
        }
        for body in out.drain(..) {
            if let Err(error) = writer.send(&body) {
                return Over::Ended(error.to_string());
            }
        }
        feed.queued.fetch_sub(bytes, Ordering::AcqRel);
        if let Err(over) = step {
            return over;
        }
    }
}
