//! Host method declarations; access defaults and game forwarders are generated.
#![allow(unused_variables)]
use crate::*;
/// The client host's methods of the `screens` area, implemented by the game and reached through [`crate::ClientHost`].
#[horizon_mod_api_macros::host_area]
pub trait ScreensClientHost {
    /// The world-preset editor currently open over Create World, or none.
    #[access(ClientSetup)]
    fn preset_editor(&self) -> Option<PresetEditor>;
    /// A copy of the open preset editor's working dimension stems.
    #[access(ClientSetup)]
    fn preset_editor_dimensions(&self) -> Option<Compound>;
    /// Replace the open editor's working dimension stems. Requires an overworld,
    /// valid dimension ids and type/generator declarations. Returns false outside
    /// the editor or for malformed data; Done commits, Cancel discards the copy.
    /// Interior screen state permits use from the read-only screen input hooks.
    #[access(ClientSetup)]
    fn set_preset_editor_dimensions(&self, dimensions: Compound) -> bool;
    /// Side: client.
    /// The block of the mod screen that is open (`screen`), as the
    /// server named it when the block opened its menu type; None when no mod
    /// screen is open. 401.
    #[access(ClientSetup)]
    fn screen_pos(&self) -> Option<[i32; 3]>;
    /// Side: client.
    /// What the block's mod wrote for the mod screen that is open
    /// (`menu_extra_data` on the server), empty when it wrote nothing;
    /// None when no mod screen is open. The same for a menu `PlayerRef::open_mod_menu`
    /// opened with its `extra`. A copy, so native and wasm read it alike. @API:menu_extra_data@.
    #[access(ClientSetup)]
    fn screen_extra_data(&self) -> Option<Vec<u8>>;
    /// What started this level load, while `screen` is its selected registered
    /// transition screen. None outside the load or for a different screen.
    #[access(ClientSetup)]
    fn dimension_transition_cause(&self, screen: &str) -> Option<DimensionTransitionCause>;
    /// Side: client.
    /// Where the open screen draws outside its `rect`, and where mods draw
    /// over it: the recipe book's panel, the creative tab rows, the active
    /// effects beside the inventory, then whatever `screen_exclusion_areas`
    /// adds. Each is `[x, y, width, height]` in GUI pixels; an empty or
    /// non-finite one is dropped. A mod that lays out its own panels
    /// (a recipe viewer) keeps them clear of these. Client-side; empty with
    /// no screen up.
    #[access(ClientSetup)]
    fn screen_exclusion(&self) -> Vec<[f32; 4]>;
    /// Side: client.
    /// The id of the item in the slot under the pointer on the open container screen
    /// (`AbstractContainerScreen.getHoveredSlot().getItem()`), None over no slot or an empty one.
    #[access(ClientSetup)]
    fn screen_hovered_item(&self) -> Option<ItemKey>;
    /// Side: client.
    /// Requests vanilla's menu background blur for this frame, with a per-frame guard
    /// so blur is applied at most once per frame. Returns true if blur was newly
    /// requested this frame, or false if it was already applied/requested this frame.
    /// API @API:screen_transparent_background@.
    #[access(ClientSetup)]
    fn apply_screen_blur(&self) -> bool;
    /// Side: client.
    /// The user's configured menu background blur radius (`menuBackgroundBlurriness` in options.txt,
    /// usually 0.0 to 10.0; default 5.0). 0.0 means blur is turned off. API @API:screen_transparent_background@.
    #[access(ClientSetup)]
    fn menu_blur_radius(&self) -> f32;
    /// Side: client.
    /// Opens a screen of mod `mod_id`'s own over the world: the screen hooks
    /// fire over it as over any other, so the mod draws it in
    /// `screen_render_post` and takes its clicks, scroll, keys and
    /// typing there; the mouse is freed, and Escape closes it. Every mod's own
    /// screen has the `ScreenView.id` `mod`, so a mod's screen hooks
    /// check `native_mod_screen()` is its own before drawing. It doesn't pause
    /// a single-player game (as the inventory doesn't). True when it is open:
    /// false while another screen is (or another mod's), over the title
    /// screen, a book, a sign editor, a dialog or a prompt, while the world
    /// loads, and anywhere but the window's own client (the server thread, a
    /// dedicated server). A gamepad can close it (B, Start) but not click on
    /// it: its clicks don't reach the mouse hooks.
    #[access(WorldOnly)]
    fn mod_screen_open(&mut self, mod_id: &str) -> bool;
    /// Side: client.
    /// Closes mod `mod_id`'s own screen, if it is open.
    #[access(WorldOnly)]
    fn mod_screen_close(&mut self, mod_id: &str);
    /// Side: client.
    /// Closes the open screen as its Escape key does: a container screen
    /// closes as the player's container close (`ServerboundContainerClosePacket`
    /// with the menu's id, then the client menu closed), a pause menu closes
    /// to the game, and another screen runs its own close. The sign editor
    /// sends its sign update (`ServerboundSignUpdatePacket`), as Escape does.
    /// The screen hooks fire as for Escape. The death screen does not close
    /// this way. False when no screen is open (or, outside a world, when it
    /// cannot act).
    #[access(WorldOnly)]
    fn close_screen(&mut self) -> bool;
    /// Queues the primary window's normal Quit Game action after the current
    /// hook dispatch. The game follows its usual shutdown path, including
    /// saving and stopping an integrated server when one is open.
    /// Returns true when the request is queued. Returns false for a headless
    /// client, a splitscreen guest, a server, a load phase without client
    /// services, or a quit already queued or in progress.
    ///
    /// Not on wasm: process-wide quit is a native client action.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn request_client_quit(&self) -> bool;
    /// Shows the branded loading overlay over the current screen for `desired_ms` milliseconds
    /// starting with its first frame. Its progress runs from zero to full, then the underlying
    /// screen is shown again, without loading resources or a world. Escape or the controller's
    /// Back/Start button dismisses it early.
    /// Returns false for a zero duration, an existing preview, a real load, scripted run or
    /// shutdown, or without the primary window's client (including headless and server contexts).
    ///
    /// Not on wasm: this previews the native loading-overlay style hook. The unavailable host
    /// default is false.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn preview_loading_overlay(&self, desired_ms: u32) -> bool;
    /// Side: client.
    /// Opens the player's inventory as the inventory key does: locally, with
    /// no packet (the player menu is always open on the server). Riding a
    /// vehicle with its own inventory sends the open-inventory player command
    /// (`ServerboundPlayerCommandPacket`), as the key does. False with a
    /// screen already open, for a spectator, in a portal transition, or with
    /// no world.
    #[access(WorldOnly)]
    fn open_inventory(&mut self) -> bool;
    /// Side: client.
    /// The sign the sign editor is on, its block position and side; None when
    /// no sign editor is open or outside a world.
    #[access(ClientSetup)]
    fn sign_editor(&self) -> Option<SignEditView>;
    /// Copies the active book or sign overlay's client-visible contents.
    /// None when no such editor is active or a modal prompt covers it.
    #[access(ClientSetup)]
    fn editor_overlay(&self) -> Option<EditorOverlayView>;
    /// Side: client.
    /// The open server dialog's button labels, in the order it draws them; None when no
    /// dialog is open, and while it shows its warning or waits for the server's response.
    #[access(ClientSetup)]
    fn dialog_buttons(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// Presses the open dialog's button labelled `label` as a click on it does: its action
    /// runs (a command, a custom click, another dialog) and the dialog closes as it says. A
    /// command the game asks about first opens that confirmation instead (`command_prompt`).
    /// False when no dialog is open or none of its buttons has that label.
    #[access(WorldOnly)]
    fn press_dialog_button(&mut self, label: &str) -> bool;
    /// Side: client.
    /// Replaces the text of the open dialog's text input `key`, as selecting all of it and
    /// typing does. False when no dialog is open or it has no text input of that key.
    #[access(WorldOnly)]
    fn set_dialog_text(&mut self, key: &str, text: &str) -> bool;
    /// Side: client.
    /// The open server dialog's body as plain text, a line per part in the order it draws them
    /// (a message's text, an item's description); None when no dialog is open, and while it
    /// shows its warning or waits for the server's response.
    #[access(ClientSetup)]
    fn dialog_body(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// The server's dialogs (its synchronized `minecraft:dialog` registry), one line each: the id,
    /// ` [quick actions]` when the `minecraft:quick_actions` tag names it, then ` = ` and the
    /// definition as SNBT (its buttons and the action each sends). None before the server's
    /// registries have come.
    #[access(ClientSetup)]
    fn dialog_registry(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// The open server dialog's inputs' keys, in its order (what `set_dialog_text` takes);
    /// None when no dialog is open, and while it shows its warning or waits for the server's
    /// response.
    #[access(ClientSetup)]
    fn dialog_inputs(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// Presses the open dialog's button at `index` in `dialog_buttons`' order, as a click on it
    /// does (for buttons whose labels repeat, as a row of levels' I, II, III do). False when no
    /// dialog is open or it has no button there.
    #[access(WorldOnly)]
    fn press_dialog_button_at(&mut self, index: usize) -> bool;
    /// Side: client.
    /// What each of the open dialog's buttons sends when pressed now, in `dialog_buttons`'
    /// order: `custom <id> <payload as SNBT>` for a custom click (a dynamic one with the
    /// inputs' values as they are), `run_command <command>`, `show_dialog <SNBT>` and so on;
    /// empty for a button with no action. None as for `dialog_buttons`.
    #[access(ClientSetup)]
    fn dialog_actions(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// The open container screen's window id as the server numbered it
    /// (`AbstractContainerMenu.containerId`), for any menu the server opened, workstations and
    /// crafters included; None with no such screen open or outside a world.
    #[access(ClientSetup)]
    fn open_container_id(&self) -> Option<i32>;
    /// Side: client.
    /// The command an open confirmation asks about before it is run or suggested
    /// (`ClientPacketListener.openSendConfirmationWindow`); None when none is open.
    #[access(ClientSetup)]
    fn command_prompt(&self) -> Option<String>;
    /// Side: client.
    /// Answers the open command confirmation as its first button does (yes: the command is run,
    /// suggested or copied, as it says) or its second (no: back to what was behind it, a dialog
    /// included). False when none is open.
    #[access(WorldOnly)]
    fn confirm_command_prompt(&mut self, yes: bool) -> bool;
    /// Side: client.
    /// The sidebar as the HUD draws it (`Hud.displayScoreboardSidebar`), as plain text: its
    /// title first, then each line top to bottom, the holder's name with its team's prefix and
    /// suffix (the score's number is left out). None when no sidebar shows or outside a world.
    #[access(ClientSetup)]
    fn client_sidebar(&self) -> Option<Vec<String>>;
    /// Side: client.
    /// The last `ClientboundDamageEventPacket` for the local player since the game started: a
    /// count that grows by one each hit, the damage type (`minecraft:player_attack`) and what
    /// caused it, the player's profile name when it is a listed player, else the entity type.
    /// None before the first hit.
    #[access(ClientSetup)]
    fn client_last_hit(&self) -> Option<(u64, String, Option<String>)>;
    /// Side: client.
    /// The death message of the local player's last death (`ClientboundPlayerCombatKillPacket`)
    /// as plain text, until it respawns; None when it has not died since.
    #[access(ClientSetup)]
    fn client_death_message(&self) -> Option<String>;
    /// Side: client.
    /// While the Disconnected screen shows: the reason as plain text, and whether a reconnect
    /// is planned. None on any other screen.
    #[access(ClientSetup)]
    fn client_disconnected(&self) -> Option<(String, bool)>;
    /// Side: client.
    /// On the Disconnected screen, plans the reconnect to the server connected to last in
    /// `seconds` (as auto-reconnect's countdown does, whatever its own plan was), or cancels a
    /// planned one with None. False on any other screen or with no server to go back to.
    #[access(ClientSetup)]
    fn set_client_reconnect(&mut self, seconds: Option<u32>) -> bool;
    /// Side: client.
    /// Which of this process's players the hook runs for: 0 for the first (and the only one of
    /// an ordinary client), 1, 2... for splitscreen's other players and a headless process's
    /// bots (`HORIZON_BOTS`, `--session-stdin`'s lines). Each keeps its number while it plays,
    /// so a mod keeps per-player state by it: one mod serves them all.
    #[access(ClientSetup)]
    fn client_seat(&self) -> usize;
    /// Side: client.
    /// The mod whose own screen is open, if one is (Escape, or another screen
    /// replacing it, closes it).
    #[access(ClientSetup)]
    fn mod_screen(&self) -> Option<&str>;
    /// Side: client.
    /// Name of the active Options page (`"key_binds"`, `"controls"`, `"main"`, etc.)
    /// when `Screen::Options` is open, or `None` when another screen is active.
    #[access(ClientSetup)]
    fn options_page(&self) -> Option<String>;
    /// Side: client.
    /// The open menu's title (the block's name, or the one it was given),
    /// as plain text.
    #[access(ClientSetup)]
    fn screen_title(&self) -> Option<String>;
    /// Side: client.
    /// The last window focus state reported by the window system.
    #[access(ClientSetup)]
    fn window_focused(&self) -> bool;
    /// Side: client.
    /// The visible screen's identifier, as used by its render and input hooks.
    #[access(ClientSetup)]
    fn observed_screen_id(&self) -> Option<ScreenId>;
    /// The topmost open screen, including dialogs and prompts, without needing a rendered view.
    /// `None` during normal play or when no screen represented by the screen hooks is open.
    /// A covering screen does not report an underlying screen's menu.
    ///
    /// Available in read-only client hooks, including `Hooks::item_tooltip`. The enchanting
    /// table reports `id == "inventory"` and `menu.as_deref() == Some("minecraft:enchantment")`
    /// on native and wasm alike.
    #[access(ClientSetup)]
    fn current_screen(&self) -> Option<ScreenIdentity>;
    /// Side: client.
    /// Whether a specific key is currently held down.
    /// `key` is the vanilla physical key name (`key.keyboard.left.shift`, for example).
    /// Unknown names are not down. Modifier combinations use `ClientHost::modifiers`.
    #[access(ClientSetup)]
    fn is_key_down(&self, key: &str) -> bool;
    /// Side: client.
    /// Takes a screenshot as the screenshot key (F2) does (`Screenshot.grab`): the
    /// next frame is read back at the size F2 saves (the game's resolution times the
    /// screenshot quality), the `screenshot` hook runs on it as for F2, so every mod's
    /// screenshot listener sees it, and it is written to the player's `screenshots`
    /// folder under vanilla's file name, with F2's chat line. `Ok` means queued: the
    /// files are written, or the hook cancels them, after the next frame. Unlike F2's,
    /// its files never replace one: each is written to a temporary file and published
    /// only under a name no file has (a name the hook picked that exists keeps the
    /// existing file and reports failure), a failed write leaves no partial file, and
    /// a name the hook picked may create at most one new folder (a deeper one reports
    /// failure). One screenshot runs at a time, and all mods together may write 4 GiB
    /// of screenshots per game session, each counted at its uncompressed size after the
    /// hook (4 bytes a pixel, 6 more for an HDR copy) and at least 1 MiB: about 500 at
    /// 1920 by 1080, and never more than 4096. A capture that would pass the budget is
    /// not written and reports failure. Refused with nothing
    /// queued, by name, as [`ScreenshotError`] lists: one still in progress, the
    /// session's budget used up, no screenshots folder, or no window here. Native and
    /// wasm alike.
    #[access(ClientSetup)]
    fn request_screenshot(&mut self) -> Result<(), ScreenshotError>;
    /// Side: client.
    /// The already selected splash text on the main title screen. None on other
    /// screens, when Hide Splash Texts is enabled, or if no splash was selected.
    /// Still available in the title's render hooks if Pre cancels stock drawing.
    #[access(ClientSetup)]
    #[default_on_unavailable]
    fn title_splash(&self) -> Option<String>;
}
