//! Time-window scheduling of downloads.

use chrono::{Datelike, Local, NaiveTime, Weekday};

use crate::config::Schedule;

fn parse_time(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s.trim(), "%H:%M").ok()
}

fn weekday_index(day: Weekday) -> usize {
    day.num_days_from_monday() as usize
}

/// Pure version of [`is_open_now`] used by the tests.
pub fn is_open_at(schedule: &Schedule, weekday: Weekday, time: NaiveTime) -> bool {
    if !schedule.enabled {
        return true;
    }
    let (Some(start), Some(stop)) = (parse_time(&schedule.start), parse_time(&schedule.stop)) else {
        return true;
    };
    let today = weekday_index(weekday);
    if start <= stop {
        schedule.days[today] && time >= start && time < stop
    } else if time >= start {
        // Window crossing midnight, evening part.
        schedule.days[today]
    } else if time < stop {
        // Morning part belongs to the window that started the previous day.
        schedule.days[(today + 6) % 7]
    } else {
        false
    }
}

/// True when downloads are allowed to run right now.
pub fn is_open_now(schedule: &Schedule) -> bool {
    let now = Local::now();
    is_open_at(schedule, now.weekday(), now.time())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    #[test]
    fn disabled_schedule_is_always_open() {
        let s = Schedule::default();
        assert!(is_open_at(&s, Weekday::Mon, t(12, 0)));
    }

    #[test]
    fn same_day_window() {
        let s = Schedule { enabled: true, start: "09:00".into(), stop: "17:00".into(), ..Schedule::default() };
        assert!(is_open_at(&s, Weekday::Tue, t(10, 0)));
        assert!(!is_open_at(&s, Weekday::Tue, t(18, 0)));
    }

    #[test]
    fn midnight_window_and_days() {
        let mut s = Schedule { enabled: true, start: "22:00".into(), stop: "06:00".into(), ..Schedule::default() };
        s.days = [true, false, false, false, false, false, false]; // Monday only
        assert!(is_open_at(&s, Weekday::Mon, t(23, 0)));
        assert!(is_open_at(&s, Weekday::Tue, t(3, 0)));
        assert!(!is_open_at(&s, Weekday::Wed, t(3, 0)));
        assert!(!is_open_at(&s, Weekday::Mon, t(12, 0)));
    }
}
