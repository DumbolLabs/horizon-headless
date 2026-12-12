//! `--headless` (#4951): a client with no display, no window and no renderer.
//!
//! winit's event loop needs a display server even when no window is shown, so a headless game
//! runs this loop instead. Each step is what winit's `about_to_wait` does (`Game::idle`: stop
//! requests, the closing save, world entry, the control socket), and `idle` runs the frame
//! (the client tick, nothing drawn) through the same `RedrawRequested` path a window's game
//! takes. Input comes only from the control socket (`horizon-ctl`), as synthetic window events.

use super::Game;
use super::event_loop::EventLoopCtl;
use horizon_client::seats::{End, Report};
use std::{
    cell::Cell,
    collections::HashMap,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use winit::event_loop::ControlFlow;

/// Time between headless steps whose frame didn't run (the step returned before it). The client
/// ticks at 20 Hz whatever the frame rate (a frame runs the ticks its elapsed time owes), so one
/// step per tick does all the work there is without spending a core on frames nobody sees.
const FRAME: Duration = Duration::from_millis(50);

/// Where in a tick the next frame lands: half way between two tick boundaries. A frame every
/// 50 ms keeps its place in the tick but for how late each sleep wakes, and those late wakes
/// add up: the frames creep across a tick boundary every half a minute or so, and at each
/// crossing one frame runs no tick and the next runs two, their packets reaching the server
/// together (Intave's and Matrix's timer checks flag each such pair). Aimed afresh each frame
/// half way between boundaries, late wakes don't add up and jitter up to 25 ms still runs
/// exactly one tick.
const LAND_AT: f32 = 0.5;

/// The loop's side of `EventLoopCtl`: what the game asked for during a step.
struct HeadlessLoop {
    exit: Cell<bool>,
    flow: Cell<ControlFlow>,
}

impl EventLoopCtl for HeadlessLoop {
    fn exit(&self) {
        self.exit.set(true);
    }
    fn set_control_flow(&self, flow: ControlFlow) {
        self.flow.set(flow);
    }
}

/// The step's frame, as the clock saw it: when it measured its elapsed time, the part of a tick
/// left over after the ticks it ran, and how long a tick lasts.
#[derive(Clone, Copy)]
struct Frame {
    measured: Instant,
    residual: f32,
    tick: Duration,
}

impl Frame {
    /// When the clock is `LAND_AT` of the way through the tick after the one in progress: past
    /// exactly one boundary, whatever the residual (between half a tick and a tick and a half
    /// from the measurement).
    fn next_landing(self) -> Instant {
        let residual = if self.residual.is_finite() {
            self.residual.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self.measured + self.tick.mul_f32(1.0 + LAND_AT - residual)
    }
}

impl HeadlessLoop {
    /// When the step that started at `started` wants the next one: at the time the game asked
    /// for (`WaitUntil`, as the closing save's polls do), else half way into the next tick when
    /// the step ran a frame, else one frame later.
    fn next_step(&self, started: Instant, frame: Option<Frame>) -> Instant {
        match self.flow.get() {
            ControlFlow::WaitUntil(at) => at,
            ControlFlow::Poll | ControlFlow::Wait => match frame {
                Some(frame) => frame.next_landing(),
                None => started + FRAME,
            },
        }
    }
}

impl Game<'_> {
    /// Runs the game until it asks to stop (`horizon-ctl quit`, a signal, an error), then
    /// saves as a window's game does when its loop ends.
    pub(super) fn run_headless(&mut self) {
        let ctl = HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(ControlFlow::Poll),
        };
        self.previous = Instant::now();
        while !ctl.exit.get() {
            if let Some(wait) = self
                .headless_step(&ctl)
                .checked_duration_since(Instant::now())
            {
                std::thread::sleep(wait);
            }
        }
        self.shut_down();
    }

    /// One step of the headless loop (`Game::idle`, which runs the frame when one is due), and
    /// when the next one should start.
    fn headless_step(&mut self, ctl: &HeadlessLoop) -> Instant {
        let started = Instant::now();
        ctl.flow.set(ControlFlow::Poll);
        self.idle(ctl);
        // The frame sets `previous` to the time it measured from; an earlier one means this
        // step returned before its frame.
        let frame = (self.previous >= started).then(|| Frame {
            measured: self.previous,
            residual: self.clock.window_fraction(),
            tick: Duration::from_secs_f32(self.tick_target_millis().max(1.0) / 1000.0),
        });
        ctl.next_step(started, frame)
    }
}

/// `HORIZON_BOTS=N`: N players in this one headless process, each its own `Game` with its own
/// connection, all sharing the game's data (`Resources`, the packs) as splitscreen's players do.
/// 1 (or unset): the ordinary headless client.
fn headless_bots() -> usize {
    env_number("HORIZON_BOTS", 1).max(1)
}

impl Game<'_> {
    /// The players this headless process runs: one a `--session-stdin` line when there are
    /// several lines, else `HORIZON_BOTS`.
    pub(super) fn headless_players(&self) -> usize {
        match self.options.stdin_bots.len() {
            0 => headless_bots(),
            more => more + 1,
        }
    }
}

/// A number from the environment, else `default`.
fn env_number(key: &str, default: usize) -> usize {
    std::env::var(key)
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(default)
}

/// How often each bots' loop logs its stats line (`bots:`).
const STATS_EVERY: Duration = Duration::from_secs(10);

/// A step that starts this much after its time may run two ticks in one frame (it lands past
/// the next tick boundary, `LAND_AT`): the stats count them as late.
const LATE: Duration = Duration::from_millis(25);

/// The longest a bot thread with nothing due waits before it looks for new players again.
const IDLE_WAIT: Duration = Duration::from_millis(100);

/// A player after the first, in the loop of the thread that started it.
struct Bot {
    game: Box<Game<'static>>,
    ctl: HeadlessLoop,
    /// When its next step is due.
    due: Instant,
    /// Its seat (`horizon_hooks::seat`), kept while it plays: crates index per-player state by it.
    seat: usize,
    /// Its buttons and focus targets while another player's turn runs (`widgets::take`).
    widgets: horizon_client::widgets::Saved,
    /// Its own `options.txt`.
    options: std::path::PathBuf,
    name: String,
    /// Whether it was last seen in its world (logged when that changes).
    in_world: bool,
    /// Its own proxy, put in place for its turns (`Socks5::set_thread`).
    proxy: Option<horizon_protocol::connection::Socks5>,
}

/// Where a bots' loop spent its time since its last stats line.
#[derive(Default)]
struct Timing {
    steps: u64,
    busy: Duration,
    worst_step: Duration,
    late: u64,
    worst_late: Duration,
}

impl Timing {
    fn add(&mut self, late: Duration, cost: Duration) {
        self.steps += 1;
        self.busy += cost;
        self.worst_step = self.worst_step.max(cost);
        self.worst_late = self.worst_late.max(late);
        if late > LATE {
            self.late += 1;
        }
    }
}

/// Whose turn it is on this thread (0 = none of the bots: the first player on the main thread,
/// nobody on another; `i` = `bots[i - 1]`), and turn 0's widgets while a bot's turn runs. As
/// splitscreen's `Split::turn`: each player's widgets, options file and seat are put in place
/// before its game runs. They are this thread's own (thread-locals), so each bot thread keeps
/// its own turns.
struct Turns {
    current: usize,
    first_widgets: horizon_client::widgets::Saved,
    /// Turn 0's proxy: the first player's own on the main thread, none on a bot thread.
    first_proxy: Option<horizon_protocol::connection::Socks5>,
}

impl Turns {
    fn to(&mut self, i: usize, bots: &mut [Bot]) {
        if i == self.current {
            return;
        }
        let saved = horizon_client::widgets::take();
        match self.current {
            0 => self.first_widgets = saved,
            t => {
                if let Some(b) = bots.get_mut(t - 1) {
                    b.widgets = saved;
                }
            }
        }
        let (next, options, seat, proxy) = match i {
            0 => (
                std::mem::take(&mut self.first_widgets),
                None,
                0,
                self.first_proxy.clone(),
            ),
            _ => {
                let b = &mut bots[i - 1];
                (
                    std::mem::take(&mut b.widgets),
                    Some(b.options.clone()),
                    b.seat,
                    b.proxy.clone(),
                )
            }
        };
        horizon_client::widgets::put(next);
        super::split::set_options_path(options);
        horizon_hooks::engine::set_seat(seat);
        horizon_protocol::connection::Socks5::set_thread(proxy);
        self.current = i;
    }

    /// Turn 0 in place again after a panic in turn `current`: that player's widgets, options
    /// file, seat and proxy are dropped, not saved (the player goes with them).
    fn reset(&mut self) {
        drop(horizon_client::widgets::take());
        horizon_client::widgets::put(std::mem::take(&mut self.first_widgets));
        super::split::set_options_path(None);
        horizon_hooks::engine::set_seat(0);
        horizon_protocol::connection::Socks5::set_thread(self.first_proxy.clone());
        self.current = 0;
    }
}

/// The process's resident memory in megabytes, when the platform says.
fn resident_mb() -> Option<u64> {
    horizon_threads::process_memory::resident_bytes().map(|b| b >> 20)
}

/// Everything a thread needs to start a bot, copied from the first game on the main thread
/// (`Game::bot_spec`) and handed to the thread that will run it: a game is made, runs and ends
/// on one thread.
struct BotSpec {
    res: &'static std::sync::Arc<super::Resources>,
    pack: super::PackResources,
    settings: horizon_client::settings::Settings,
    options: super::Options,
    vanilla_root: std::path::PathBuf,
    world_renderer_ready: bool,
    address: String,
    name: String,
    seat: usize,
    options_file: std::path::PathBuf,
    /// Its own account (`--session-stdin`'s line), else it joins offline under `name`.
    session: Option<std::sync::Arc<horizon_client::auth::AuthSession>>,
    /// Its own proxy, else `HORIZON_SOCKS5`'s.
    proxy: Option<horizon_protocol::connection::Socks5>,
}

impl BotSpec {
    /// The bot's game, joining its server: started as splitscreen starts a player's
    /// (`Split::start_guest`), with no window, renderer or sound, in its own seat with its own
    /// options file, so the crates' stores load into it. Call it with turn 0 in place
    /// (`Turns::to(0)`); it is in place again after.
    fn start(self) -> horizon_client::Result<Bot> {
        let BotSpec {
            res,
            pack,
            settings,
            options,
            vanilla_root,
            world_renderer_ready,
            address,
            name,
            seat,
            options_file,
            session,
            proxy,
        } = self;
        let rss0 = resident_mb();
        // As the first game's headless load: the font only (a full GUI atlas is ~90 MB a player,
        // and nothing is drawn).
        let gui = super::UiResources::server(&pack.source)?;
        let prepared = super::GameCpuResources::load(
            &horizon_assets::resource_source::ResourceRoot::new(
                options.resources.clone(),
                super::packs::cache_dir(),
                pack.source.clone(),
            ),
            None,
        )?;
        let audio = super::Audio::silent(&pack.source);
        // Its turn while it starts and joins, then turn 0's again.
        let first = horizon_client::widgets::take();
        super::split::set_options_path(Some(options_file.clone()));
        horizon_hooks::engine::set_seat(seat);
        let first_proxy = horizon_protocol::connection::Socks5::thread();
        horizon_protocol::connection::Socks5::set_thread(proxy.clone());
        // A panic while it starts ends only its start: turn 0 comes back below either way.
        let started = horizon_client::crash::contain(|| -> horizon_client::Result<Box<Game<'static>>> {
            let mut game = match super::start_game(
                res,
                pack,
                gui,
                options,
                None,
                audio,
                vanilla_root,
                Instant::now(),
                None,
                Some(settings),
                Some(prepared),
                Vec::new(),
                None,
            )? {
                Some(game) => Box::new(game),
                None => return Err("the player's game did not start".into()),
            };
            // A game takes its thread's mod phase. The main thread's is World by now; a bot
            // thread's first game starts at Setup, and a splitscreen player skips the client
            // start that leaves it: through Config to World, as the integrated server's thread
            // takes its game.
            if matches!(
                mod_api::__private::current_phase(),
                mod_api::__private::ModPhase::Setup
            ) {
                game.mod_phase
                    .advance(mod_api::__private::ModPhase::Config)?;
                game.mod_phase
                    .advance(mod_api::__private::ModPhase::World)?;
            }
            game.keyboard_mouse = false;
            game.world_renderer_ready = world_renderer_ready;
            game.pad.feed = Some(horizon_client::gamepad::PadState::default());
            game.apply_settings();
            game.previous = Instant::now();
            // Its own account, as a splitscreen player's (`Game::auth`).
            game.split_auth = session;
            game.connect_server(&address, &name)?;
            Ok(game)
        })
        .unwrap_or_else(|panic| Err(format!("its game panicked while starting: {panic}").into()));
        let widgets = horizon_client::widgets::take();
        horizon_client::widgets::put(first);
        super::split::set_options_path(None);
        horizon_hooks::engine::set_seat(0);
        horizon_protocol::connection::Socks5::set_thread(first_proxy);
        let game = started?;
        log::info!(
            "bots: {name} started (seat {seat}), {:?} -> {:?} MB",
            rss0,
            resident_mb()
        );
        Ok(Bot {
            game,
            ctl: HeadlessLoop {
                exit: Cell::new(false),
                flow: Cell::new(ControlFlow::Poll),
            },
            due: Instant::now(),
            seat,
            widgets,
            options: options_file,
            name,
            in_world: false,
            proxy,
        })
    }
}

/// The bots one thread runs, in turns, each on its own tick clock: whichever's step is due
/// next runs, so their ticks spread over the 50 ms.
struct Group {
    /// `bots` on the main thread, `bots[N]` on bot thread N.
    label: String,
    bots: Vec<Bot>,
    turns: Turns,
    timing: Timing,
    stats_at: Instant,
    /// How many players it runs, for placing new ones (`run_headless_bots`).
    load: std::sync::Arc<AtomicUsize>,
    /// Where its players' starts and ends go, when the embedding program asked
    /// (`horizon_client::seats`).
    reports: Option<Sender<Report>>,
}

impl Group {
    fn new(
        label: String,
        load: std::sync::Arc<AtomicUsize>,
        reports: Option<Sender<Report>>,
    ) -> Self {
        Self {
            label,
            bots: Vec::new(),
            turns: Turns {
                current: 0,
                first_widgets: Default::default(),
                first_proxy: horizon_protocol::connection::Socks5::thread(),
            },
            timing: Timing::default(),
            stats_at: Instant::now() + STATS_EVERY,
            load,
            reports,
        }
    }

    fn report(&self, report: Report) {
        if let Some(reports) = &self.reports {
            let _ = reports.send(report);
        }
    }

    /// Drops a player's game, with turn 0 in place, and reports why it ended.
    fn end(&mut self, k: usize, why: End) {
        let bot = self.bots.remove(k);
        self.load.fetch_sub(1, Ordering::Relaxed);
        let (seat, name) = (bot.seat, bot.name.clone());
        if let Err(panic) = horizon_client::crash::contain(move || drop(bot)) {
            log::warn!("{}: {name}'s game panicked while it was dropped: {panic}", self.label);
        }
        self.report(Report::Ended { seat, why });
    }

    /// Takes the player in `seat` off its server and ends its game (`seats::Seats::remove`).
    fn remove(&mut self, seat: usize) {
        let Some(k) = self.bots.iter().position(|b| b.seat == seat) else {
            return;
        };
        self.turns.to(k + 1, &mut self.bots);
        let b = &mut self.bots[k];
        let name = b.name.clone();
        let left = horizon_client::crash::contain(|| {
            if b.game.remote.is_some() {
                b.game.leave_server(None)
            } else {
                Ok(())
            }
        });
        match left {
            Ok(Ok(())) => self.turns.to(0, &mut self.bots),
            Ok(Err(e)) => {
                log::warn!("{}: {name} didn't leave its server cleanly: {e}", self.label);
                self.turns.to(0, &mut self.bots);
            }
            Err(_) => self.turns.reset(),
        }
        log::info!("{}: {name} removed", self.label);
        self.end(k, End::Removed);
    }

    /// Start a bot on this thread and run it from now on. `place` counted it in `load` already:
    /// one that doesn't start is taken off again.
    fn add(&mut self, spec: BotSpec) {
        self.turns.to(0, &mut self.bots);
        let (name, seat, started) = (spec.name.clone(), spec.seat, Instant::now());
        if self.bots.iter().any(|b| b.seat == seat) {
            self.load.fetch_sub(1, Ordering::Relaxed);
            let why = format!("seat {seat} is taken");
            log::warn!("{}: {name} did not start: {why}", self.label);
            return self.report(Report::Ended { seat, why: End::NotStarted(why) });
        }
        let result = horizon_client::crash::contain(|| spec.start())
            .unwrap_or_else(|panic| Err(format!("panicked: {panic}").into()));
        match result {
            Ok(bot) => {
                log::info!(
                    "{}: {name} joining, started in {} ms",
                    self.label,
                    started.elapsed().as_millis()
                );
                self.bots.push(bot);
                self.report(Report::Started { seat });
            }
            Err(e) => {
                self.load.fetch_sub(1, Ordering::Relaxed);
                log::warn!("{}: {name} did not start: {e}", self.label);
                self.report(Report::Ended { seat, why: End::NotStarted(e.to_string()) });
            }
        }
    }

    /// The bot whose step is due first (its index), and when.
    fn next_due(&self) -> Option<(usize, Instant)> {
        self.bots
            .iter()
            .enumerate()
            .map(|(k, b)| (k, b.due))
            .min_by_key(|(_, at)| *at)
    }

    /// Run `bots[k]`'s step, due at `at`.
    fn run(&mut self, k: usize, at: Instant) {
        self.turns.to(k + 1, &mut self.bots);
        let now = Instant::now();
        let b = &mut self.bots[k];
        // A panic in its game or in a mod's hook for it ends this player only.
        let step = horizon_client::crash::contain(|| b.game.headless_step(&b.ctl));
        self.timing
            .add(now.saturating_duration_since(at), now.elapsed());
        let b = &mut self.bots[k];
        match step {
            Ok(due) => b.due = due,
            Err(panic) => {
                log::error!("{}: {} crashed: {panic}", self.label, b.name);
                self.turns.reset();
                return self.end(k, End::Crashed(panic));
            }
        }
        if b.ctl.exit.get() {
            log::warn!("{}: {} stopped", self.label, b.name);
            self.turns.to(0, &mut self.bots);
            return self.end(k, End::Stopped);
        }
        let in_world = b.game.title.is_none() && b.game.remote.is_some();
        if in_world != b.in_world {
            b.in_world = in_world;
            let what = if in_world {
                "is in its world"
            } else {
                "left its world"
            };
            log::info!("{}: {} {what}", self.label, b.name);
        }
    }

    /// The stats line when it is due: how many are in their worlds (`first`: whether the main
    /// thread's first player is, counted with them), the process's memory, and this thread's
    /// timings.
    fn stats(&mut self, first: Option<bool>) {
        if Instant::now() < self.stats_at {
            return;
        }
        let in_world =
            self.bots.iter().filter(|b| b.in_world).count() + usize::from(first == Some(true));
        let players = self.bots.len() + usize::from(first.is_some());
        let t = std::mem::take(&mut self.timing);
        let busy = t.busy.as_secs_f64() / STATS_EVERY.as_secs_f64() * 100.0;
        log::info!(
            "{}: {in_world}/{players} in world, resident {:?} MB, {} steps, busy {busy:.1}% of the thread, step mean {} us worst {} ms, late {} worst {} ms",
            self.label,
            resident_mb(),
            t.steps,
            t.busy
                .as_micros()
                .checked_div(u128::from(t.steps))
                .unwrap_or(0),
            t.worst_step.as_millis(),
            t.late,
            t.worst_late.as_millis(),
        );
        self.stats_at = Instant::now() + STATS_EVERY;
    }
}

/// What the main thread asks of a bot thread.
enum ToThread {
    Add(BotSpec),
    Remove(usize),
}

/// Bot thread `n`'s loop: it starts the bots the main thread hands it and runs them until the
/// main thread stops (`stop`, or its sender goes).
fn bot_thread(
    n: usize,
    bots: std::sync::mpsc::Receiver<ToThread>,
    load: std::sync::Arc<AtomicUsize>,
    stop: std::sync::Arc<AtomicBool>,
    reports: Option<Sender<Report>>,
) {
    horizon_threads::favour_current();
    let mut group = Group::new(format!("bots[{n}]"), load, reports);
    while !stop.load(Ordering::Relaxed) {
        let wait = group.next_due().map_or(IDLE_WAIT, |(_, at)| {
            at.saturating_duration_since(Instant::now()).min(IDLE_WAIT)
        });
        match bots.recv_timeout(wait) {
            Ok(ToThread::Add(spec)) => {
                group.add(spec);
                continue;
            }
            Ok(ToThread::Remove(seat)) => {
                group.remove(seat);
                continue;
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Some((k, at)) = group.next_due()
            && Instant::now() >= at
        {
            group.run(k, at);
        }
        group.stats(None);
    }
    group.turns.to(0, &mut group.bots);
}

/// Starts bot threads 1 to `count - 1` (the main thread is the first).
fn spawn_bot_threads(
    count: usize,
    reports: Option<Sender<Report>>,
) -> (Vec<BotThread>, std::sync::Arc<AtomicBool>) {
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();
    for n in 1..count {
        let (send, receive) = std::sync::mpsc::channel();
        let load = std::sync::Arc::new(AtomicUsize::new(0));
        let (thread_load, thread_stop, reports) = (load.clone(), stop.clone(), reports.clone());
        match std::thread::Builder::new()
            .name(format!("Bots {n}"))
            // As the integrated server's thread: room for a game and a mod's guest stack.
            .stack_size(horizon_guest_stack::GUEST_STACK_BYTES + horizon_guest_stack::HOST_HEADROOM)
            .spawn(move || bot_thread(n, receive, thread_load, thread_stop, reports))
        {
            Ok(handle) => threads.push(BotThread {
                bots: send,
                load,
                handle,
            }),
            Err(e) => log::warn!("bots: no bot thread {n} ({e})"),
        }
    }
    (threads, stop)
}

fn stop_bot_threads(threads: Vec<BotThread>, stop: &AtomicBool) {
    stop.store(true, Ordering::Relaxed);
    for t in threads {
        drop(t.bots);
        let _ = t.handle.join();
    }
}

/// Starts `spec` on the thread with the fewest players (the main thread's `group` first among
/// equals); returns which (0: the main thread). The player counts on its thread from here, before
/// the thread has started it, so a burst of players placed at once spreads over the threads.
fn place(group: &mut Group, threads: &[BotThread], spec: BotSpec) -> usize {
    let fewest = threads
        .iter()
        .enumerate()
        .map(|(k, t)| (k + 1, t.load.load(Ordering::Relaxed)))
        .fold((0, group.load.load(Ordering::Relaxed)), |best, t| {
            if t.1 < best.1 { t } else { best }
        });
    match fewest.0 {
        0 => {
            group.load.fetch_add(1, Ordering::Relaxed);
            group.add(spec);
        }
        n => {
            let thread = &threads[n - 1];
            thread.load.fetch_add(1, Ordering::Relaxed);
            if let Err(e) = thread.bots.send(ToThread::Add(spec)) {
                thread.load.fetch_sub(1, Ordering::Relaxed);
                log::warn!("bots: bot thread {n} is gone: {e}");
            }
        }
    }
    fewest.0
}

/// A bot thread as the main thread sees it.
struct BotThread {
    bots: std::sync::mpsc::Sender<ToThread>,
    load: std::sync::Arc<AtomicUsize>,
    handle: std::thread::JoinHandle<()>,
}

impl Game<'_> {
    /// `HORIZON_BOTS=N` with `--server`: this game and N-1 more join the server, one every
    /// `HORIZON_BOTS_STAGGER_MS` (5000 by default), named after this one's name with their
    /// number (`Tester`, `Tester2`, `Tester3`...), offline. With several `--session-stdin` lines
    /// instead, one player a line: each its own account (or offline name) and its own proxy,
    /// in seat order (the first line is this game, seat 0). `HORIZON_BOT_THREADS=T` (1 by default) runs
    /// them on T threads: this one and T-1 bot threads, each new bot going to the thread with
    /// the fewest players, where it starts and stays. Runs until this game stops (a signal,
    /// `horizon-ctl quit`); a bot that leaves its server stays, on its title, and is logged.
    /// Every `STATS_EVERY` each thread logs how many of its players are in their worlds, the
    /// process's memory and its timings (`bots:`, `bots[N]:`).
    pub(super) fn run_headless_bots(&mut self, count: usize) {
        let Some(address) = self.options.server.clone() else {
            log::warn!("Horizon: HORIZON_BOTS needs --server; running one player");
            return self.run_headless();
        };
        let stagger = Duration::from_millis(env_number("HORIZON_BOTS_STAGGER_MS", 5000) as u64);
        let thread_count = env_number("HORIZON_BOT_THREADS", 1).clamp(1, count);
        let base = self.options.player_name();
        // The other games borrow this one's resources for the process's lifetime: one copy.
        let res: &'static std::sync::Arc<super::Resources> = Box::leak(Box::new(self.res.clone()));
        let (threads, stop) = spawn_bot_threads(thread_count, None);
        let ctl = HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(ControlFlow::Poll),
        };
        self.previous = Instant::now();
        let mut due = Instant::now();
        // This thread's own bots; its load counts this game too.
        let mut group = Group::new("bots".into(), std::sync::Arc::new(AtomicUsize::new(1)), None);
        let mut joined = 1;
        let mut next_join = Instant::now() + stagger;
        log::info!(
            "bots: {count} players on {address} on {} threads, one every {} ms; resident {:?} MB",
            threads.len() + 1,
            stagger.as_millis(),
            resident_mb()
        );
        while !ctl.exit.get() {
            if joined < count && Instant::now() >= next_join {
                let seat = joined;
                joined += 1;
                match self.bot_spec(res, seat, &base, &address) {
                    Ok(spec) => {
                        place(&mut group, &threads, spec);
                    }
                    Err(e) => log::warn!("bots: player {} did not start: {e}", seat + 1),
                }
                next_join = Instant::now() + stagger;
            }
            // This game's step or this thread's bots', whichever is due first.
            let (k, at) = match group.next_due() {
                Some((k, at)) if at < due => (Some(k), at),
                _ => (None, due),
            };
            let wake = if joined < count {
                at.min(next_join)
            } else {
                at
            };
            if let Some(wait) = wake.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait);
            }
            if Instant::now() < at {
                // Woken for the next join.
                continue;
            }
            match k {
                Some(k) => group.run(k, at),
                None => {
                    group.turns.to(0, &mut group.bots);
                    let now = Instant::now();
                    due = self.headless_step(&ctl);
                    group
                        .timing
                        .add(now.saturating_duration_since(at), now.elapsed());
                }
            }
            group.stats(Some(self.title.is_none() && self.remote.is_some()));
        }
        stop_bot_threads(threads, &stop);
        group.turns.to(0, &mut group.bots);
        drop(group);
        self.shut_down();
    }

    /// `horizon_client::seats` installed: no player from the command line. This game stays on
    /// its title (seat 0) and every player comes from the embedding program, which adds and
    /// removes them as it runs, on this thread and `HORIZON_BOT_THREADS - 1` bot threads (the
    /// one with the fewest players takes the next). Runs until this game stops.
    pub(super) fn run_headless_seats(&mut self) {
        let Some(seats) = horizon_client::seats::take() else {
            return self.run_headless();
        };
        let thread_count = env_number("HORIZON_BOT_THREADS", 1).max(1);
        // The players' games borrow this one's resources for the process's lifetime: one copy.
        let res: &'static std::sync::Arc<super::Resources> = Box::leak(Box::new(self.res.clone()));
        let (threads, stop) = spawn_bot_threads(thread_count, Some(seats.reports.clone()));
        let ctl = HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(ControlFlow::Poll),
        };
        self.previous = Instant::now();
        let mut due = Instant::now();
        let mut group = Group::new(
            "bots".into(),
            std::sync::Arc::new(AtomicUsize::new(1)),
            Some(seats.reports.clone()),
        );
        // Which thread each seat went to (0: this one).
        let mut placed: HashMap<usize, usize> = HashMap::new();
        log::info!(
            "seats: waiting for players, {} threads; resident {:?} MB",
            threads.len() + 1,
            resident_mb()
        );
        while !ctl.exit.get() {
            while let Ok(request) = seats.requests.try_recv() {
                match request {
                    horizon_client::seats::Request::Add(player) => {
                        let seat = player.seat;
                        if seat == 0 {
                            let why = End::NotStarted("seat 0 is this process's own game".into());
                            let _ = seats.reports.send(Report::Ended { seat, why });
                            continue;
                        }
                        match self.seat_spec(res, player) {
                            Ok(spec) => {
                                placed.insert(seat, place(&mut group, &threads, spec));
                            }
                            Err(e) => {
                                let why = End::NotStarted(e.to_string());
                                let _ = seats.reports.send(Report::Ended { seat, why });
                            }
                        }
                    }
                    horizon_client::seats::Request::Remove(seat) => match placed.remove(&seat) {
                        Some(0) => group.remove(seat),
                        Some(n) => {
                            let _ = threads[n - 1].bots.send(ToThread::Remove(seat));
                        }
                        None => {}
                    },
                }
            }
            // This game's step or this thread's players', whichever is due first.
            let (k, at) = match group.next_due() {
                Some((k, at)) if at < due => (Some(k), at),
                _ => (None, due),
            };
            if let Some(wait) = at.checked_duration_since(Instant::now()) {
                std::thread::sleep(wait.min(IDLE_WAIT));
            }
            if Instant::now() < at {
                // Woken to look for requests.
                continue;
            }
            match k {
                Some(k) => group.run(k, at),
                None => {
                    group.turns.to(0, &mut group.bots);
                    let now = Instant::now();
                    due = self.headless_step(&ctl);
                    group
                        .timing
                        .add(now.saturating_duration_since(at), now.elapsed());
                }
            }
            group.stats(None);
        }
        stop_bot_threads(threads, &stop);
        group.turns.to(0, &mut group.bots);
        drop(group);
        self.shut_down();
    }

    /// What a player added through `horizon_client::seats` needs to start.
    fn seat_spec(
        &self,
        res: &'static std::sync::Arc<super::Resources>,
        player: horizon_client::seats::Player,
    ) -> horizon_client::Result<BotSpec> {
        let horizon_client::seats::Player {
            seat,
            name,
            session,
            proxy,
            server,
            render_distance,
        } = player;
        let mut spec = self.spec_for(res, seat, name, &server, session, proxy)?;
        if let Some(distance) = render_distance {
            let distance = distance.clamp(2, horizon_client::options_file::MAX_RENDER_DISTANCE);
            spec.options.distance = distance;
            spec.options.distance_override = Some(distance);
        }
        Ok(spec)
    }

    /// What player `seat + 1` needs to start (`BotSpec::start`): its `--session-stdin` line,
    /// else this game's name with its number, offline.
    fn bot_spec(
        &self,
        res: &'static std::sync::Arc<super::Resources>,
        seat: usize,
        base: &str,
        address: &str,
    ) -> horizon_client::Result<BotSpec> {
        // Its `--session-stdin` line, else this game's name with its number.
        let player = self.options.stdin_bots.get(seat - 1).cloned();
        let name = match &player {
            Some(p) => p.name.clone(),
            None => {
                let number = (seat + 1).to_string();
                let keep = 16usize.saturating_sub(number.len());
                format!("{}{number}", &base[..base.len().min(keep)])
            }
        };
        let (session, proxy) = player.map_or((None, None), |p| (p.session, p.proxy));
        self.spec_for(res, seat, name, address, session, proxy)
    }

    /// A player's start: this game's resources, pack, settings and options for a bot, and its
    /// own options file (`bots/<name>/options.txt` in the game folder, this game's settings at
    /// first).
    fn spec_for(
        &self,
        res: &'static std::sync::Arc<super::Resources>,
        seat: usize,
        name: String,
        address: &str,
        session: Option<std::sync::Arc<horizon_client::auth::AuthSession>>,
        proxy: Option<horizon_protocol::connection::Socks5>,
    ) -> horizon_client::Result<BotSpec> {
        let options_file = std::env::current_dir()?
            .join("bots")
            .join(&name)
            .join("options.txt");
        std::fs::create_dir_all(options_file.parent().ok_or("bad options path")?)?;
        if !options_file.exists() {
            self.settings.save(&options_file);
        }
        let mut options = self.options.clone();
        options.world = None;
        options.server = None;
        options.frames = None;
        options.world_frames = None;
        options.split_guest = true;
        options.control = None;
        options.player_name = Some(name.clone());
        options.stdin_bots = Vec::new();
        Ok(BotSpec {
            res,
            pack: self.pack.clone(),
            settings: self.settings.clone(),
            options,
            vanilla_root: self.vanilla_root(),
            world_renderer_ready: self.world_renderer_ready,
            address: address.to_owned(),
            name,
            seat,
            options_file,
            session,
            proxy,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use horizon_client::clock::FixedStep;

    fn ctl(flow: ControlFlow) -> HeadlessLoop {
        HeadlessLoop {
            exit: Cell::new(false),
            flow: Cell::new(flow),
        }
    }

    const TICK: Duration = Duration::from_millis(50);

    /// `a` and `b` within a microsecond (the landing goes through an f32 of the tick).
    fn near(a: Instant, b: Instant) -> bool {
        let d = if a > b { a - b } else { b - a };
        d < Duration::from_micros(1)
    }

    #[test]
    fn steps_land_half_way_into_the_next_tick_unless_the_game_asks_for_sooner() {
        let started = Instant::now();
        let frame = |residual| Frame {
            measured: started,
            residual,
            tick: TICK,
        };
        let poll = ctl(ControlFlow::Poll);
        assert!(near(
            poll.next_step(started, Some(frame(0.0))),
            started + Duration::from_millis(75)
        ));
        assert!(near(
            poll.next_step(started, Some(frame(0.5))),
            started + TICK
        ));
        assert!(near(
            poll.next_step(started, Some(frame(0.9))),
            started + Duration::from_millis(30)
        ));
        assert_eq!(
            poll.next_step(started, None),
            started + FRAME,
            "no frame ran"
        );
        let soon = started + Duration::from_millis(4);
        assert_eq!(
            ctl(ControlFlow::WaitUntil(soon)).next_step(started, Some(frame(0.0))),
            soon
        );
    }

    /// Sleep jitter, `-spread..=spread` microseconds, from a fixed seed.
    struct Jitter(u64, i64);
    impl Jitter {
        fn next(&mut self) -> i64 {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            ((self.0 >> 33) as i64 % (2 * self.1 + 1)) - self.1
        }
    }

    fn shifted(d: Duration, us: i64) -> Duration {
        if us >= 0 {
            d + Duration::from_micros(us as u64)
        } else {
            d.saturating_sub(Duration::from_micros((-us) as u64))
        }
    }

    /// The ticks each frame runs on a client clock freshly reset (as after a world loads, the
    /// residual at 0), for `steps` frames whose times come from `next`: given the clock's
    /// residual and a jitter, the time from one frame to the next.
    fn ticks_per_frame(
        steps: usize,
        spread_us: i64,
        mut next: impl FnMut(f32, i64) -> Duration,
    ) -> Vec<u32> {
        let mut clock = FixedStep::client();
        let mut jitter = Jitter(0x9e37_79b9_7f4a_7c15, spread_us);
        let mut out = Vec::new();
        let mut elapsed = TICK;
        for _ in 0..steps {
            let target = clock.tick_target_millis();
            out.push(clock.advance(elapsed, target));
            elapsed = next(clock.window_fraction(), jitter.next());
        }
        out
    }

    /// The time to the next landing from a frame with this residual.
    fn landing(residual: f32) -> Duration {
        let at = Instant::now();
        Frame {
            measured: at,
            residual,
            tick: TICK,
        }
        .next_landing()
            - at
    }

    #[test]
    fn every_frame_runs_one_tick_despite_sleep_jitter() {
        // Woken half way into the next tick, give or take 10 ms: one tick a frame.
        let ticks = ticks_per_frame(4_000, 10_000, |residual, us| shifted(landing(residual), us));
        assert!(ticks.iter().all(|&t| t == 1), "{:?}", &ticks[..40]);
        // The old loop: a frame every 50 ms on a fixed schedule, the clock's tick boundary on it,
        // each wake within 1 ms of it. A wake a little early runs none, the next one two.
        let mut previous = 0;
        let fixed = ticks_per_frame(4_000, 1_000, |_, us| {
            let elapsed = shifted(FRAME, us - previous);
            previous = us;
            elapsed
        });
        let off = fixed.iter().filter(|&&t| t != 1).count();
        assert!(
            off > 1_000,
            "{off} of 4000 frames ran other than one tick: {:?}",
            &fixed[..40]
        );
    }

    #[test]
    fn oversleeping_does_not_walk_the_frames_onto_a_tick_boundary() {
        // Every wake 0.5 ms late plus up to 5 ms either way: aimed afresh from the clock each
        // frame, the lateness never adds up.
        let ticks = ticks_per_frame(20_000, 5_000, |residual, us| {
            shifted(landing(residual), us + 500)
        });
        assert!(ticks.iter().all(|&t| t == 1), "{:?}", &ticks[..40]);
        // The old loop with the same late wakes: they add up, and every hundred frames it
        // crosses a boundary, one frame running none and the next two.
        let fixed = ticks_per_frame(20_000, 0, |_, us| shifted(FRAME, us + 500));
        let off = fixed.iter().filter(|&&t| t != 1).count();
        assert!(off > 100, "{off} of 20000 frames ran other than one tick");
    }

    #[test]
    fn exit_is_remembered_for_the_loop() {
        let c = ctl(ControlFlow::Poll);
        assert!(!c.exit.get());
        EventLoopCtl::exit(&c);
        assert!(c.exit.get());
    }
}
