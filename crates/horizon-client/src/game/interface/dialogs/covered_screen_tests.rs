use crate::game::{Game, Screen, native_entity_refs::tests::with_client_game};
use horizon_client::motion::PlayerMotion;
use horizon_core::{geometry::Vec3, nbt::Tag};

/// `DialogScreen` keeps the screen it replaced for closing, but
/// `Gui.extractRenderState` draws only the active screen: an inventory
/// under a dialog draws nothing until the dialog closes.
#[test]
#[ignore = "daily"]
fn a_dialog_hides_the_inventory_it_covers_until_it_closes() {
    with_client_game(|game| {
        game.title = None;
        // In a world: a dialog without a player replaces the whole HUD.
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.ui.hide_gui = true;
        game.craft_size = 2;
        game.level.recipe_book.open = [false; 4];
        let frame = |game: &mut Game<'_>, screen| {
            game.screen = screen;
            game.hud([320, 240]).vertices.len()
        };
        let inventory = frame(game, Screen::Inventory);
        let s = |value: &str| Tag::String(value.into());
        game.show_dialog(&Tag::compound([("type", s("notice")), ("title", s("Hi"))]));
        assert!(game.dialog_open());
        let dialog_alone = frame(game, Screen::Playing);
        assert_eq!(
            frame(game, Screen::Inventory),
            dialog_alone,
            "the covered inventory draws nothing"
        );
        game.close_dialogs();
        assert_eq!(frame(game, Screen::Inventory), inventory);
    });
}

/// A dialog over the bare game is a screen a mod closes (`ClientHost::close_screen`), and
/// one Escape won't close goes too; with no dialog left, there's nothing to close.
#[test]
#[ignore = "daily"]
fn a_mod_closes_a_dialog_over_the_game() {
    with_client_game(|game| {
        game.title = None;
        game.player = Some(PlayerMotion::new(game.motion, Vec3::ZERO).unwrap());
        game.screen = Screen::Playing;
        let s = |value: &str| Tag::String(value.into());
        for escape in [1, 0] {
            game.show_dialog(&Tag::compound([
                ("type", s("notice")),
                ("title", s("Hi")),
                ("can_close_with_escape", Tag::Byte(escape)),
            ]));
            assert!(game.dialog_open());
            assert!(game.close_screen(), "escape {escape}");
            assert!(!game.dialog_open(), "escape {escape}");
            assert!(!game.close_screen());
        }
    });
}
