//! What a client that takes the player over is shown: all the player is, as the server says it.
use super::view::{Over, framed, read};
use super::{Joining, encoded};
use horizon_core::nbt::Tag;
use horizon_protocol::ids::play::clientbound as id;
use horizon_protocol::packets::play::{self, Clientbound as C};
use std::sync::Arc;

/// The player's join, told to a client that has its name, id and body.
pub(crate) fn opening(login: &play::Login) -> Vec<Vec<u8>> {
    let join = C::Login(play::Login {
        // What it types is signed by the game, whose chat session the server knows.
        online_mode: false,
        ..login.clone()
    });
    encoded(&join).into_iter().collect()
}

/// Where the client starts loading the world from.
pub(crate) fn start(joining: &Joining) -> Vec<Vec<u8>> {
    encoded(&place(
        i32::MIN,
        joining.position,
        [0.0; 3],
        joining.rotation,
    ))
    .into_iter()
    .collect()
}

/// Puts the client at `position`; its answer carries `teleport`.
pub fn place(teleport: i32, position: [f64; 3], delta: [f64; 3], (yaw, pitch): (f32, f32)) -> C {
    C::PlayerPosition(play::PlayerPosition {
        teleport,
        position,
        delta,
        yaw,
        pitch,
        relatives: 0,
    })
}

/// A packet the server sent the player: what the client gets of it goes into `out`.
pub(crate) fn received(
    packet: i32,
    payload: &Arc<[u8]>,
    out: &mut Vec<Vec<u8>>,
) -> Result<(), Over> {
    match packet {
        // The host answers these itself. A message is only taken back by its number in a signed
        // chat the client doesn't have.
        id::COOKIE_REQUEST | id::STORE_COOKIE | id::DELETE_CHAT => {}
        // Signed chat is numbered from the start of the connection, which the client didn't see:
        // the same text, unsigned.
        id::PLAYER_CHAT => out.extend(unsigned(payload)),
        id::START_CONFIGURATION | id::LOGIN | id::TRANSFER => return Err(Over::Moved),
        id::DISCONNECT => {
            let said = read::<horizon_protocol::packets::configuration::Disconnect>(payload);
            return Err(Over::Kicked(said.map(|p| p.reason)));
        }
        _ => out.push(framed(packet, payload)),
    }
    Ok(())
}

/// A signed message as one nobody signed.
pub(crate) fn unsigned(payload: &[u8]) -> Option<Vec<u8>> {
    let p = read::<play::PlayerChat>(payload)?;
    encoded(&C::DisguisedChat(play::DisguisedChat {
        message: p
            .unsigned_content
            .unwrap_or_else(|| Tag::String(p.content.as_str().into())),
        chat_type: p.chat_type,
    }))
}
