//! Auto-reconnect (`autoReconnect`, docs/extras.md) runs on the engine's connection hooks
//! (`horizon_client::reconnect::HOOKS`, registered in `interface/player_hooks.rs`). Its setting still lives
//! in the engine's extras, so it is handed over here; it leaves with the extras page (plan M5).
//! A mod reads the Disconnected screen and plans its own reconnect here too
//! (`client_disconnected`, `set_client_reconnect`).
use crate::game::Game;
use horizon_client::{multiplayer, title::Mode};

impl Game<'_> {
    /// Once per frame: the `autoReconnect` setting, for the hook to read when a connection ends.
    pub(in crate::game) fn sync_reconnect_setting(&self) {
        horizon_client::reconnect::HOOKS.set_enabled(self.settings.extras.auto_reconnect);
    }
    /// A connection to `address` as `name` starts: the server a mod's reconnect goes back to.
    pub(in crate::game) fn remember_reconnect_target(&mut self, address: &str, name: &str, lan: bool) {
        self.extras.last_server = Some((address.to_owned(), name.to_owned(), lan));
    }
    /// The Disconnected screen's reason and whether a reconnect is planned
    /// (`ClientHost::client_disconnected`).
    pub(in crate::game) fn client_disconnected(&self) -> Option<(String, bool)> {
        if let Some(visit) = self.visit_disconnect() {
            return Some(visit);
        }
        match &self.title.as_ref()?.mode {
            Mode::Multiplayer(multiplayer::Screen::Disconnected { reason, retry, .. }) => {
                if !crate::game::remote::visit::Seen::disconnect(&self.extras.seen) {
                    return None;
                }
                Some((reason.plain(), retry.is_some()))
            }
            _ => None,
        }
    }
    /// A mod's reconnect plan on the Disconnected screen, in place of auto-reconnect's
    /// (`ClientHost::set_client_reconnect`): `seconds` from now to the server connected to
    /// last, or none.
    pub(in crate::game) fn set_client_reconnect(&mut self, seconds: Option<u32>) -> bool {
        let target = self.extras.last_server.clone();
        let Some(title) = self.title.as_mut() else {
            return false;
        };
        let Mode::Multiplayer(multiplayer::Screen::Disconnected { retry, .. }) = &mut title.mode
        else {
            return false;
        };
        let Some(seconds) = seconds else {
            *retry = None;
            return true;
        };
        let Some((address, name, lan)) = target else {
            return false;
        };
        log::info!(
            "Horizon: a mod plans the reconnect to {} in {seconds} s",
            horizon_client::net::shown_address(&address)
        );
        *retry = Some(horizon_hooks::Reconnect {
            address,
            name,
            lan,
            at: std::time::Instant::now() + std::time::Duration::from_secs(u64::from(seconds)),
            attempt: 1,
            attempts: 1,
        });
        true
    }
}
