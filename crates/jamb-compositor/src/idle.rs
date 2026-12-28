//! The time without input. The screen dims, the session locks, and a computer on its battery suspends.

use std::time::{Duration, Instant};

use futures::channel::mpsc::UnboundedSender;
use jamb_status::battery;
use smithay::reexports::calloop::RegistrationToken;
use smithay::reexports::calloop::channel;
use smithay::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::get_parent;
use smithay::wayland::idle_inhibit::IdleInhibitHandler;

use crate::login::{self, Event, Order};
use crate::settings::Limits;
use crate::state::Jamb;

/// The time in which the screen dims.
const FADE: Duration = Duration::from_secs(1);

/// The part of the light that a dimmed screen loses.
const DARKNESS: f32 = 0.6;

/// The time after which the computer may sleep even if a screen has not shown the lock screen. A locked session is not
/// drawn at all, so only the lock screen itself can be missing then.
const PATIENCE: Duration = Duration::from_secs(1);

#[expect(clippy::struct_excessive_bools, reason = "Each of them changes without the others")]
#[derive(Debug)]
pub struct Idle {
    /// The time of the last input.
    since: Instant,
    timer: Option<RegistrationToken>,
    dimmed: Option<Instant>,
    /// The screens are off.
    pub off: bool,
    /// The computer has the order to suspend, or the user came back from it.
    suspended: bool,
    /// logind waits for a locked screen.
    sleeps: bool,
    kept_by_system: bool,
    kept_by_app: bool,
    /// The user keeps the screen on.
    pub awake: bool,
    /// The surfaces that keep the screen on as long as they are visible.
    surfaces: Vec<WlSurface>,
    orders: Option<UnboundedSender<Order>>,
}

impl Idle {
    pub fn new() -> Self {
        Self {
            since: Instant::now(),
            timer: None,
            dimmed: None,
            off: false,
            suspended: false,
            sleeps: false,
            kept_by_system: false,
            kept_by_app: false,
            awake: false,
            surfaces: Vec::new(),
            orders: None,
        }
    }

    /// Returns the opacity of the dark layer over the screen.
    pub fn darkness(&self) -> f32 {
        self.dimmed.map_or(0.0, |start| {
            (start.elapsed().as_secs_f32() / FADE.as_secs_f32()).min(1.0) * DARKNESS
        })
    }

    /// Returns true if the next frame is darker than this one.
    pub fn is_dimming(&self) -> bool {
        self.dimmed.is_some_and(|start| start.elapsed() < FADE)
    }

    pub fn order(&self, order: Order) {
        if let Some(orders) = &self.orders {
            // The thread never ends.
            let _ = orders.unbounded_send(order);
        }
    }
}

/// What happens after a time without input.
#[expect(clippy::struct_excessive_bools, reason = "More than one step can be due")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Step {
    dim: bool,
    lock: bool,
    off: bool,
    suspend: bool,
    /// The time until the next step.
    next: Option<Duration>,
}

/// Compares the time without input with the limits. `locked` is the time since the lock.
fn step(limits: Limits, idle: Duration, locked: Option<Duration>) -> Step {
    let mut next: Option<Duration> = None;
    let mut is_due = |limit: Option<Duration>, passed: Duration| {
        let Some(limit) = limit else {
            return false;
        };
        let rest = limit.saturating_sub(passed);
        if !rest.is_zero() {
            next = Some(next.map_or(rest, |next| next.min(rest)));
        }
        rest.is_zero()
    };
    let dim = locked.is_none() && is_due(limits.dim, idle);
    let lock = locked.is_none() && is_due(limits.lock, idle);
    let off = locked.is_some_and(|locked| is_due(limits.off, idle.min(locked)));
    let suspend = is_due(limits.suspend, idle);
    Step { dim, lock, off, suspend, next }
}

impl Jamb {
    /// Starts to count the time without input, and connects to logind.
    pub fn start_idle(&mut self) {
        let simulated = std::env::var_os("DBUS_SYSTEM_BUS_ADDRESS").is_some();
        if self.backend.is_session() || (self.backend.is_headless() && simulated) {
            let (sender, events) = channel::channel();
            let inserted = self.events.insert_source(events, |event, (), jamb| {
                if let channel::Event::Msg(event) = event {
                    jamb.follow_login(event);
                }
            });
            match inserted {
                Ok(_) => self.idle.orders = Some(login::connect(&sender)),
                Err(error) => tracing::error!("Could not listen to logind: {error}"),
            }
        }
        self.plan_idle();
    }

    fn follow_login(&mut self, event: Event) {
        match event {
            Event::Sleep => {
                self.idle.sleeps = true;
                self.lock(false);
                self.finish_sleep();
                self.later(PATIENCE, Self::allow_sleep);
            }
            Event::Wake => {
                self.idle.sleeps = false;
                self.active();
            }
            Event::Lock => self.lock(true),
            Event::Unlock => {
                self.active();
                self.unlock();
            }
            Event::KeptBySystem(kept) => {
                self.idle.kept_by_system = kept;
                self.plan_idle();
            }
            Event::KeptByApp(kept) => {
                self.idle.kept_by_app = kept;
                self.plan_idle();
            }
        }
    }

    /// Keeps the screen on without input, or stops this.
    pub fn set_awake(&mut self, awake: bool) {
        self.idle.awake = awake;
        self.plan_idle();
        self.report();
    }

    /// Lets the computer sleep as soon as each screen shows the lock screen.
    pub fn finish_sleep(&mut self) {
        if self.idle.off || !self.is_locked() || self.shows_lock_everywhere() {
            self.allow_sleep();
        }
    }

    fn allow_sleep(&mut self) {
        if self.idle.sleeps {
            self.idle.sleeps = false;
            self.idle.order(Order::Hidden);
        }
    }

    /// Tells logind whether the session is locked, and starts the time until the screens turn off.
    pub fn report_lock(&mut self) {
        self.idle.order(Order::Locked(self.is_locked()));
        self.plan_idle();
    }

    /// Handles input, which ends the time without it.
    pub fn active(&mut self) {
        self.idle.since = Instant::now();
        self.idle.suspended = false;
        if self.idle.dimmed.take().is_some() {
            self.queue_draw();
        }
        if self.idle.off {
            self.idle.off = false;
            self.restart_drawing();
            self.plan_idle();
        }
    }

    /// Does what is due, and starts the timer for the rest.
    pub fn plan_idle(&mut self) {
        if self.backend.is_window() {
            // The outer desktop does this.
            return;
        }
        if let Some(timer) = self.idle.timer.take() {
            self.events.remove(timer);
        }
        self.idle.surfaces.retain(Resource::is_alive);
        // The other side of a call can still watch, even without input here.
        let kept = self.idle.kept_by_system
            || self.idle.kept_by_app
            || self.idle.awake
            || self.captures.sharing().is_some();
        if !self.is_locked() && (kept || self.shows_keeper()) {
            // The time starts again when the last program lets the screen dim.
            self.idle.since = Instant::now();
            if self.idle.dimmed.take().is_some() {
                self.queue_draw();
            }
        }
        let locked =
            self.lock.as_ref().filter(|_| self.is_locked()).map(|lock| lock.since.elapsed());
        let step = step(self.settings.idle, self.idle.since.elapsed(), locked);
        if step.dim && self.idle.dimmed.is_none() {
            self.idle.dimmed = Some(Instant::now());
            self.queue_draw();
        }
        if step.suspend
            && !kept
            && !self.idle.suspended
            && battery::read().is_some_and(|battery| battery.discharging)
        {
            self.idle.suspended = true;
            self.idle.order(Order::Suspend);
        }
        if step.off && !self.idle.off {
            self.idle.off = self.backend.turn_off();
            self.idle.dimmed = None;
        }
        if step.lock {
            // This plans the next step.
            self.lock(true);
            if self.is_locked() {
                return;
            }
        }
        // A program can start or stop to keep the screen on without a message.
        let rest = step.next.unwrap_or(Duration::MAX).min(Duration::from_secs(60));
        let timer = self.events.insert_source(Timer::from_duration(rest), |_, (), jamb| {
            jamb.idle.timer = None;
            jamb.plan_idle();
            TimeoutAction::Drop
        });
        match timer {
            Ok(timer) => self.idle.timer = Some(timer),
            Err(error) => tracing::error!("Could not start a timer: {error}"),
        }
    }

    /// Returns true if a visible window keeps the screen on, for example with a video.
    fn shows_keeper(&self) -> bool {
        self.idle.surfaces.iter().any(|surface| {
            let mut root = surface.clone();
            while let Some(parent) = get_parent(&root) {
                root = parent;
            }
            self.id_of(&root).is_some_and(|id| self.desk.rect(id).is_some())
        })
    }
}

impl IdleInhibitHandler for Jamb {
    fn inhibit(&mut self, surface: WlSurface) {
        self.idle.surfaces.push(surface);
        self.plan_idle();
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        if let Some(index) = self.idle.surfaces.iter().position(|other| *other == surface) {
            self.idle.surfaces.swap_remove(index);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn minutes(minutes: u64) -> Duration {
        Duration::from_secs(minutes * 60)
    }

    fn limits() -> Limits {
        Limits {
            dim: Some(minutes(4)),
            lock: Some(minutes(5)),
            off: Some(minutes(1)),
            suspend: Some(minutes(15)),
        }
    }

    #[test]
    fn the_steps_follow_each_other() {
        let step = |idle, locked: Option<u64>| step(limits(), minutes(idle), locked.map(minutes));
        assert_eq!(step(1, None), Step { next: Some(minutes(3)), ..Step::default() });
        assert_eq!(step(4, None), Step { dim: true, next: Some(minutes(1)), ..Step::default() });
        assert!(step(5, None).lock);
        assert_eq!(step(5, Some(0)), Step { next: Some(minutes(1)), ..Step::default() });
        assert_eq!(step(6, Some(1)), Step { off: true, next: Some(minutes(9)), ..Step::default() });
        assert_eq!(step(15, Some(10)), Step { off: true, suspend: true, ..Step::default() });
    }

    #[test]
    fn input_keeps_a_locked_screen_on() {
        // The user has locked the screen ten minutes ago, and types the password now.
        let typing = step(limits(), Duration::ZERO, Some(minutes(10)));
        assert_eq!(typing, Step { next: Some(minutes(1)), ..Step::default() });
    }

    #[test]
    fn a_limit_can_be_absent() {
        assert_eq!(step(Limits::default(), minutes(500), None), Step::default());
        assert_eq!(step(Limits::default(), minutes(500), Some(minutes(1))), Step::default());
    }
}
