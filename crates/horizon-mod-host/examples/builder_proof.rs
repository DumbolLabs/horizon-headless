//! Proof that a bot can be a client mod: on the headless client, `client_tick_post` drives the
//! look, a held attack, a placement, inventory clicks and a walk, logging each step with its tick
//! (`PROOF t=...` on stderr). It starts once the player has stood still at 160.5 201 160.5 for
//! 40 ticks. Run: `horizon-mod-host`'s example with the client's usual arguments.
use mod_api::__private::native::BuiltMod;
use mod_api::{
    ClientHost, ClientTickPostEvent, CrosshairTarget, Hooks, MenuClick, ModEntry, MouseButton, Side,
};
use std::sync::Mutex;

const ID: &str = "builder_proof";
/// What the package beside the executable must declare (`horizon-native-mods/builder_proof`).
const BUILT: &[BuiltMod] = &[BuiltMod {
    id: ID,
    version: "0.1.0",
    side: Side::Client,
}];

#[derive(Default)]
struct State {
    tick: u64,
    settled: u32,
    started: bool,
    step: u32,
    step_tick: u64,
    attack_ticks: u32,
    last_pos: Option<[f64; 3]>,
}

#[derive(Default)]
struct Proof(Mutex<State>);

fn log(tick: u64, message: &str) {
    eprintln!("PROOF t={tick} {message}");
}

/// Yaw and pitch from `eye` to `at`, as the game measures them (yaw 0 is +z, -90 is +x).
fn aim(eye: [f64; 3], at: [f64; 3]) -> (f32, f32) {
    let (dx, dy, dz) = (at[0] - eye[0], at[1] - eye[1], at[2] - eye[2]);
    let yaw = (-dx.atan2(dz)).to_degrees();
    let pitch = (-dy.atan2((dx * dx + dz * dz).sqrt())).to_degrees();
    (yaw as f32, pitch as f32)
}

fn target(host: &dyn ClientHost) -> String {
    match host.crosshair_target() {
        Some(CrosshairTarget::Block { pos, .. }) => format!("block {pos:?}"),
        Some(CrosshairTarget::Entity { .. }) => "entity".to_owned(),
        _ => "nothing".to_owned(),
    }
}

#[mod_api::__subscriptions]
impl Hooks for Proof {
    fn client_tick_post(&self, host: &mut dyn ClientHost, _: &mut ClientTickPostEvent) {
        let mut s = self.0.lock().expect("lock poisoned");
        s.tick += 1;
        let t = s.tick;
        let Some(player) = host.local_player() else {
            return;
        };
        let Some(pos) = player.entity().position(host) else {
            return;
        };
        if !s.started {
            let home = (pos[0] - 160.5).abs() < 0.01
                && (pos[1] - 201.0).abs() < 0.01
                && (pos[2] - 160.5).abs() < 0.01;
            s.settled = if home { s.settled + 1 } else { 0 };
            if s.settled >= 40 {
                s.started = true;
                s.step = 1;
                s.step_tick = t;
                log(t, "start");
            }
            return;
        }
        let eye = [pos[0], pos[1] + 1.62, pos[2]];
        let since = t - s.step_tick;
        match s.step {
            1 => {
                let (yaw, pitch) = aim(eye, [162.5, 201.5, 160.5]);
                let r = host.set_local_rotation(yaw, pitch);
                log(
                    t,
                    &format!("aim at the block: yaw {yaw:.2} pitch {pitch:.2} {r:?}"),
                );
                s.step = 2;
                s.step_tick = t;
            }
            2 if since >= 3 => {
                let r = host.set_mapping_down("key.attack", true);
                log(t, &format!("attack held {r:?}; crosshair {}", target(host)));
                s.step = 3;
                s.step_tick = t;
                s.attack_ticks = 0;
            }
            3 => {
                s.attack_ticks += 1;
                let on_block = target(host).contains("162") && target(host).contains("201");
                if !on_block || s.attack_ticks > 300 {
                    let _ = host.set_mapping_down("key.attack", false);
                    log(
                        t,
                        &format!(
                            "attack released after {} ticks; crosshair {}",
                            s.attack_ticks,
                            target(host)
                        ),
                    );
                    s.step = 4;
                    s.step_tick = t;
                }
            }
            4 if since >= 10 => {
                let (yaw, pitch) = aim(eye, [162.5, 201.0, 160.5]);
                let _ = host.set_local_rotation(yaw, pitch);
                let r = host.click_mapping("key.hotbar.1");
                log(t, &format!("aim at the floor, hotbar 1 {r:?}"));
                s.step = 5;
                s.step_tick = t;
            }
            5 if since >= 3 => {
                let before = target(host);
                let r = host.click_mapping("key.use");
                log(t, &format!("use {r:?}; crosshair was {before}"));
                s.step = 6;
                s.step_tick = t;
            }
            6 if since >= 10 => {
                let opened = host.open_inventory();
                log(t, &format!("open inventory {opened}"));
                s.step = 7;
                s.step_tick = t;
            }
            7 if since >= 8 => {
                let clicked = player.container_menu(host).map(|menu| {
                    menu.click(
                        host,
                        &[MenuClick::Pickup {
                            slot: Some(36),
                            button: MouseButton::Left,
                        }],
                    )
                });
                log(t, &format!("click menu slot 36 {clicked:?}"));
                s.step = 8;
                s.step_tick = t;
            }
            8 if since >= 4 => {
                let clicked = player.container_menu(host).map(|menu| {
                    menu.click(
                        host,
                        &[MenuClick::Pickup {
                            slot: Some(20),
                            button: MouseButton::Left,
                        }],
                    )
                });
                log(t, &format!("click menu slot 20 {clicked:?}"));
                s.step = 9;
                s.step_tick = t;
            }
            9 if since >= 6 => {
                let closed = player.container_menu(host).map(|menu| menu.close(host));
                log(t, &format!("close inventory {closed:?}"));
                s.step = 10;
                s.step_tick = t;
            }
            10 if since >= 10 => {
                let _ = host.set_local_rotation(0.0, 0.0);
                let r = host.set_mapping_down("key.forward", true);
                log(t, &format!("forward held {r:?} at {pos:?}"));
                s.last_pos = Some(pos);
                s.step = 11;
                s.step_tick = t;
            }
            11 => {
                if let Some(last) = s.last_pos {
                    log(
                        t,
                        &format!(
                            "walk tick {since}: z {:.4} (moved {:.4})",
                            pos[2],
                            pos[2] - last[2]
                        ),
                    );
                }
                s.last_pos = Some(pos);
                if since >= 20 {
                    let _ = host.set_mapping_down("key.forward", false);
                    log(t, "forward released");
                    s.step = 12;
                    s.step_tick = t;
                }
            }
            12 if since >= 10 => {
                log(t, &format!("done at {pos:?}"));
                s.step = 13;
            }
            13 => {
                if let Some(command) = host.command_prompt() {
                    let answered = host.confirm_command_prompt(true);
                    log(
                        t,
                        &format!("command prompt for {command:?}, confirmed {answered}"),
                    );
                } else if let Some(buttons) = host.dialog_buttons() {
                    log(t, &format!("dialog buttons {buttons:?}"));
                    if buttons.iter().any(|b| b == "Go") {
                        let typed = host.set_dialog_text("item", "6");
                        let pressed = host.press_dialog_button("Go");
                        log(
                            t,
                            &format!("typed 6 into item {typed}, pressed Go {pressed}"),
                        );
                    } else if let Some(first) = buttons.first().cloned() {
                        let pressed = host.press_dialog_button(&first);
                        log(t, &format!("pressed {first:?} {pressed}"));
                    }
                }
            }
            _ => {}
        }
    }
}

fn main() {
    horizon_mod_host::exit_if_compile_child();
    let startup = horizon_client::entry::prepare();
    std::hint::black_box(&horizon_mod_package::holder::CAPABILITY);
    horizon_mod_host::main_with(
        vec![ModEntry::new(ID, Box::<Proof>::default())],
        &[],
        BUILT,
        startup,
    );
}
