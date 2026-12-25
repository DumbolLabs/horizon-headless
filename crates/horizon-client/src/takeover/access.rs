//! Who may come in at the door ([`super::open`]): the account a pass names, once, soon, to one
//! player. Mojang says whether a client has that account.
use super::{Away, Request, ask, server::Port};
use crate::lan::{
    OnlineMode,
    conn::{encrypt_login, valid_name},
};
use horizon_protocol::connection::Connection;
use horizon_protocol::crypto::uuid_string;
use horizon_protocol::packets::login;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::time::{Duration, Instant};

/// How long a pass is good for.
pub const PASS_FOR: Duration = Duration::from_secs(60);
/// How long the game has to say whether the player can be had.
const GAME_WITHIN: Duration = Duration::from_secs(5);
/// How long one who has just left may take to give the player back, before the next is told no.
const BACK_WITHIN: Duration = Duration::from_secs(1);
/// How many may be on their way in, not yet known, at once.
const STRANGERS: usize = 64;
/// What everyone without a good pass is told, whatever is wrong with it.
const NO_PASS: &str =
    "You aren't let in here. Pick the bot in the Bots screen: that lets you in once, for a minute";

/// How often each seat was given to a player: a pass is for the player, not for the next one there.
static TENANTS: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);
static PASSES: Passes = Passes(Mutex::new(Vec::new()));

fn tenant(seat: usize) -> u64 {
    let tenants = TENANTS.lock().unwrap_or_else(|e| e.into_inner());
    let tenants = tenants.as_ref();
    tenants.and_then(|t| t.get(&seat)).copied().unwrap_or(0)
}

/// A new player gets `seat`.
pub fn seat_given(seat: usize) {
    let mut tenants = TENANTS.lock().unwrap_or_else(|e| e.into_inner());
    *tenants
        .get_or_insert_with(HashMap::new)
        .entry(seat)
        .or_default() += 1;
}

/// The player in a seat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub(super) seat: usize,
    /// None: whoever is in the seat.
    tenant: Option<u64>,
}

impl Place {
    /// The player in `seat` now.
    pub fn of(seat: usize) -> Self {
        Self {
            seat,
            tenant: Some(tenant(seat)),
        }
    }

    pub(super) fn any(seat: usize) -> Self {
        Self { seat, tenant: None }
    }

    /// Whether the seat is still that player's.
    pub(super) fn holds(&self) -> bool {
        self.tenant.is_none_or(|t| t == tenant(self.seat))
    }

    /// Lets the account `uuid` in once, within [`PASS_FOR`], to watch or play this player. If it
    /// can't be had now, why. Waits for the game's answer.
    pub fn admit(&self, uuid: u128, port: Port) -> Result<(), String> {
        let asked = Instant::now();
        while let Some(away) = self.refusal(port)? {
            if !away.coming || asked.elapsed() >= BACK_WITHIN {
                return Err(away.why);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        PASSES.write(uuid, *self, port, Instant::now());
        log::info!(
            "takeover: {} may come to seat {} ({port:?})",
            uuid_string(uuid),
            self.seat
        );
        Ok(())
    }
}

impl Place {
    /// Why this player can't be had for `port` now, if it can't.
    fn refusal(&self, port: Port) -> Result<Option<Away>, String> {
        let (answer, answered) = mpsc::sync_channel(1);
        ask(self.seat, Request::Refusal { port, answer });
        match answered.recv_timeout(GAME_WITHIN) {
            Ok(refusal) if self.holds() => Ok(refusal),
            _ => Err("The bot isn't running".into()),
        }
    }
}

struct Pass {
    uuid: u128,
    place: Place,
    port: Port,
    until: Instant,
}

struct Passes(Mutex<Vec<Pass>>);

impl Passes {
    /// The passes still good.
    fn good(&self, now: Instant) -> MutexGuard<'_, Vec<Pass>> {
        let mut passes = self.0.lock().unwrap_or_else(|e| e.into_inner());
        passes.retain(|pass| now < pass.until && pass.place.holds());
        passes
    }

    /// An account has one pass: its last.
    fn write(&self, uuid: u128, place: Place, port: Port, now: Instant) {
        let mut passes = self.good(now);
        passes.retain(|pass| pass.uuid != uuid);
        passes.push(Pass {
            uuid,
            place,
            port,
            until: now + PASS_FOR,
        });
    }

    fn has(&self, uuid: u128, now: Instant) -> bool {
        self.good(now).iter().any(|pass| pass.uuid == uuid)
    }

    /// Uses the account's pass up.
    fn take(&self, uuid: u128, now: Instant) -> Option<(Place, Port)> {
        let mut passes = self.good(now);
        let at = passes.iter().position(|pass| pass.uuid == uuid)?;
        let pass = passes.swap_remove(at);
        Some((pass.place, pass.port))
    }
}

/// A client on its way in, not yet known.
pub(super) struct Stranger(Arc<AtomicUsize>);

impl Stranger {
    /// None if there are too many already.
    pub(super) fn at(door: &Arc<AtomicUsize>) -> Option<Self> {
        let stranger = Self(Arc::clone(door));
        (door.fetch_add(1, Ordering::Relaxed) < STRANGERS).then_some(stranger)
    }
}

impl Drop for Stranger {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Uses the pass of an account that is in already, if it has a new one.
pub(super) fn take(uuid: u128) -> Option<(Place, Port)> {
    PASSES.take(uuid, Instant::now())
}

/// Checks the account of a client that said `hello`, and uses its pass: the account, and where it
/// may go. The inner error is what the client is told.
pub(super) fn let_in(
    c: &mut Connection,
    online: &OnlineMode,
    hello: &login::ServerHello,
) -> Result<Result<(u128, Place, Port), String>, String> {
    if !valid_name(&hello.name) {
        return Err("no player's name".into());
    }
    // What it says it is, before anything is asked of Mojang for it.
    if !PASSES.has(hello.uuid, Instant::now()) {
        return Ok(Err(NO_PASS.into()));
    }
    let digest = encrypt_login(c, online)?;
    let profile = match crate::auth::has_joined(&hello.name, &digest, None) {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            return Ok(Err(
                "Mojang doesn't know this login: restart your game".into()
            ));
        }
        Err(_) => return Ok(Err("Mojang's login servers don't answer".into())),
    };
    // What it is.
    Ok(PASSES
        .take(profile.uuid, Instant::now())
        .map(|(place, port)| (profile.uuid, place, port))
        .ok_or_else(|| NO_PASS.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u128 = 7;

    fn passes() -> Passes {
        Passes(Mutex::new(Vec::new()))
    }

    #[test]
    fn a_pass_lets_its_account_in_once() {
        let (passes, now) = (passes(), Instant::now());
        let place = Place::of(9_001);
        passes.write(ME, place, Port::Control, now);
        assert_eq!(passes.take(8, now), None, "another account");
        assert_eq!(passes.take(ME, now), Some((place, Port::Control)));
        assert_eq!(passes.take(ME, now), None, "a second time");
    }

    #[test]
    fn a_pass_ends_after_its_minute() {
        let (passes, now) = (passes(), Instant::now());
        passes.write(ME, Place::of(9_002), Port::Watch, now);
        assert!(passes.has(ME, now + PASS_FOR - Duration::from_millis(1)));
        assert!(!passes.has(ME, now + PASS_FOR));
        assert_eq!(passes.take(ME, now + PASS_FOR), None);
    }

    #[test]
    fn the_last_pass_counts() {
        let (passes, now) = (passes(), Instant::now());
        passes.write(ME, Place::of(9_003), Port::Control, now);
        passes.write(ME, Place::of(9_004), Port::Watch, now);
        assert_eq!(passes.take(ME, now), Some((Place::of(9_004), Port::Watch)));
        assert_eq!(passes.take(ME, now), None);
    }

    #[test]
    fn a_pass_is_not_for_the_seats_next_player() {
        let (passes, now) = (passes(), Instant::now());
        seat_given(9_005);
        passes.write(ME, Place::of(9_005), Port::Control, now);
        seat_given(9_005);
        assert_eq!(passes.take(ME, now), None);
    }

    #[test]
    fn strangers_are_counted_out_again() {
        let door = Arc::new(AtomicUsize::new(0));
        let inside: Vec<_> = (0..STRANGERS).map_while(|_| Stranger::at(&door)).collect();
        assert_eq!(inside.len(), STRANGERS);
        assert!(Stranger::at(&door).is_none());
        drop(inside);
        assert_eq!(door.load(Ordering::Relaxed), 0);
    }
}
