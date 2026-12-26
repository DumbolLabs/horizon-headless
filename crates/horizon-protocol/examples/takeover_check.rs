//! Checks the takeover port of a running bot (`HORIZON_TAKEOVER`):
//!
//!     takeover_check compare VIEW SERVER BOT CONSOLE SECONDS   what a viewer sees against a player beside the bot
//!     takeover_check joins VIEW COUNT                          that many joins, one after the other
//!     takeover_check control VIEW                              sneak, fly, click back, chat
//!     takeover_check stall VIEW SECONDS                        joins, then never reads again
//!     takeover_check play CONTROL BOT CONSOLE X,Y,Z ROUNDS     plays the bot, leaves, crashes and gives up in turn
//!     takeover_check hold CONTROL SECONDS [COMMAND...]         takes the bot, types the commands, stands there
//!     takeover_check farm CONTROL X,Y                          plays a seller mid-loop: walks, breaks and opens a chest
//!     takeover_check walk SERVER CONSOLE X,Y,Z                 the walk of `play`, as a player of its own
//!     takeover_check round CONTROL BOTS ROUNDS                 goes round that many bots, a port each
//!     takeover_check moves CONTROL VIEW PROXY BOT ROUNDS       plays and watches it across a proxy's servers
//!     takeover_check joining ADDRESS PROXY BOT ROUNDS          joins as it is sent across; CHECK_WATCH=1 to watch
//!     takeover_check stay VIEW SECONDS                         watches, wherever the bot is sent
//!     takeover_check desert CONTROL PROXY BOT SERVER           leaves as it is sent across
//!
//! PROXY is the console of a Velocity with the servers `ac` and `second`.
//! CONSOLE is a file whose lines the server runs as commands (they put the witness by the bot).
use horizon_protocol::{
    PROTOCOL_VERSION,
    buf::{Reader, Writer},
    chunk::Section,
    connection::Connection,
    crypto, ids,
    packets::{Empty, configuration as cfg, handshake, login, play},
    registry::{Dynamic, ceil_log2},
    servers::parse_address,
};
use play::{Clientbound as C, Serverbound as S};
use std::collections::{BTreeMap, HashMap};
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Fail = Box<dyn std::error::Error + Send + Sync>;

#[derive(Clone, Debug, Default)]
struct Seen {
    uuid: u128,
    kind: i32,
    position: [f64; 3],
    worn: BTreeMap<u8, String>,
    data: BTreeMap<u8, String>,
}

impl Seen {
    /// Whether `other` has data this doesn't: a player is told its own in full, others only what
    /// isn't as usual.
    fn lacks(&self, other: &Self) -> bool {
        other
            .data
            .iter()
            .any(|(index, value)| self.data.get(index) != Some(value))
    }
}

#[derive(Default)]
struct World {
    me: i32,
    mode: i32,
    camera: Option<i32>,
    dimension: String,
    columns: HashMap<(i32, i32), Vec<Vec<i32>>>,
    /// Each column's heightmaps by their id, as it was sent: where rain stops.
    heights: HashMap<(i32, i32), BTreeMap<i32, Vec<i64>>>,
    entities: HashMap<i32, Seen>,
    /// Entities by the id in packets that name nobody.
    strangers: BTreeMap<String, u32>,
    names: HashMap<u128, String>,
    at: [f64; 3],
    said: Vec<String>,
    packets: BTreeMap<&'static str, u32>,
    broken: Vec<String>,
    bytes: usize,
    swings: u32,
    ended: Option<String>,
    /// Plays the bot: moves, and says itself when it has loaded.
    playing: bool,
    loaded: bool,
    rotation: (f32, f32),
    speed: [f64; 3],
    /// As a new LocalPlayer takes itself to be until it has moved once.
    airborne: bool,
    /// The host's teleports, and the server's.
    placed: u32,
    moved: u32,
    /// Its own inventory, as id and count.
    inventory: Vec<Option<(i32, i32)>>,
    contents: u32,
    window: Option<i32>,
    shown: Vec<Option<(i32, i32)>>,
    health: f32,
    /// How often it was sent on to another server, and when last.
    servers: u32,
    left: Option<Instant>,
    biomes: usize,
}

/// Where a packet has the client go.
enum Goes {
    Nowhere,
    /// Through configuration.
    On,
    /// To another mode in the world it's in.
    Stays,
}

fn goes(packet: &C) -> Goes {
    match packet {
        C::StartConfiguration(_) => Goes::On,
        // The last of it says whether it stays.
        C::CustomPayload(p) if p.channel == "donut-bots:you" && p.data.last() == Some(&1) => {
            Goes::Stays
        }
        _ => Goes::Nowhere,
    }
}

struct Client {
    c: Connection,
    biome_bits: u8,
    world: Arc<Mutex<World>>,
}

/// How many packets held the account's own name, `CHECK_NAME`.
static NAMED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn named(payload: &[u8]) {
    let Ok(name) = std::env::var("CHECK_NAME") else {
        return;
    };
    if payload.windows(name.len()).any(|w| w == name.as_bytes()) {
        NAMED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Client {
    fn join(address: &str, name: &str) -> Result<Self, Fail> {
        let (host, port) = parse_address(address).ok_or("bad address")?;
        let mut c = Connection::connect(&host, port, Duration::from_secs(5))?;
        c.reader.set_read_timeout(Some(Duration::from_secs(20)))?;
        c.send(
            &handshake::Serverbound::Intention(handshake::Intention {
                protocol: PROTOCOL_VERSION,
                host,
                port,
                intent: handshake::LOGIN,
            })
            .encode(),
        )?;
        c.send(
            &login::Serverbound::Hello(login::ServerHello {
                name: name.into(),
                uuid: account().unwrap_or_else(|| crypto::offline_uuid(name)),
            })
            .encode(),
        )?;
        loop {
            let (id, payload) = c.recv()?;
            named(&payload);
            match login::Clientbound::decode(id, &payload)? {
                login::Clientbound::Compression(p) => c.set_compression(p.threshold),
                login::Clientbound::Hello(p) => log_in(&mut c, name, &p)?,
                login::Clientbound::LoginFinished(p) => {
                    println!("logged in as {}", p.profile.name);
                    c.send(&login::Serverbound::LoginAcknowledged(Empty).encode())?;
                    break;
                }
                login::Clientbound::Disconnect(p) => return Err(p.reason_json.into()),
                _ => {}
            }
        }
        c.send(&cfg::Serverbound::ClientInformation(cfg::ClientInformation::new(8)).encode())?;
        let mut client = Self {
            c,
            biome_bits: 0,
            world: Arc::default(),
        };
        client.configure()?;
        Ok(client)
    }

    fn configure(&mut self) -> Result<(), Fail> {
        let c = &mut self.c;
        c.reader.set_read_timeout(Some(Duration::from_secs(20)))?;
        let mut registries = Dynamic::default();
        loop {
            let (id, payload) = c.recv()?;
            named(&payload);
            match cfg::Clientbound::decode(id, &payload)? {
                cfg::Clientbound::SelectKnownPacks(p) => {
                    c.send(&cfg::Serverbound::SelectKnownPacks(p).encode())?;
                }
                cfg::Clientbound::RegistryData(p) => registries.add(p),
                cfg::Clientbound::KeepAlive(p) => {
                    c.send(&cfg::Serverbound::KeepAlive(p).encode())?;
                }
                cfg::Clientbound::Ping(p) => c.send(&cfg::Serverbound::Pong(p).encode())?,
                cfg::Clientbound::FinishConfiguration(_) => {
                    c.send(&cfg::Serverbound::FinishConfiguration(Empty).encode())?;
                    break;
                }
                cfg::Clientbound::Disconnect(p) => return Err(format!("{:?}", p.reason).into()),
                _ => {}
            }
        }
        self.biome_bits = ceil_log2(registries.len("minecraft:worldgen/biome"));
        self.world.lock().unwrap().biomes = registries.len("minecraft:worldgen/biome");
        Ok(())
    }

    /// Reads for `time`, or till `done` says so.
    fn run(&mut self, time: Duration, mut done: impl FnMut(&World) -> bool) -> Result<bool, Fail> {
        let until = Instant::now() + time;
        self.c
            .reader
            .set_read_timeout(Some(Duration::from_millis(50)))?;
        loop {
            if done(&self.world.lock().unwrap()) {
                return Ok(true);
            }
            if Instant::now() >= until {
                return Ok(false);
            }
            match self.c.recv() {
                Ok((id, payload)) => self.take(id, &payload)?,
                Err(e) if e.is_timed_out() => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn take(&mut self, id: i32, payload: &[u8]) -> Result<(), Fail> {
        named(payload);
        let name = ids::name(
            horizon_protocol::State::Play,
            horizon_protocol::Direction::Clientbound,
            id,
        )
        .unwrap_or("?");
        let mut w = self.world.lock().unwrap();
        *w.packets.entry(name).or_default() += 1;
        w.bytes += payload.len();
        let packet = match C::decode(id, payload) {
            Ok(packet) => packet,
            Err(e) => {
                w.broken.push(format!("{name}: {e}"));
                return Ok(());
            }
        };
        let known =
            |w: &mut World, id: i32, f: &mut dyn FnMut(&mut Seen)| match w.entities.get_mut(&id) {
                Some(seen) => f(seen),
                None if id == w.me => {}
                None => *w.strangers.entry(format!("{name} {id}")).or_default() += 1,
            };
        match packet {
            C::Login(p) => {
                w.me = p.player_id;
                w.mode = p.spawn.game_type;
                w.dimension = p.spawn.dimension;
                if w.playing {
                    return Ok(());
                }
                drop(w);
                self.c.send(&S::PlayerLoaded(Empty).encode())?;
            }
            C::Respawn(p) => {
                w.mode = p.spawn.game_type;
                w.dimension = p.spawn.dimension;
                w.columns.clear();
                w.heights.clear();
                w.entities.clear();
                w.loaded = false;
                w.airborne = true;
                if w.playing {
                    return Ok(());
                }
                drop(w);
                self.c.send(&S::PlayerLoaded(Empty).encode())?;
            }
            C::GameEvent(p) if p.event == 3 => w.mode = p.param as i32,
            C::KeepAlive(p) => self.c.send(&S::KeepAlive(p).encode())?,
            C::Ping(p) => self.c.send(&S::Pong(p).encode())?,
            C::PlayerPosition(p) => {
                w.at = p.position;
                w.rotation = (p.yaw, p.pitch);
                w.speed = p.delta;
                if p.teleport < 0 {
                    if w.playing {
                        println!("given at a speed of {:.4}", p.delta[0].hypot(p.delta[2]));
                    }
                    w.placed += 1;
                } else {
                    w.moved += 1;
                }
                let playing = w.playing;
                let [x, y, z] = p.position;
                self.c.send(
                    &S::AcceptTeleportation(play::AcceptTeleportation {
                        id: p.teleport,
                        x,
                        y,
                        z,
                        yaw: p.yaw,
                        pitch: p.pitch,
                    })
                    .encode(),
                )?;
                if !playing {
                    self.c.send(&S::ClientTickEnd(Empty).encode())?;
                }
            }
            C::ChunkBatchFinished(_) => self.c.send(
                &S::ChunkBatchReceived(play::ChunkBatchReceived {
                    chunks_per_tick: 50.0,
                })
                .encode(),
            )?,
            C::LevelChunkWithLight(p) => {
                let mut r = Reader::new(&p.chunk.buffer);
                let mut sections = Vec::new();
                while r.remaining() > 0 {
                    match Section::read(&mut r, 16, self.biome_bits) {
                        Ok(s) => sections.push((0..4096).map(|i| s.states.get(i)).collect()),
                        Err(e) => {
                            w.broken.push(format!("chunk {} {}: {e}", p.x, p.z));
                            break;
                        }
                    }
                }
                w.columns.insert((p.x, p.z), sections);
                w.heights
                    .insert((p.x, p.z), p.chunk.heightmaps.into_iter().collect());
            }
            C::ForgetLevelChunk(p) => {
                w.columns.remove(&(p.pos[0], p.pos[1]));
                w.heights.remove(&(p.pos[0], p.pos[1]));
            }
            C::BlockUpdate(p) => w.set(p.pos, p.state),
            C::SectionBlocksUpdate(p) => {
                for change in p.changes {
                    let at = (change & 4095) as i32;
                    let [sx, sy, sz] = p.section;
                    w.set(
                        [
                            sx * 16 + (at >> 8 & 15),
                            sy * 16 + (at & 15),
                            sz * 16 + (at >> 4 & 15),
                        ],
                        (change >> 12) as i32,
                    );
                }
            }
            C::AddEntity(p) => {
                w.entities.insert(
                    p.id,
                    Seen {
                        uuid: p.uuid,
                        kind: p.kind,
                        position: p.position,
                        ..Seen::default()
                    },
                );
            }
            C::RemoveEntities(p) => {
                for id in p.ids {
                    w.entities.remove(&id);
                }
            }
            C::EntityPositionSync(p) => {
                let at = match p.path {
                    play::PositionPath::Linear(at) => Some(at),
                    play::PositionPath::Stepped(steps) => steps.last().map(|(at, _)| *at),
                };
                known(&mut w, p.id, &mut |seen| {
                    seen.position = at.unwrap_or(seen.position);
                });
            }
            C::TeleportEntity(p) if p.relatives == 0 => {
                known(&mut w, p.id, &mut |seen| seen.position = p.position);
            }
            C::MoveEntityPos(play::MoveEntityPos(p))
            | C::MoveEntityPosRot(play::MoveEntityPosRot(p)) => {
                let steps: Vec<[i16; 3]> = match &p.delta {
                    Some(play::VecDelta::Linear(d)) => vec![*d],
                    Some(play::VecDelta::Stepped(steps)) => steps.iter().map(|s| s.0).collect(),
                    None => Vec::new(),
                };
                known(&mut w, p.id, &mut |seen| {
                    for step in &steps {
                        seen.position = play::VecDelta::apply(seen.position, *step);
                    }
                });
            }
            C::SetEntityData(p) => known(&mut w, p.id, &mut |seen| {
                for (index, _, value) in &p.values {
                    seen.data.insert(*index, format!("{value:?}"));
                }
            }),
            C::SetEquipment(p) => known(&mut w, p.id, &mut |seen| {
                for (slot, stack) in &p.slots {
                    match stack {
                        Some(stack) => seen.worn.insert(*slot, format!("{stack:?}")),
                        None => seen.worn.remove(slot),
                    };
                }
            }),
            C::SwingAnimation(p) => {
                w.swings += 1;
                known(&mut w, p.id, &mut |_| {});
            }
            C::PlayerInfoUpdate(p) => {
                for entry in p.entries {
                    if let Some(name) = entry.name {
                        w.names.insert(entry.uuid, name);
                    }
                }
            }
            C::SetHealth(p) => w.health = p.health,
            C::ContainerSetContent(p) => {
                let items = p
                    .items
                    .iter()
                    .map(|s| s.as_ref().map(|s| (s.item, s.count)))
                    .collect();
                if p.container == 0 {
                    w.inventory = items;
                    w.contents += 1;
                } else {
                    w.shown = items;
                }
            }
            C::ContainerSetSlot(p) => {
                let stack = p.item.as_ref().map(|s| (s.item, s.count));
                let list = if p.container == 0 {
                    &mut w.inventory
                } else {
                    &mut w.shown
                };
                if let Some(slot) = list.get_mut(p.slot as usize) {
                    *slot = stack;
                }
            }
            // As the game does: nothing of the old server's stays. And as the mod does where it stays
            // in its world: what it has of it comes again.
            packet if !matches!(goes(&packet), Goes::Nowhere) => {
                let old = std::mem::take(&mut *w);
                *w = World {
                    airborne: true,
                    playing: old.playing,
                    said: old.said,
                    broken: old.broken,
                    strangers: old.strangers,
                    servers: old.servers + 1,
                    left: Some(Instant::now()),
                    ..World::default()
                };
                drop(w);
                if matches!(goes(&packet), Goes::Stays) {
                    let mut stays = Writer::new();
                    stays.varint(ids::play::serverbound::CUSTOM_PAYLOAD);
                    stays.string("donut-bots:stays");
                    self.c.send(&stays.data)?;
                    return Ok(());
                }
                self.c.send(&S::ConfigurationAcknowledged(Empty).encode())?;
                self.configure()?;
            }
            C::OpenScreen(p) => w.window = Some(p.container),
            C::ContainerClose(_) => w.window = None,
            C::SetCamera(p) => w.camera = Some(p.camera_id),
            C::SystemChat(p) => w.said.push(horizon_protocol::text::plain(
                &p.content,
                &Default::default(),
            )),
            C::DisguisedChat(p) => w.said.push(horizon_protocol::text::plain(
                &p.message,
                &Default::default(),
            )),
            C::Disconnect(p) => {
                w.ended = Some(horizon_protocol::text::plain(
                    &p.reason,
                    &Default::default(),
                ));
                return Err(format!("disconnected: {:?}", p.reason).into());
            }
            _ => {}
        }
        Ok(())
    }
}

impl World {
    fn set(&mut self, [x, y, z]: [i32; 3], state: i32) {
        let low = if matches!(
            self.dimension.as_str(),
            "minecraft:the_nether" | "minecraft:the_end"
        ) {
            0
        } else {
            -64
        };
        if let Some(column) = self.columns.get_mut(&(x >> 4, z >> 4))
            && let Some(section) = column.get_mut(((y - low) >> 4) as usize)
        {
            section[((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize] = state;
        }
    }

    fn named(&self, name: &str) -> Option<(i32, &Seen)> {
        // A watcher goes by the bot's name too, but has no entity.
        let called = |seen: &Seen| self.names.get(&seen.uuid).is_some_and(|n| n == name);
        let (id, seen) = self.entities.iter().find(|(_, seen)| called(seen))?;
        Some((*id, seen))
    }

    /// Nothing unreadable, and nothing about entities it doesn't know, but for what ac-test sends of
    /// a player that is only joining (count_relay.py finds it in the server's own packets).
    fn sound(&self) -> Result<(), Fail> {
        let known = |what: &String| what.starts_with("set_equipment ");
        if self.broken.is_empty() && self.strangers.keys().all(known) {
            return Ok(());
        }
        Err(format!(
            "broken packets {:?}; packets about entities never added {:?}",
            self.broken, self.strangers
        )
        .into())
    }
}

fn say(console: &str, command: &str) -> Result<(), Fail> {
    writeln!(
        std::fs::OpenOptions::new().append(true).open(console)?,
        "{command}"
    )?;
    Ok(())
}

fn in_view(w: &World) -> bool {
    w.camera.is_some() && !w.columns.is_empty()
}

fn compare(view: &str, server: &str, bot: &str, console: &str, seconds: u64) -> Result<(), Fail> {
    let mut witness = Client::join(server, "Witness")?;
    witness.run(Duration::from_secs(20), |w| !w.columns.is_empty())?;
    say(console, "gamemode spectator Witness")?;
    say(console, &format!("tp Witness {bot}"))?;
    witness.run(Duration::from_secs(20), |w| {
        w.named(bot).is_some() && w.mode == 3
    })?;
    let mut viewer = Client::join(view, "Viewer")?;
    let (seen, real) = (viewer.world.clone(), witness.world.clone());
    let time = Duration::from_secs(seconds);
    let threads = [
        std::thread::spawn(move || viewer.run(time, |_| false).map(|_| ())),
        std::thread::spawn(move || witness.run(time, |_| false).map(|_| ())),
    ];
    std::thread::sleep(Duration::from_secs(5).min(time / 2));
    let (mut samples, mut worst_blocks, mut apart, mut clean) = (0, 0, 0.0f64, 0);
    while !threads[0].is_finished() && !threads[1].is_finished() {
        std::thread::sleep(Duration::from_millis(500));
        let (v, r) = (seen.lock().unwrap(), real.lock().unwrap());
        let (Some((_, by_viewer)), Some((_, by_witness))) = (v.named(bot), r.named(bot)) else {
            println!(
                "the bot: viewer {} witness {}",
                v.named(bot).is_some(),
                r.named(bot).is_some()
            );
            continue;
        };
        if v.dimension != r.dimension {
            println!("the witness isn't in {} yet", v.dimension);
            continue;
        }
        samples += 1;
        let mut different = 0;
        let mut common = 0;
        for (at, column) in &v.columns {
            let Some(other) = r.columns.get(at) else {
                continue;
            };
            common += 1;
            for (n, (a, b)) in column
                .iter()
                .flatten()
                .zip(other.iter().flatten())
                .enumerate()
            {
                if a != b {
                    let low = if v.dimension == "minecraft:the_nether" {
                        0
                    } else {
                        -64
                    };
                    println!(
                        "  block {} {} {}: viewer {a} witness {b}, the bot at {:?}",
                        at.0 * 16 + (n & 15) as i32,
                        low + (n >> 8) as i32,
                        at.1 * 16 + (n >> 4 & 15) as i32,
                        by_witness.position
                    );
                }
            }
            different += column
                .iter()
                .flatten()
                .zip(other.iter().flatten())
                .filter(|(a, b)| a != b)
                .count();
        }
        worst_blocks = worst_blocks.max(different);
        let off = distance(by_viewer.position, by_witness.position);
        apart = apart.max(off);
        let near = |w: &World, center: [f64; 3]| -> BTreeMap<u128, Seen> {
            w.entities
                .values()
                .filter(|s| distance(s.position, center) < 16.0)
                .map(|s| (s.uuid, s.clone()))
                .collect()
        };
        let center = by_witness.position;
        let (mine, theirs) = (near(&v, center), near(&r, center));
        let missing = theirs.keys().filter(|id| !mine.contains_key(id)).count();
        let extra = mine.keys().filter(|id| !theirs.contains_key(id)).count();
        let changed = mine
            .iter()
            .filter(|(id, a)| {
                theirs
                    .get(id)
                    .is_some_and(|b| a.kind != b.kind || a.worn != b.worn || a.lacks(b))
            })
            .count();
        if different == 0 && missing + extra + changed == 0 {
            clean += 1;
        }
        if samples % 10 == 1 || different + missing + extra + changed > 0 {
            println!(
                "{common} columns, {different} blocks differ; {} entities near, {missing} missing, {extra} extra, {changed} look different; the bot {off:.2} apart",
                theirs.len()
            );
            for (id, a) in mine.iter().filter(|_| samples <= 3) {
                if let Some(b) = theirs.get(id)
                    && (a.worn != b.worn || a.lacks(b))
                {
                    println!(
                        "  kind {}: viewer {:?} {:?}\n           witness {:?} {:?}",
                        a.kind, a.worn, a.data, b.worn, b.data
                    );
                }
            }
        }
    }
    for thread in threads {
        thread.join().map_err(|_| "a client died")??;
    }
    let (v, r) = (seen.lock().unwrap(), real.lock().unwrap());
    println!(
        "samples {samples}, clean {clean}; most blocks different {worst_blocks}; bot at most {apart:.2} apart; swings {} against {}; viewer got {} KB",
        v.swings,
        r.swings,
        v.bytes >> 10
    );
    println!("the witness's unknown entities {:?}", r.strangers);
    let both: Vec<_> = v
        .heights
        .iter()
        .filter_map(|(at, mine)| Some((mine, r.heights.get(at)?)))
        .collect();
    let same = both.iter().filter(|(mine, theirs)| mine == theirs).count();
    println!("heights: {same} of {} columns the same", both.len());
    // Which, and by how much: a hole in a roof, or a block that changed as they were read.
    for (at, mine) in &v.heights {
        let Some(theirs) = r.heights.get(at).filter(|theirs| *theirs != mine) else {
            continue;
        };
        for (kind, longs) in mine {
            let other = theirs.get(kind).cloned().unwrap_or_default();
            for i in 0..256 {
                let up = |longs: &[i64]| longs.get(i / 7).map(|l| (l >> (i % 7 * 9) & 511) - 64);
                let (mine, theirs) = (up(longs), up(&other));
                if mine != theirs {
                    let (x, z) = (at.0 * 16 + i as i32 % 16, at.1 * 16 + i as i32 / 16);
                    println!("  kind {kind} at {x} {z}: {mine:?}, the server {theirs:?}");
                }
            }
        }
    }
    if same < both.len() {
        return Err(
            "columns with other heights than the server's: rain falls through roofs".into(),
        );
    }
    v.sound()
}

fn distance(a: [f64; 3], b: [f64; 3]) -> f64 {
    a.iter()
        .zip(b)
        .map(|(a, b)| (a - b) * (a - b))
        .sum::<f64>()
        .sqrt()
}

fn joins(view: &str, count: u32) -> Result<(), Fail> {
    for n in 1..=count {
        let started = Instant::now();
        let mut viewer = Client::join(view, "Viewer")?;
        let logged_in = started.elapsed();
        if !viewer.run(Duration::from_secs(20), in_view)? {
            return Err(format!("join {n}: no world").into());
        }
        let shown = started.elapsed();
        viewer.run(Duration::from_millis(500), |_| false)?;
        let w = viewer.world.lock().unwrap();
        w.sound()?;
        println!(
            "join {n}: logged in {} ms, in the world {} ms, {} columns, {} entities, {} KB",
            logged_in.as_millis(),
            shown.as_millis(),
            w.columns.len(),
            w.entities.len(),
            w.bytes >> 10
        );
    }
    Ok(())
}

fn control(view: &str) -> Result<(), Fail> {
    let mut viewer = Client::join(view, "Viewer")?;
    let within = Duration::from_secs(20);
    let check = |ok: bool, what: &str| -> Result<(), Fail> {
        println!("{} {what}", if ok { "ok  " } else { "FAIL" });
        if ok { Ok(()) } else { Err(what.into()) }
    };
    check(viewer.run(within, in_view)?, "joined")?;
    let (me, bot, mode) = {
        let w = viewer.world.lock().unwrap();
        (w.me, w.camera.unwrap_or(-1), w.mode)
    };
    check(mode == 3, "a spectator")?;
    check(
        viewer.world.lock().unwrap().entities.contains_key(&bot),
        "in the bot's eyes, and its body is there",
    )?;
    let within = Duration::from_secs(3);
    viewer
        .c
        .send(&S::PlayerInput(play::PlayerInput { flags: 32 }).encode())?;
    check(
        viewer.run(within, |w| w.camera == Some(me))?,
        "sneak frees the view",
    )?;
    let from = viewer.world.lock().unwrap().at;
    viewer.c.send(
        &S::MovePlayerPos(play::MovePlayerPos {
            x: from[0] + 10.0,
            y: from[1] + 10.0,
            z: from[2],
            flags: 0,
        })
        .encode(),
    )?;
    check(
        !viewer.run(within, |w| w.camera == Some(bot) || w.at != from)?,
        "flying is left alone",
    )?;
    viewer
        .c
        .send(&S::SpectatorAction(play::SpectatorAction { target: Some(bot) }).encode())?;
    check(
        viewer.run(within, |w| w.camera == Some(bot))?,
        "a click goes back into its eyes",
    )?;
    let mut chat = Writer::new();
    chat.varint(ids::play::serverbound::CHAT_COMMAND);
    chat.string("say this must not be sent");
    viewer.c.send(&chat.data)?;
    check(
        viewer.run(within, |w| w.said.iter().any(|s| s.contains("wasn't sent")))?,
        "a command is not sent on, and the viewer is told",
    )?;
    viewer.world.lock().unwrap().sound()
}

/// A client that plays: its ticks go out every 50 ms, walking as the game does.
struct Player {
    client: Client,
    next: Instant,
    walking: bool,
    input: u8,
    sequence: i32,
    /// `LocalPlayer.sendPosition`: what went out last, and the ticks since a position did.
    sent: ([f64; 3], (f32, f32)),
    reminder: u32,
    /// What it does goes out in the next tick, before its move, as the game's keys do.
    does: Vec<S>,
    dead: u32,
    servers: u32,
}

/// `CHECK_UUID`: the account the checking player says it has.
fn account() -> Option<u128> {
    let text = std::env::var("CHECK_UUID").ok()?;
    u128::from_str_radix(&text.replace('-', ""), 16).ok()
}

/// An online login. `CHECK_MOJANG=127.0.0.1:25575/UUID`: the stand-in for Mojang (`mojang.py`) hears
/// that this player, signed in as UUID, joins; without it nobody does, as with a cracked client.
fn log_in(c: &mut Connection, name: &str, hello: &login::Hello) -> Result<(), Fail> {
    let mut secret = [0u8; 16];
    crypto::random_bytes(&mut secret)?;
    if let Ok(mojang) = std::env::var("CHECK_MOJANG") {
        let (address, uuid) = mojang.split_once('/').ok_or("CHECK_MOJANG")?;
        let hash = crypto::server_hash(&hello.server_id, &secret, &hello.public_key);
        let mut http = std::net::TcpStream::connect(address)?;
        let ask = format!("GET /join?username={name}&serverId={hash}&id={uuid} HTTP/1.0\r\n\r\n");
        std::io::Write::write_all(&mut http, ask.as_bytes())?;
        std::io::Read::read_to_end(&mut http, &mut Vec::new())?;
    }
    let key = horizon_protocol::rsa::RsaPublicKey::from_der(&hello.public_key)?;
    let answer = login::Key {
        key: key.encrypt(&secret)?,
        challenge: key.encrypt(&hello.challenge)?,
    };
    c.send(&login::Serverbound::Key(answer).encode())?;
    c.enable_encryption(&secret);
    Ok(())
}

/// Who the checking player is; `CHECK_NAME` for several at once.
fn name() -> String {
    std::env::var("CHECK_NAME").unwrap_or_else(|_| "Tester".into())
}

impl Player {
    /// Joins a control port; `gives_up` ends it before the bot is its own.
    fn join(address: &str) -> Result<Self, Fail> {
        let client = Client::join(address, &name())?;
        client.world.lock().unwrap().playing = true;
        client.world.lock().unwrap().airborne = true;
        Ok(Self {
            client,
            next: Instant::now(),
            walking: false,
            input: 0,
            sequence: 0,
            sent: Default::default(),
            reminder: 0,
            does: Vec::new(),
            dead: 0,
            servers: 0,
        })
    }

    fn send(&mut self, packet: S) -> Result<(), Fail> {
        Ok(self.client.c.send(&packet.encode())?)
    }

    fn act(&mut self, packet: S) {
        self.does.push(packet);
    }

    fn tick(&mut self) -> Result<(), Fail> {
        // Reads till the tick is due.
        loop {
            let left = self.next.saturating_duration_since(Instant::now());
            if left < Duration::from_millis(1) {
                break;
            }
            self.client.c.reader.set_read_timeout(Some(left))?;
            match self.client.c.recv() {
                Ok((id, payload)) => self.client.take(id, &payload)?,
                Err(e) if e.is_timed_out() => {}
                Err(e) => return Err(e.into()),
            }
        }
        self.next = (self.next + Duration::from_millis(50)).max(Instant::now());
        let servers = self.client.world.lock().unwrap().servers;
        if std::mem::replace(&mut self.servers, servers) != servers {
            (self.input, self.sent, self.reminder) = Default::default();
            self.does.clear();
        }
        let (at, rotation, loads) = {
            let mut w = self.client.world.lock().unwrap();
            let column = ((w.at[0].floor() as i32) >> 4, (w.at[2].floor() as i32) >> 4);
            // LevelLoadTracker: a dead player waits for no chunks.
            let there = w.columns.contains_key(&column) || w.contents > 0 && w.health <= 0.0;
            let loads = !w.loaded && w.placed + w.moved > 0 && there;
            if !w.loaded && !loads {
                return Ok(());
            }
            w.loaded = true;
            let (sin, cos) = (w.rotation.0 as f64).to_radians().sin_cos();
            if self.walking {
                let step = if w.airborne { 0.0196 } else { 0.098 };
                w.speed[0] -= sin * step;
                w.speed[2] += cos * step;
            }
            let (dx, dz) = (w.speed[0], w.speed[2]);
            w.at[0] += dx;
            w.at[2] += dz;
            let friction = if std::mem::take(&mut w.airborne) {
                0.91
            } else {
                0.546
            };
            for axis in [0, 2] {
                w.speed[axis] *= friction;
                if w.speed[axis].abs() < 0.003 {
                    w.speed[axis] = 0.0;
                }
            }
            (w.at, w.rotation, loads)
        };
        if loads {
            self.send(S::PlayerLoaded(Empty))?;
        }
        // Dead: the Respawn button, a second later.
        let dead = {
            let w = self.client.world.lock().unwrap();
            w.contents > 0 && w.health <= 0.0
        };
        self.dead = if dead { self.dead + 1 } else { 0 };
        if self.dead == 20 {
            self.act(S::ClientCommand(play::ClientCommand { action: 0 }));
        }
        for packet in std::mem::take(&mut self.does) {
            self.send(packet)?;
        }
        let input = u8::from(self.walking);
        if input != self.input {
            self.input = input;
            self.send(S::PlayerInput(play::PlayerInput { flags: input }))?;
        }
        self.reminder += 1;
        let moved = distance(at, self.sent.0) > 2.0e-4 || self.reminder >= 20;
        let turned = rotation != self.sent.1;
        let [x, y, z] = at;
        let (yaw, pitch) = rotation;
        let flags = 1;
        if moved {
            (self.sent.0, self.reminder) = (at, 0);
        }
        self.sent.1 = rotation;
        match (moved, turned) {
            (true, true) => self.send(S::MovePlayerPosRot(play::MovePlayerPosRot {
                x,
                y,
                z,
                yaw,
                pitch,
                flags,
            }))?,
            (true, false) => {
                self.send(S::MovePlayerPos(play::MovePlayerPos { x, y, z, flags }))?;
            }
            (false, true) => {
                self.send(S::MovePlayerRot(play::MovePlayerRot { yaw, pitch, flags }))?
            }
            (false, false) => {}
        }
        self.send(S::ClientTickEnd(Empty))
    }

    fn ticks(&mut self, count: u32) -> Result<(), Fail> {
        for _ in 0..count {
            self.tick()?;
        }
        Ok(())
    }

    /// Ticks till `done`.
    fn till(&mut self, what: &str, done: impl Fn(&World) -> bool) -> Result<(), Fail> {
        for _ in 0..200 {
            if done(&self.client.world.lock().unwrap()) {
                return Ok(());
            }
            self.tick()?;
        }
        Err(format!("never: {what}").into())
    }

    /// Till the bot is its own: the host's second teleport.
    fn till_playing(&mut self) -> Result<(), Fail> {
        self.till("the bot handed over", |w| w.placed >= 2)
    }

    fn look(&mut self, to: [f64; 3]) {
        let mut w = self.client.world.lock().unwrap();
        let d = [to[0] - w.at[0], to[1] - w.at[1] - 1.62, to[2] - w.at[2]];
        w.rotation = (
            (-d[0]).atan2(d[2]).to_degrees() as f32,
            (-d[1])
                .atan2((d[0] * d[0] + d[2] * d[2]).sqrt())
                .to_degrees() as f32,
        );
    }

    fn next_sequence(&mut self) -> i32 {
        self.sequence += 1;
        self.sequence
    }

    fn use_on(&mut self, pos: [i32; 3], face: i32, cursor: [f32; 3]) -> Result<(), Fail> {
        self.look(std::array::from_fn(|i| pos[i] as f64 + cursor[i] as f64));
        self.ticks(2)?;
        let sequence = self.next_sequence();
        self.act(S::UseItemOn(play::UseItemOn {
            hand: 0,
            pos,
            face,
            cursor,
            inside: false,
            world_border: false,
            sequence,
        }));
        self.act(S::Punch(Empty));
        self.tick()
    }

    /// Breaks a block of dirt by hand.
    fn dig(&mut self, pos: [i32; 3], direction: u8) -> Result<(), Fail> {
        self.look(pos.map(|v| v as f64 + 0.5));
        self.ticks(2)?;
        for (action, ticks) in [(0, 16), (3, 1)] {
            let sequence = self.next_sequence();
            self.act(S::PlayerAction(play::PlayerAction {
                action,
                pos,
                direction,
                sequence,
            }));
            for _ in 0..ticks {
                self.act(S::Punch(Empty));
                self.tick()?;
            }
        }
        Ok(())
    }

    fn command(&mut self, command: &str) {
        self.act(S::ChatCommand(play::ChatCommand {
            command: command.into(),
        }));
    }

    /// To `home`, four blocks west and back.
    fn legs(&mut self, home: [f64; 3]) -> Result<(), Fail> {
        for to in [home, [home[0] - 4.0, home[1], home[2]], home] {
            for _ in 0..80 {
                let at = self.at();
                let far = distance([at[0], to[1], at[2]], to);
                if far < 0.25 {
                    break;
                }
                self.look([to[0], at[1] + 1.62, to[2]]);
                self.walking = far > 0.35;
                self.tick()?;
            }
            self.walking = false;
            self.ticks(6)?;
        }
        Ok(())
    }

    fn at(&self) -> [f64; 3] {
        self.client.world.lock().unwrap().at
    }
}

impl World {
    fn block(&self, [x, y, z]: [i32; 3]) -> Option<i32> {
        let section = self
            .columns
            .get(&(x >> 4, z >> 4))?
            .get(((y + 64) >> 4) as usize)?;
        Some(section[((y & 15) << 8 | (z & 15) << 4 | (x & 15)) as usize])
    }
}

/// What the server says the inventory is: asked for with a click on nothing in an old state.
fn servers_inventory(player: &mut Player) -> Result<Vec<Option<(i32, i32)>>, Fail> {
    let before = player.client.world.lock().unwrap().contents;
    player.act(S::ContainerClick(play::ContainerClick {
        container: 0,
        state: 32000,
        slot: -999,
        button: 0,
        input: 0,
        changed: Vec::new(),
        carried: None,
    }));
    player.act(S::ContainerClose(play::ContainerClose { container: 0 }));
    player.till("the server's inventory", |w| w.contents > before)?;
    Ok(player.client.world.lock().unwrap().inventory.clone())
}

/// `spot`: where the bot stands, on a floor of stone; two blocks south of it is a block of dirt,
/// two east a chest, and it holds dirt.
fn play(address: &str, bot: &str, console: &str, spot: &str, rounds: u32) -> Result<(), Fail> {
    let spot: Vec<i32> = spot.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let [x, y, z] = spot[..] else {
        return Err("X,Y,Z".into());
    };
    let home = [f64::from(x) + 0.5, f64::from(y), f64::from(z) + 0.5];
    let mut left: Option<[f64; 3]> = None;
    let mut chest = None;
    for round in 1..=rounds {
        // Every third time it gives up while joining, a little later each time.
        if round % 3 == 0 {
            let mut player = Player::join(address)?;
            let ticks = (round / 3 - 1) * 2;
            player.ticks(ticks)?;
            drop(player);
            println!("round {round}: gave up {ticks} ticks after the login");
            std::thread::sleep(Duration::from_millis(300));
            continue;
        }
        let started = Instant::now();
        let mut player = Player::join(address)?;
        player.till_playing()?;
        let took = started.elapsed().as_millis();
        let (at, told, moved) = {
            let w = player.client.world.lock().unwrap();
            (w.at, w.inventory.clone(), w.moved)
        };
        if let Some(left) = left
            && distance(at, left) > 0.6
        {
            return Err(format!("round {round}: left at {left:?}, back at {at:?}").into());
        }
        let has = servers_inventory(&mut player)?;
        if told != has {
            return Err(format!("round {round}: the bot thinks {told:?}, has {has:?}").into());
        }
        // Back to its spot, then along and back.
        player.legs(home)?;
        let dirt = [x, y, z + 2];
        player.dig(dirt, 2)?;
        player.till("the dirt broken", |w| w.block(dirt) == Some(0))?;
        player.use_on([x, y - 1, z + 2], 1, [0.5, 1.0, 0.5])?;
        player.till("the dirt placed", |w| w.block(dirt).is_some_and(|b| b != 0))?;
        player.use_on([x + 2, y, z], 4, [0.0, 0.5, 0.5])?;
        player.till("the chest open", |w| {
            w.window.is_some() && w.shown.len() == 63
        })?;
        player.ticks(4)?;
        let (window, stored) = {
            let w = player.client.world.lock().unwrap();
            (w.window.unwrap_or(0), w.shown[..27].to_vec())
        };
        if chest.as_ref().is_some_and(|before| *before != stored) {
            return Err(format!("round {round}: the chest has {stored:?}, not {chest:?}").into());
        }
        // A shift-click: the last stack that isn't in the hand into the chest, or the chest's back.
        let slot = if stored[0].is_some() {
            0
        } else {
            let w = player.client.world.lock().unwrap();
            let has = |slot: &usize| *slot != 54 && w.shown[*slot].is_some();
            (27..63).rev().find(has).ok_or("nothing to store")? as i16
        };
        player.act(S::ContainerClick(play::ContainerClick {
            container: window,
            state: 0,
            slot,
            button: 0,
            input: 1,
            changed: Vec::new(),
            carried: None,
        }));
        player.till("the stack moved", |w| w.shown[..27] != stored)?;
        player.ticks(2)?;
        chest = Some(player.client.world.lock().unwrap().shown[..27].to_vec());
        // Left open in some rounds: the host has to close it.
        if round % 4 != 1 {
            player.act(S::ContainerClose(play::ContainerClose {
                container: window,
            }));
        }
        player.act(S::Chat(play::Chat {
            message: format!("round {round} by hand"),
            timestamp: 0,
            salt: 0,
            signature: None,
            last_seen: play::LastSeenUpdate {
                offset: 0,
                acknowledged: [0; 3],
                checksum: 0,
            },
        }));
        player.command(&format!("me is played, round {round}"));
        // Requests the bot takes from its own when it works.
        for how in ["", "here "] {
            say(
                console,
                &format!("tellraw {bot} \"OurSeller sent you a teleport {how}request\""),
            )?;
        }
        player.ticks(20)?;
        let set_back = player.client.world.lock().unwrap().moved - moved;
        // It goes while walking, every other time.
        let walks = round % 2 == 0;
        player.look([home[0] - 9.0, home[1] + 1.62, home[2]]);
        player.walking = walks;
        player.ticks(12)?;
        left = Some(player.at());
        player.client.world.lock().unwrap().sound()?;
        let health = player.client.world.lock().unwrap().health;
        drop(player);
        println!(
            "round {round}: playing after {took} ms, {set_back} setbacks, health {health}, left {}",
            if walks { "while walking" } else { "standing" }
        );
        std::thread::sleep(Duration::from_millis(700));
        if set_back > 0 {
            return Err("the server moved the bot back".into());
        }
    }
    Ok(())
}

/// Takes a seller in the middle of its loop, in the walkway at X, Y: walks, breaks a chest, opens one.
fn farm(address: &str, spot: &str) -> Result<(), Fail> {
    let spot: Vec<i32> = spot.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let [x, y] = spot[..] else {
        return Err("X,Y".into());
    };
    let mut player = Player::join(address)?;
    player.till_playing()?;
    let from = player.at();
    let moved = player.client.world.lock().unwrap().moved;
    println!("playing at {from:?}");
    // Towards the middle of the storage, whose first chests are at z 7469.
    let ahead = if from[2] > 7497.0 { -3.0 } else { 3.0 };
    let to = [f64::from(x) + 0.5, from[1], from[2] + ahead];
    for _ in 0..60 {
        let at = player.at();
        let far = distance([at[0], to[1], at[2]], to);
        if far < 0.25 {
            break;
        }
        player.look([to[0], at[1] + 1.62, to[2]]);
        player.walking = far > 0.35;
        player.tick()?;
    }
    player.walking = false;
    player.ticks(10)?;
    let at = player.at();
    println!("walked to {at:?}, moved back {} times", player.client.world.lock().unwrap().moved - moved);
    let z = at[2].floor() as i32;
    let chest = [x - 1, y + 1, z];
    println!("chest there: {:?}", player.client.world.lock().unwrap().block(chest));
    player.dig(chest, 5)?;
    player.ticks(20)?;
    println!("after breaking it: {:?}", player.client.world.lock().unwrap().block(chest));
    let opened = player
        .use_on([x + 1, y + 1, z], 4, [0.0, 0.5, 0.5])
        .and_then(|()| player.till("the chest open", |w| w.window.is_some() && !w.shown.is_empty()));
    println!("opening: {opened:?}");
    player.act(S::Chat(play::Chat {
        message: "by hand from the farm".into(),
        timestamp: 0,
        salt: 0,
        signature: None,
        last_seen: play::LastSeenUpdate { offset: 0, acknowledged: [0; 3], checksum: 0 },
    }));
    player.ticks(20)?;
    println!("chunks it was given: {}", player.client.world.lock().unwrap().columns.len());
    let w = player.client.world.lock().unwrap();
    println!("in all moved back {} times; told {:?}", w.moved - moved, w.said);
    println!("{:?}", w.packets);
    Ok(())
}

/// Takes the bot and stands there; each command a second after the last. Says what it is told.
fn hold(address: &str, seconds: u32, commands: &[&str]) -> Result<(), Fail> {
    let mut player = Player::join(address)?;
    if std::env::var_os("CHECK_WATCH").is_none() {
        player.till_playing()?;
    }
    println!("playing at {:?}", player.at());
    for command in commands {
        if *command == "!go" {
            // To the host: use the account's new pass on this connection.
            let mut go = Writer::new();
            go.varint(ids::play::serverbound::CUSTOM_PAYLOAD);
            go.string("donut-bots:go");
            player.client.c.send(&go.data)?;
        } else if let Some(seconds) = command.strip_prefix("!wait ") {
            player.ticks(seconds.parse::<u32>()? * 20)?;
        } else {
            player.command(command);
        }
        player.ticks(20)?;
    }
    let result = player.ticks(seconds * 20);
    let w = player.client.world.lock().unwrap();
    println!(
        "came along {} times; at {:?} in {}, health {}, moved {} times; told {:?}",
        w.servers, w.at, w.dimension, w.health, w.moved, w.said
    );
    println!(
        "named in {} packets",
        NAMED.load(std::sync::atomic::Ordering::Relaxed)
    );
    w.sound()?;
    result
}

fn walk(server: &str, console: &str, spot: &str) -> Result<(), Fail> {
    let spot: Vec<f64> = spot.split(',').map(str::parse).collect::<Result<_, _>>()?;
    let home = [spot[0] + 0.5, spot[1], spot[2] + 0.5];
    let mut player = Player::join(server)?;
    player.ticks(20)?;
    let [x, y, z] = home;
    say(console, &format!("gamemode survival {}", name()))?;
    say(console, &format!("tp {} {x} {y} {z} 0 0", name()))?;
    player.ticks(60)?;
    for _ in 0..4 {
        player.legs(home)?;
        player.ticks(20)?;
    }
    println!("walked, at {:?}", player.at());
    Ok(())
}

fn round(address: &str, bots: u16, rounds: u32) -> Result<(), Fail> {
    let (host, port) = parse_address(address).ok_or("bad address")?;
    let mut times = Vec::new();
    for _ in 0..rounds {
        for bot in 0..bots {
            let started = Instant::now();
            let mut player = Player::join(&format!("{host}:{}", port + bot))?;
            player.till_playing()?;
            times.push(started.elapsed().as_millis());
            player.ticks(10)?;
            player.client.world.lock().unwrap().sound()?;
        }
    }
    times.sort_unstable();
    println!(
        "{} visits: playing after {} ms at the middle, {} ms at most",
        times.len(),
        times[times.len() / 2],
        times[times.len() - 1]
    );
    Ok(())
}

fn stall(view: &str, seconds: u64) -> Result<(), Fail> {
    let mut viewer = Client::join(view, "Stalled")?;
    viewer.run(Duration::from_secs(20), in_view)?;
    println!("joined; not reading for {seconds} s");
    std::thread::sleep(Duration::from_secs(seconds));
    let left = viewer.run(Duration::from_secs(20), |_| false);
    println!("afterwards: {left:?}");
    Ok(())
}

/// Sends BOT back and forth between the proxy's two servers while one client plays it and another
/// watches: both must come along each time, and the bot must do what the first one says.
fn moves(control: &str, view: &str, proxy: &str, bot: &str, rounds: u32) -> Result<(), Fail> {
    let (view, watched) = (view.to_owned(), bot.to_owned());
    let mut player = Player::join(control)?;
    player.till_playing()?;
    let watching = std::thread::spawn(move || -> Result<Vec<u128>, Fail> {
        let mut viewer = Client::join(&view, "Viewer")?;
        let mut times = Vec::new();
        for n in 0..=rounds {
            let there = |w: &World| {
                w.servers >= n
                    && in_view(w)
                    && w.named(&watched).is_some_and(|b| Some(b.0) == w.camera)
            };
            if !viewer.run(Duration::from_secs(30), there)? {
                return Err(format!("the viewer isn't in the bot's eyes on server {n}").into());
            }
            let w = viewer.world.lock().unwrap();
            times.extend(w.left.map(|left| left.elapsed().as_millis()));
            w.sound()?;
        }
        Ok(times)
    });
    let mut times = Vec::new();
    for n in 1..=rounds {
        let to = if n % 2 == 1 { "second" } else { "ac" };
        player.ticks(60)?;
        player.walking = true;
        let from = player.client.world.lock().unwrap().biomes;
        say(proxy, &format!("send {bot} {to}"))?;
        player.till("the next server", |w| w.servers >= n)?;
        player.walking = false;
        player.till_playing()?;
        let (took, biomes) = {
            let w = player.client.world.lock().unwrap();
            (
                w.left.map_or(0, |left| left.elapsed().as_millis()),
                w.biomes,
            )
        };
        times.push(took);
        if biomes == from {
            return Err("the new server's registries are the old one's".into());
        }
        let line = format!("on {to} {n}");
        player.ticks(5)?;
        player.command(&format!("me is {line}"));
        player.till("its words", |w| w.said.iter().any(|s| s.contains(&line)))?;
        let from = player.at();
        player.legs([from[0] - 1.0, from[1], from[2]])?;
        player.client.world.lock().unwrap().sound()?;
        println!(
            "ok   {n}: on {to} after {took} ms, moved by its server {} times",
            player.client.world.lock().unwrap().moved
        );
    }
    println!("played after {times:?} ms");
    println!(
        "watched after {:?} ms",
        watching.join().map_err(|_| "the viewer panicked")??
    );
    Ok(())
}

/// Joins again and again as the bot is sent to its other server, a little later each time.
fn joining(address: &str, proxy: &str, bot: &str, rounds: u32) -> Result<(), Fail> {
    let watches = std::env::var_os("CHECK_WATCH").is_some();
    let mut followed = 0;
    for n in 0..rounds {
        let to = if n % 2 == 0 { "second" } else { "ac" };
        let late = Duration::from_millis(u64::from(n) * 600 / u64::from(rounds));
        let (proxy, order) = (proxy.to_owned(), format!("send {bot} {to}"));
        let sending = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            say(&proxy, &order)
        });
        std::thread::sleep(late);
        let started = Instant::now();
        let servers = if watches {
            let mut viewer = Client::join(address, "Viewer")?;
            if !viewer.run(Duration::from_secs(20), in_view)? {
                return Err(format!("round {n}: never saw the bot").into());
            }
            viewer.run(Duration::from_millis(1500), |_| false)?;
            if !viewer.run(Duration::from_secs(20), in_view)? {
                return Err(format!("round {n}: lost the bot").into());
            }
            let w = viewer.world.lock().unwrap();
            w.sound()?;
            w.servers
        } else {
            let mut player = Player::join(address)?;
            player.till_playing()?;
            player.ticks(30)?;
            player.till_playing()?;
            let line = format!("round {n}");
            player.command(&format!("me is in {line}"));
            player.till("its words", |w| w.said.iter().any(|s| s.contains(&line)))?;
            let w = player.client.world.lock().unwrap();
            w.sound()?;
            w.servers
        };
        sending.join().map_err(|_| "sending")??;
        followed += servers;
        println!(
            "ok   {n}: joined {} ms into it, came along {servers} times, done after {} ms",
            late.as_millis() as i64 - 300,
            started.elapsed().as_millis()
        );
    }
    println!("{rounds} joins, {followed} of them came along");
    Ok(())
}

/// Watches the bot, wherever it goes.
fn stay(view: &str, seconds: u64) -> Result<(), Fail> {
    let mut viewer = Client::join(view, "Viewer")?;
    viewer.run(Duration::from_secs(seconds), |_| false)?;
    let sees = viewer.run(Duration::from_secs(5), in_view)?;
    let w = viewer.world.lock().unwrap();
    println!("sees the bot: {sees}; came along {} times", w.servers);
    w.sound()
}

/// Leaves as soon as the bot is on its way to another server.
fn desert(control: &str, proxy: &str, bot: &str, to: &str) -> Result<(), Fail> {
    let mut player = Player::join(control)?;
    player.till_playing()?;
    player.ticks(20)?;
    say(proxy, &format!("send {bot} {to}"))?;
    let c = &mut player.client;
    c.c.reader.set_read_timeout(Some(Duration::from_secs(10)))?;
    loop {
        let (id, payload) = c.c.recv()?;
        if matches!(C::decode(id, &payload), Ok(C::StartConfiguration(_))) {
            println!("left");
            return Ok(());
        }
    }
}

fn main() -> Result<(), Fail> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args[..] {
        ["compare", view, server, bot, console, seconds] => {
            compare(view, server, bot, console, seconds.parse()?)
        }
        ["joins", view, count] => joins(view, count.parse()?),
        ["control", view] => control(view),
        ["play", control, bot, console, spot, rounds] => {
            play(control, bot, console, spot, rounds.parse()?)
        }
        ["walk", server, console, spot] => walk(server, console, spot),
        ["hold", control, seconds, ref commands @ ..] => hold(control, seconds.parse()?, commands),
        ["farm", control, spot] => farm(control, spot),
        ["round", control, bots, rounds] => round(control, bots.parse()?, rounds.parse()?),
        ["moves", control, view, proxy, bot, rounds] => {
            moves(control, view, proxy, bot, rounds.parse()?)
        }
        ["joining", address, proxy, bot, rounds] => joining(address, proxy, bot, rounds.parse()?),
        ["stay", view, seconds] => stay(view, seconds.parse()?),
        ["desert", control, proxy, bot, to] => desert(control, proxy, bot, to),
        ["stall", view, seconds] => stall(view, seconds.parse()?),
        _ => Err("see the top of this file for its uses".into()),
    }
}
