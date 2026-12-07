//! Time-based speed limits and pause/resume (SPEC §11).
//!
//! Rules use local time. A rule whose end is earlier than its start runs overnight
//! (22:00–06:00): the part after midnight belongs to the day the rule started. Equal start
//! and end mean the whole day. When several rules match, the first one in the list wins.

use crate::config::{parse_hhmm, ScheduleAction, ScheduleRule};

/// A point in the week: day 1 (Monday) … 7 (Sunday), minutes after midnight.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moment {
    pub weekday: u8,
    pub minute: u32,
}

impl Moment {
    pub fn now() -> Moment {
        use chrono::{Datelike, Timelike};
        let t = chrono::Local::now();
        Moment {
            weekday: t.weekday().number_from_monday() as u8,
            minute: t.hour() * 60 + t.minute(),
        }
    }
}

fn on(days: &[u8], d: u8) -> bool {
    days.is_empty() || days.contains(&d)
}

fn covers(r: &ScheduleRule, now: Moment) -> bool {
    let (Some(start), Some(end)) = (parse_hhmm(&r.start), parse_hhmm(&r.end)) else {
        return false;
    };
    let prev = if now.weekday == 1 { 7 } else { now.weekday - 1 };
    if start == end {
        on(&r.days, now.weekday)
    } else if start < end {
        on(&r.days, now.weekday) && (start..end).contains(&now.minute)
    } else {
        (on(&r.days, now.weekday) && now.minute >= start) || (on(&r.days, prev) && now.minute < end)
    }
}

/// Index of the rule in force at `now`.
pub fn active(rules: &[ScheduleRule], now: Moment) -> Option<usize> {
    rules.iter().position(|r| covers(r, now))
}

/// What the scheduler wants at a given moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Desired {
    /// No rule: the user's own limits, nothing paused by the scheduler.
    Normal,
    /// Bytes per second (0 = unlimited).
    Limits {
        down: u64,
        up: u64,
    },
    Paused,
}

pub fn desired(rules: &[ScheduleRule], now: Moment) -> Desired {
    match active(rules, now).map(|i| &rules[i]) {
        None => Desired::Normal,
        Some(r) => match r.action {
            ScheduleAction::Pause => Desired::Paused,
            ScheduleAction::Limit => Desired::Limits {
                down: u64::from(r.download_kbps) * 1024,
                up: u64::from(r.upload_kbps) * 1024,
            },
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(days: &[u8], start: &str, end: &str, action: ScheduleAction) -> ScheduleRule {
        ScheduleRule {
            days: days.to_vec(),
            start: start.into(),
            end: end.into(),
            action,
            download_kbps: 100,
            upload_kbps: 20,
        }
    }

    fn at(weekday: u8, hhmm: &str) -> Moment {
        Moment {
            weekday,
            minute: parse_hhmm(hhmm).unwrap(),
        }
    }

    #[test]
    fn daytime_and_overnight_windows() {
        let day = [rule(&[], "08:00", "18:00", ScheduleAction::Limit)];
        assert_eq!(active(&day, at(3, "07:59")), None);
        assert_eq!(active(&day, at(3, "08:00")), Some(0));
        assert_eq!(active(&day, at(3, "17:59")), Some(0));
        assert_eq!(active(&day, at(3, "18:00")), None);

        // Friday night only: Friday 22:00 → Saturday 06:00.
        let night = [rule(&[5], "22:00", "06:00", ScheduleAction::Pause)];
        assert_eq!(active(&night, at(5, "21:59")), None);
        assert_eq!(active(&night, at(5, "23:30")), Some(0));
        assert_eq!(active(&night, at(6, "05:59")), Some(0));
        assert_eq!(active(&night, at(6, "06:00")), None);
        assert_eq!(
            active(&night, at(5, "03:00")),
            None,
            "Thursday night is not covered"
        );

        // Sunday → Monday wraps around the week.
        let sunday = [rule(&[7], "23:00", "01:00", ScheduleAction::Pause)];
        assert_eq!(active(&sunday, at(1, "00:30")), Some(0));
    }

    #[test]
    fn first_rule_wins_and_desired_state() {
        let rules = [
            rule(&[6, 7], "00:00", "00:00", ScheduleAction::Pause),
            rule(&[], "01:00", "08:00", ScheduleAction::Limit),
        ];
        assert_eq!(desired(&rules, at(6, "03:00")), Desired::Paused);
        assert_eq!(
            desired(&rules, at(2, "03:00")),
            Desired::Limits {
                down: 100 * 1024,
                up: 20 * 1024
            }
        );
        assert_eq!(desired(&rules, at(2, "12:00")), Desired::Normal);
        let broken = [rule(&[], "25:00", "08:00", ScheduleAction::Pause)];
        assert_eq!(desired(&broken, at(2, "03:00")), Desired::Normal);
    }
}
