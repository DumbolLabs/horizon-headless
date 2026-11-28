//! `--headless` (#4951): a client with no display, no window and no renderer.
//!
//! winit's event loop needs a display server even when no window is shown, so a headless game
//! runs this loop instead. Each step is what winit's `about_to_wait` does (`Game::idle`: stop
//! requests, the closing save, world entry, the control socket), and `idle` runs the frame
//! (the client tick, nothing drawn) through the same `RedrawRequested` path a window's game
//! takes. Input comes only from the control socket (`horizon-ctl`), as synthetic window events.

use super::Game;
use super::event_loop::EventLoopCtl;
use std::{
    cell::Cell,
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
            let started = Instant::now();
            ctl.flow.set(ControlFlow::Poll);
            self.idle(&ctl);
            // The frame sets `previous` to the time it measured from; an earlier one means this
            // step returned before its frame.
            let frame = (self.previous >= started).then(|| Frame {
                measured: self.previous,
                residual: self.clock.window_fraction(),
                tick: Duration::from_secs_f32(self.tick_target_millis().max(1.0) / 1000.0),
            });
            if let Some(wait) = ctl
                .next_step(started, frame)
                .checked_duration_since(Instant::now())
            {
                std::thread::sleep(wait);
            }
        }
        self.shut_down();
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
