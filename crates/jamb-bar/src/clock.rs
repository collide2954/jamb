//! The clock, which changes with each minute.

use std::thread;

use iced::futures::channel::mpsc::{UnboundedReceiver, unbounded};
use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::fmt::strtime;
use jiff::tz::TimeZone;
use rustix::thread::{ClockId, clock_nanosleep_absolute};
use rustix::time::{Timespec, clock_gettime};

const MINUTE: i64 = 60;

/// Returns the present time as in `Sun, Dec 27 14:32`.
pub fn now() -> String {
    text(TimeZone::system().to_datetime(Timestamp::now()))
}

fn text(time: DateTime) -> String {
    strtime::format("%a, %b %-d %H:%M", time).unwrap_or_default()
}

/// Returns a stream with one item at the start of each minute.
///
/// The thread sleeps until a point of the real-time clock, so the item is also on time after a suspend and after a
/// change of the clock.
pub fn minutes() -> UnboundedReceiver<()> {
    let (sender, receiver) = unbounded();
    thread::spawn(move || {
        while sender.unbounded_send(()).is_ok() {
            let now = clock_gettime(ClockId::Realtime).tv_sec;
            let next = Timespec { tv_sec: next_minute(now), tv_nsec: 0 };
            // A signal ends the sleep early, and the next round continues it.
            let _ = clock_nanosleep_absolute(ClockId::Realtime, &next);
        }
    });
    receiver
}

const fn next_minute(seconds: i64) -> i64 {
    (seconds.div_euclid(MINUTE) + 1) * MINUTE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_time_has_the_day_and_the_date() {
        for (time, expected) in [
            ("2026-12-27T14:32:59", "Sun, Dec 27 14:32"),
            ("2027-01-01T09:05:00", "Fri, Jan 1 09:05"),
        ] {
            assert_eq!(text(time.parse().unwrap()), expected);
        }
    }

    #[test]
    fn the_next_minute_is_always_later() {
        for (now, next) in [(0, 60), (59, 60), (60, 120), (61, 120), (-1, 0)] {
            assert_eq!(next_minute(now), next);
        }
    }
}
