//! Players added and removed while a headless process runs, for a program that embeds the client
//! and is told what to run from elsewhere (donut-host, which takes its bots from a panel).
//!
//! [`install`] before the game starts. The headless loop then runs no player from the command
//! line: the process's own game (seat 0) stays on its title, and every player comes from
//! [`Seats::add`] and leaves with [`Seats::remove`], each on the bot thread with the fewest
//! players (`HORIZON_BOT_THREADS` of them). What becomes of each is reported on the receiver
//! `install` returns: started, or ended and why. A panic in one player's game or in a mod's hook
//! for it ends that player only (`End::Crashed`).
//!
//! The caller numbers the seats (from 1), so a mod's hooks know whose they are from the first
//! one (`ClientHost::client_seat`). A seat is free again once its player's end is reported.
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

pub use crate::auth::AuthSession;
pub use horizon_protocol::connection::Socks5;

/// A player to add.
pub struct Player {
    /// Its seat: 1 or more, and not one in use.
    pub seat: usize,
    /// Its name; an online player's is its session's.
    pub name: String,
    /// Its account, else it joins offline under `name`.
    pub session: Option<Arc<AuthSession>>,
    /// Its own proxy, else `HORIZON_SOCKS5`'s.
    pub proxy: Option<Socks5>,
    /// The server it joins (`host[:port]`).
    pub server: String,
    /// Its render distance in chunks (2 or more), else the process's (`--render-distance`).
    pub render_distance: Option<i32>,
}

/// Why a player's game ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum End {
    /// [`Seats::remove`]: it left its server and its game was dropped.
    Removed,
    /// Its game asked to stop.
    Stopped,
    /// A panic in its game or in a mod's hook for it.
    Crashed(String),
    /// Its game didn't start (a seat in use, a bad server address...).
    NotStarted(String),
}

/// What became of a player.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Report {
    /// Its game started and is joining its server.
    Started { seat: usize },
    Ended { seat: usize, why: End },
}

/// The embedding program's handle on the process's players.
pub struct Seats {
    requests: Mutex<Sender<Request>>,
}

impl Seats {
    /// Starts `player`'s game. Its seat is taken until its end is reported.
    pub fn add(&self, player: Player) {
        crate::takeover::seat_given(player.seat);
        self.send(Request::Add(player));
    }

    /// Takes the player in `seat` off its server and ends its game ([`End::Removed`]).
    pub fn remove(&self, seat: usize) {
        self.send(Request::Remove(seat));
    }

    fn send(&self, request: Request) {
        let requests = self.requests.lock().unwrap_or_else(|e| e.into_inner());
        if requests.send(request).is_err() {
            log::warn!("seats: the game has stopped; request dropped");
        }
    }
}

/// Makes this process's players come from the returned [`Seats`]; call it once, before the game
/// starts. The receiver gets each player's start and end.
pub fn install() -> (Seats, Receiver<Report>) {
    let (requests, requests_rx) = mpsc::channel();
    let (reports_tx, reports) = mpsc::channel();
    let mut installed = INSTALLED.lock().unwrap_or_else(|e| e.into_inner());
    assert!(
        !ACTIVE.swap(true, Ordering::SeqCst),
        "seats::install called twice"
    );
    *installed = Some(Installed {
        requests: requests_rx,
        reports: reports_tx,
    });
    (
        Seats {
            requests: Mutex::new(requests),
        },
        reports,
    )
}

/// Whether [`install`] ran: the headless loop then takes its players from it.
pub(crate) fn installed() -> bool {
    ACTIVE.load(Ordering::SeqCst)
}

/// The headless loop's side, taken once.
pub(crate) fn take() -> Option<Installed> {
    INSTALLED.lock().unwrap_or_else(|e| e.into_inner()).take()
}

pub(crate) enum Request {
    Add(Player),
    Remove(usize),
}

pub(crate) struct Installed {
    pub(crate) requests: Receiver<Request>,
    pub(crate) reports: Sender<Report>,
}

static ACTIVE: AtomicBool = AtomicBool::new(false);
static INSTALLED: Mutex<Option<Installed>> = Mutex::new(None);
