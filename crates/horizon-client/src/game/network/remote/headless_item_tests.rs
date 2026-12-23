use super::*;
use crate::game::native_client_session::tests::logged_client;
use crate::game::native_entity_refs::tests::with_client_game;
use crate::game::remote::C;
use horizon_client::entities::ItemEntity;
use horizon_items::items::ItemStack;

const ID: u32 = 40;

/// An item the server shows at `at`, falling, in an empty chunk.
fn show_item(game: &mut Game<'_>, at: [f64; 3]) {
    game.remote.as_mut().unwrap().loaded_sent = true;
    game.streaming
        .insert_remote(&mut game.world, horizon_client::chunk::Chunk::empty(0, 0));
    game.spawn_entity(ID as i32, u128::from(ID), "minecraft:item", at, [0.0; 3]);
    let stack = ItemStack::new("minecraft:diamond", 1);
    let position = Vec3::new(at[0], at[1], at[2]);
    game.dropped
        .push(ItemEntity::new(ID, stack, position, Vec3::ZERO, 0.0));
}

fn height(game: &Game<'_>) -> Option<f64> {
    game.dropped
        .iter()
        .find(|item| item.id == ID)
        .map(|item| item.position.y)
}

/// A game with a screen moves a dropped item between the server's updates; a headless one leaves
/// it where the server put it, until the server moves it or takes it away.
#[test]
#[ignore = "daily"]
fn a_headless_games_items_stay_where_the_server_put_them() {
    for headless in [false, true] {
        with_client_game(|game| {
            let _server = logged_client(game);
            game.options.headless = headless;
            show_item(game, [8.5, 70.0, 8.5]);
            for _ in 0..5 {
                game.tick_remote_entities(true);
            }
            let y = height(game).unwrap();
            assert_eq!(y == 70.0, headless, "headless {headless}: at {y}");

            game.handle_packet(C::EntityPositionSync(play::EntityPositionSync {
                id: ID as i32,
                path: play::PositionPath::Linear([8.5, 64.0, 8.5]),
                yaw: 0.0,
                pitch: 0.0,
                head_yaw: 0.0,
                on_ground: true,
            }))
            .unwrap();
            assert_eq!(height(game), Some(64.0), "headless {headless}");

            game.handle_packet(C::RemoveEntities(play::RemoveEntities {
                ids: vec![ID as i32],
            }))
            .unwrap();
            assert_eq!(height(game), None, "headless {headless}");
        });
    }
}
