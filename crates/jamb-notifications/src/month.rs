//! The weeks of a month, and the short form of a time.

use std::env;

use jiff::ToSpan;
use jiff::civil::{Date, DateTime, Weekday};
use jiff::fmt::strtime;

/// The countries in which most calendars start the week with Sunday.
const SUNDAY: [&str; 14] =
    ["US", "CA", "MX", "BR", "JP", "KR", "TW", "HK", "IN", "IL", "PH", "TH", "ZA", "CO"];

/// Six weeks, so that the height is the same for each month.
pub const WEEKS: usize = 6;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Week {
    /// The number of ISO 8601, which belongs to the Thursday of the week.
    pub number: i8,
    pub days: [Date; 7],
}

/// Returns the first day of the week for the locale of the user.
pub fn first_weekday() -> Weekday {
    let set = ["LC_ALL", "LC_TIME", "LANG"].into_iter().filter_map(|name| env::var(name).ok());
    first_weekday_of(&set.into_iter().find(|value| !value.is_empty()).unwrap_or_default())
}

fn first_weekday_of(locale: &str) -> Weekday {
    let country = locale.split(['.', '@']).next().and_then(|name| name.split('_').nth(1));
    if country.is_some_and(|country| SUNDAY.contains(&country)) {
        Weekday::Sunday
    } else {
        Weekday::Monday
    }
}

/// Returns the weeks that show a month. The first one can start before it, and the last ones end after it.
pub fn weeks(month: Date, first: Weekday) -> [Week; WEEKS] {
    let start = month.first_of_month();
    let start = start.saturating_sub(i64::from(start.weekday().since(first)).days());
    std::array::from_fn(|week| {
        let days = std::array::from_fn(|day| {
            let after = i64::try_from(week * 7 + day).unwrap_or_default();
            start.saturating_add(after.days())
        });
        let thursday = days.iter().find(|day: &&Date| day.weekday() == Weekday::Thursday);
        Week { number: thursday.map_or(0, |day| day.iso_week_date().week()), days }
    })
}

/// Returns the title of a month, such as `December 2026`.
pub fn title(month: Date) -> String {
    strtime::format("%B %Y", month).unwrap_or_default()
}

/// Returns a time without the parts that it shares with the present time.
pub fn short(time: DateTime, now: DateTime) -> String {
    let format = if time.date() == now.date() {
        "%H:%M"
    } else if time.year() == now.year() {
        "%b %-d %H:%M"
    } else {
        "%Y-%m-%d"
    };
    strtime::format(format, time).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(text: &str) -> Date {
        text.parse().unwrap()
    }

    #[test]
    fn a_month_starts_with_the_week_of_its_first_day() {
        let weeks = weeks(date("2026-12-27"), Weekday::Sunday);
        assert_eq!((weeks[0].days[0], weeks[0].number), (date("2026-11-29"), 49));
        assert_eq!((weeks[4].days[0], weeks[4].number), (date("2026-12-27"), 53));
        assert_eq!((weeks[5].days[6], weeks[5].number), (date("2027-01-09"), 1));
    }

    #[test]
    fn a_week_can_start_with_monday() {
        let weeks = weeks(date("2027-02-10"), Weekday::Monday);
        assert_eq!((weeks[0].days[0], weeks[0].number), (date("2027-02-01"), 5));
        assert_eq!((weeks[3].days[6], weeks[3].number), (date("2027-02-28"), 8));
    }

    #[test]
    fn the_first_and_the_last_month_have_weeks_too() {
        for month in [Date::MIN, Date::MAX] {
            assert_eq!(weeks(month, Weekday::Sunday).len(), WEEKS);
        }
    }

    #[test]
    fn the_country_decides_the_first_day() {
        for (locale, first) in [
            ("en_US.UTF-8", Weekday::Sunday),
            ("de_DE.UTF-8", Weekday::Monday),
            ("en_GB", Weekday::Monday),
            ("C.UTF-8", Weekday::Monday),
            ("", Weekday::Monday),
        ] {
            assert_eq!(first_weekday_of(locale), first, "{locale}");
        }
    }

    #[test]
    fn a_time_is_as_short_as_possible() {
        let now = "2026-12-27T14:32:00".parse().unwrap();
        for (time, expected) in [
            ("2026-12-27T09:05:00", "09:05"),
            ("2026-12-04T14:32:00", "Dec 4 14:32"),
            ("2025-12-24T14:32:00", "2025-12-24"),
        ] {
            assert_eq!(short(time.parse().unwrap(), now), expected);
        }
        assert_eq!(title(date("2026-12-27")), "December 2026");
    }
}
