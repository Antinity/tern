//! Dates, times and counts, the way a person would say them.

use chrono::{DateTime, Datelike, Local, TimeZone};

pub fn local(ts: i64) -> DateTime<Local> {
    Local.timestamp_opt(ts, 0).single().unwrap_or_default()
}

pub fn time(ts: i64, h24: bool) -> String {
    let t = local(ts);
    if h24 { t.format("%H:%M").to_string() } else { t.format("%-I:%M %p").to_string() }
}

fn days_apart(ts: i64, now: i64) -> i64 {
    (local(now).date_naive() - local(ts).date_naive()).num_days()
}

/// The narrow stamp of a list row: a time today, then a weekday, then a date.
pub fn row(ts: i64, now: i64, h24: bool) -> String {
    match days_apart(ts, now) {
        _ if ts <= 0 => String::new(),
        ..=0 => time(ts, h24),
        1 => "Yesterday".into(),
        2..=6 => local(ts).format("%A").to_string(),
        _ if local(ts).year() == local(now).year() => local(ts).format("%-d %b").to_string(),
        _ => local(ts).format("%d/%m/%y").to_string(),
    }
}

/// The heading above a day's messages, and the day of something that is still to come.
pub fn day(ts: i64, now: i64) -> String {
    match days_apart(ts, now) {
        -1 => "Tomorrow".into(),
        0 => "Today".into(),
        1 => "Yesterday".into(),
        -6..=6 => local(ts).format("%A").to_string(),
        _ if local(ts).year() == local(now).year() => local(ts).format("%A, %-d %B").to_string(),
        _ => date(ts),
    }
}

/// A full moment, for details and lists of events: "Yesterday at 14:05".
pub fn moment(ts: i64, now: i64, h24: bool) -> String {
    format!("{} at {}", day(ts, now), time(ts, h24))
}

/// A date for people who read it on another day: "23 December 2026".
pub fn date(ts: i64) -> String {
    local(ts).format("%-d %B %Y").to_string()
}

pub fn last_seen(ts: i64, now: i64, h24: bool) -> String {
    match now - ts {
        ..60 => "last seen just now".into(),
        s @ 60..3600 => format!("last seen {} min ago", s / 60),
        _ => format!("last seen {}", moment(ts, now, h24).replacen("Today", "today", 1).replacen("Yesterday", "yesterday", 1)),
    }
}

/// "in 25 min", "tomorrow at 09:00": when something will happen.
pub fn ahead(ts: i64, now: i64, h24: bool) -> String {
    // To the nearest minute: an hour from now is still an hour when a few seconds of it are gone.
    match (ts - now + 30).div_euclid(60) {
        ..=0 => "in a moment".into(),
        60 => "in 1 hour".into(),
        minutes @ 1..60 => format!("in {minutes} min"),
        _ => match -days_apart(ts, now) {
            0 => format!("today at {}", time(ts, h24)),
            1 => format!("tomorrow at {}", time(ts, h24)),
            2..=6 => format!("{} at {}", local(ts).format("%A"), time(ts, h24)),
            _ => format!("{} at {}", local(ts).format("%-d %b"), time(ts, h24)),
        },
    }
}

/// "8 hours", "1 week": how long a mute or a timer lasts.
pub fn span(seconds: i64) -> String {
    let (n, unit) = match seconds {
        ..3600 => (seconds / 60, "minute"),
        3600..86_400 => (seconds / 3600, "hour"),
        86_400..604_800 => (seconds / 86_400, "day"),
        604_800..2_592_000 => (seconds / 604_800, "week"),
        2_592_000..31_536_000 => (seconds / 2_592_000, "month"),
        _ => (seconds / 31_536_000, "year"),
    };
    plural(n as usize, unit)
}

pub fn plural(n: usize, one: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{} {one}s", thousands(n)) }
}

pub fn thousands(n: usize) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A number where there is little room for it: "1.2K". What is too much is cut, so that nothing is promised.
pub fn short(n: u64) -> String {
    let (unit, sign) = match n {
        0..1_000 => return n.to_string(),
        1_000..1_000_000 => (1_000, "K"),
        1_000_000..1_000_000_000 => (1_000_000, "M"),
        _ => (1_000_000_000, "B"),
    };
    match (n / unit, n % unit * 10 / unit) {
        (whole @ 0..10, tenth @ 1..) => format!("{whole}.{tenth}{sign}"),
        (whole, _) => format!("{whole}{sign}"),
    }
}

pub fn badge(n: u32) -> String {
    if n > 999 { "999+".into() } else { n.to_string() }
}

/// The next time the clock shows `hour:minute`, today or tomorrow: a steady "now" for tests.
#[cfg(test)]
pub fn next_at(hour: u32, minute: u32, now: i64) -> i64 {
    use chrono::Timelike;
    let t = local(now);
    let today = t.with_hour(hour).and_then(|t| t.with_minute(minute)).and_then(|t| t.with_second(0));
    let at = today.map_or(now, |t| t.timestamp());
    if at > now { at } else { at + 86_400 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(y: i32, m: u32, d: u32, h: u32, min: u32) -> i64 {
        Local.with_ymd_and_hms(y, m, d, h, min, 0).unwrap().timestamp()
    }

    #[test]
    fn rows_get_shorter_with_distance() {
        let now = at(2026, 12, 23, 14, 0);
        assert_eq!(row(at(2026, 12, 23, 9, 5), now, true), "09:05");
        assert_eq!(row(at(2026, 12, 23, 13, 5), now, false), "1:05 PM");
        assert_eq!(row(at(2026, 12, 22, 23, 59), now, true), "Yesterday");
        assert_eq!(row(at(2026, 12, 19, 9, 0), now, true), "Saturday");
        assert_eq!(row(at(2026, 3, 2, 9, 0), now, true), "2 Mar");
        assert_eq!(row(at(2025, 3, 2, 9, 0), now, true), "02/03/25");
        assert_eq!(row(0, now, true), "");
    }

    #[test]
    fn days_have_names_on_both_sides_of_today() {
        let now = at(2026, 12, 23, 14, 0);
        assert_eq!(day(at(2026, 12, 23, 23, 0), now), "Today");
        assert_eq!(moment(at(2026, 12, 24, 0, 5), now, true), "Tomorrow at 00:05");
        assert_eq!(moment(at(2026, 12, 26, 18, 30), now, true), "Saturday at 18:30");
        assert_eq!(day(at(2026, 12, 30, 9, 0), now), "Wednesday, 30 December");
        assert_eq!(day(at(2027, 1, 2, 9, 0), now), "2 January 2027");
        assert_eq!(day(at(2026, 12, 17, 9, 0), now), "Thursday");
    }

    #[test]
    fn moments_ahead() {
        let now = at(2026, 12, 23, 14, 0);
        assert_eq!(ahead(now + 1500, now, true), "in 25 min");
        assert_eq!(ahead(now + 3600 - 25, now, true), "in 1 hour");
        assert_eq!(ahead(now + 3500, now, true), "in 58 min");
        assert_eq!(ahead(now + 7200, now, true), "today at 16:00");
        assert_eq!((ahead(now + 40, now, true), ahead(now - 90, now, true)), ("in 1 min".into(), "in a moment".into()));
        assert_eq!(ahead(at(2026, 12, 24, 9, 0), now, true), "tomorrow at 09:00");
        assert_eq!(next_at(9, 0, now), at(2026, 12, 24, 9, 0));
        assert_eq!(next_at(18, 0, now), at(2026, 12, 23, 18, 0));
    }

    #[test]
    fn counts() {
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(plural(1, "photo"), "1 photo");
        assert_eq!(span(28_800), "8 hours");
        assert_eq!(badge(1200), "999+");
        let shorter = [0, 999, 1_000, 1_299, 12_900, 999_999, 1_000_000, 2_560_000, 3_100_000_000].map(short);
        assert_eq!(shorter, ["0", "999", "1K", "1.2K", "12K", "999K", "1M", "2.5M", "3.1B"]);
    }
}
