//! Auto-reconnect (`autoReconnect`, docs/extras.md): the connection's start, join and end reach
//! the tracker (`horizon_client::reconnect`), and the Disconnected screen counts down to the next
//! attempt. The engine also reads the last server from it (`server_address`, `server_is_lan`).
use crate::game::Game;
use horizon_client::{multiplayer, reconnect::Retry, title::Mode};

impl Game<'_> {
    /// Auto-reconnect: a connection to `address` as `name` starts.
    pub(in crate::game) fn extras_connecting(&mut self, address: &str, name: &str, lan: bool) {
        self.extras.reconnect.connecting(address, name, lan);
        self.extras.last_server = Some((address.to_owned(), name.to_owned(), lan));
    }
    /// The server this game connected to last.
    pub(in crate::game) fn server_address(&self) -> Option<&str> {
        self.extras.reconnect.address()
    }
    /// The server this game connected to last was found on the local network.
    pub(in crate::game) fn server_is_lan(&self) -> bool {
        self.extras.reconnect.lan()
    }
    /// Auto-reconnect: the server let the player in.
    pub(in crate::game) fn extras_joined(&mut self) {
        self.extras.reconnect.joined(std::time::Instant::now());
    }
    /// Auto-reconnect: the player left the server on purpose.
    pub(in crate::game) fn extras_left(&mut self) {
        self.extras.reconnect.reset();
    }
    /// Auto-reconnect's next attempt after a disconnect, when it is on and
    /// the reason allows one.
    pub(in crate::game) fn reconnect_after(
        &mut self,
        reason: &str,
        key: Option<&str>,
        from_server: bool,
    ) -> Option<Retry> {
        if !self.settings.extras.auto_reconnect {
            self.extras.reconnect.reset();
            return None;
        }
        let now = std::time::Instant::now();
        self.extras.reconnect.ended(reason, key, from_server, now)
    }
    /// Show the attempt's countdown on the Disconnected screen.
    pub(in crate::game) fn offer_reconnect(&mut self, retry: Option<Retry>) {
        let Some(retry) = retry else {
            return;
        };
        if let Some(title) = self.title.as_mut()
            && let Mode::Multiplayer(multiplayer::Screen::Disconnected { retry: slot, .. }) =
                &mut title.mode
        {
            log::info!(
                "Horizon: reconnecting to {} in {} s",
                horizon_client::net::shown_address(&retry.address),
                retry.seconds_left(std::time::Instant::now())
            );
            *slot = Some(retry);
        }
    }
    /// The Disconnected screen's reason and whether a reconnect is planned
    /// (`ClientHost::client_disconnected`).
    pub(in crate::game) fn client_disconnected(&self) -> Option<(String, bool)> {
        match &self.title.as_ref()?.mode {
            Mode::Multiplayer(multiplayer::Screen::Disconnected { reason, retry, .. }) => {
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
        *retry = Some(Retry {
            address,
            name,
            lan,
            at: std::time::Instant::now() + std::time::Duration::from_secs(u64::from(seconds)),
            attempt: 1,
        });
        true
    }
    /// Auto-reconnect: connect again once the countdown is over. An
    /// online-mode server gets the signed-in account again: `connect_server`
    /// takes it from `Game::auth` (`auth::current()`, or a bot's or splitscreen player's own),
    /// held in memory for the whole run (the launcher's session file is gone after the first
    /// read).
    pub(in crate::game) fn extras_retry(&mut self) -> horizon_client::Result<()> {
        if let Some(retry) = self.title.as_mut().and_then(|t| t.due_retry()) {
            self.connect_server_with_options(
                &retry.address,
                &retry.name,
                None,
                retry.lan,
                self.realm_session,
            )?;
        }
        Ok(())
    }
}
