//! When a job runs: five-field cron expressions, read, checked, turned into
//! the next time they are due, and put in plain words.
//!
//! The fields are cron's, with its lists, ranges, steps and English names,
//! and so is its rule for days: with both a day of the month and a day of
//! the week given, a job runs on either; where one of them begins with `*`, on
//! the days that are in both. Times are the computer's own.
//!
//! **When the clocks change,** a job at a set hour runs once that day: a time
//! that the clocks skip runs as much later as they skip, and one that comes
//! twice runs the first time only. A job that runs right through that part of
//! the day keeps its rhythm: nothing extra for the hour that isn't there, and
//! both times through the one that comes twice.

use jiff::civil::{Date, DateTime};
use jiff::tz::{AmbiguousOffset, TimeZone};
use jiff::{Timestamp, civil};
use koda_state::db::jobs::JobSchedule;

/// How far ahead a due time is looked for, in days: past the forty years that
/// can lie between two February 29ths on the same day of the week.
const LOOK_AHEAD_DAYS: usize = 366 * 41;

/// The longest expression read, in characters.
const MAX_EXPRESSION: usize = 200;

/// The latest year a job may be set for: one past any that is meant.
const LAST_YEAR: i16 = 2200;

/// A schedule that was checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Schedule {
    Cron(Cron),
    Once(Timestamp),
}

impl Schedule {
    /// Read a stored or sent schedule, or say what is wrong with it.
    pub(crate) fn read(schedule: &JobSchedule) -> Result<Self, String> {
        match schedule {
            JobSchedule::Cron(expression) => Cron::parse(expression).map(Self::Cron),
            JobSchedule::Once(at) => Timestamp::from_second(*at)
                .ok()
                .filter(|at| TimeZone::UTC.to_datetime(*at).year() <= LAST_YEAR)
                .map(Self::Once)
                .ok_or_else(|| format!("{at} isn't a time in Unix seconds")),
        }
    }

    /// The first time after `after` that it is due; `None` when there is
    /// none.
    pub(crate) fn next(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        match self {
            Self::Cron(cron) => cron.next(after, tz),
            Self::Once(at) => (*at > after).then_some(*at),
        }
    }

    /// The last time after `after`, up to `until`, that it was due; `None`
    /// when it wasn't.
    pub(crate) fn latest(
        &self,
        after: Timestamp,
        until: Timestamp,
        tz: &TimeZone,
    ) -> Option<Timestamp> {
        match self {
            Self::Cron(cron) => cron.latest(after, until, tz),
            Self::Once(at) => (*at > after && *at <= until).then_some(*at),
        }
    }

    /// The schedule in plain words, as seen at `now`.
    pub(crate) fn words(&self, now: Timestamp, tz: &TimeZone) -> String {
        match self {
            Self::Cron(cron) => cron.words(),
            Self::Once(at) => {
                let (at, now) = (tz.to_datetime(*at), tz.to_datetime(now));
                format!("Once, {} at {}", day_words(at, now), clock(at.time()))
            }
        }
    }
}

/// The time that `text` says, on the computer's own clock unless it names its
/// offset: `2026-12-29T15:00`. One that the clocks skip is as much later, one
/// that comes twice is the first.
pub(crate) fn local_time(text: &str, tz: &TimeZone) -> Result<Timestamp, String> {
    let text = text.trim();
    if let Ok(at) = text.parse::<Timestamp>() {
        return Ok(at);
    }
    text.parse::<DateTime>()
        .and_then(|at| tz.to_ambiguous_timestamp(at).compatible())
        .map_err(|_| format!("{text:?} isn't a time like 2026-12-29T15:00"))
}

/// `at`, in Unix seconds, as a day and a time for the model.
pub(crate) fn moment(at: i64, tz: &TimeZone) -> String {
    let at = Timestamp::from_second(at).unwrap_or_default();
    let at = tz.to_datetime(at);
    at.strftime("%A, %B %-d, %Y at %-I:%M %p").to_string()
}

/// `at`'s day as seen on `now`'s: `today`, a weekday in the days ahead, else
/// its date.
fn day_words(at: DateTime, now: DateTime) -> String {
    let (day, today) = (at.date(), now.date());
    if day == today {
        return "today".into();
    }
    let mut ahead = today;
    for _ in 0..6 {
        let Ok(next) = ahead.tomorrow() else { break };
        ahead = next;
        if day == ahead {
            return DAYS[weekday(day)].into();
        }
    }
    let date = format!("{} {}", MONTHS[at.month() as usize - 1], at.day());
    if at.year() == now.year() {
        date
    } else {
        format!("{date}, {}", at.year())
    }
}

const DAYS: [&str; 7] = [
    "Sunday",
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
];
const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

fn weekday(date: Date) -> usize {
    date.weekday().to_sunday_zero_offset() as usize
}

/// A time as `8:30 AM`.
fn clock(time: civil::Time) -> String {
    let (hour, half) = match time.hour() {
        0 => (12, "AM"),
        hour @ 1..=11 => (hour, "AM"),
        12 => (12, "PM"),
        hour => (hour - 12, "PM"),
    };
    format!("{hour}:{:02} {half}", time.minute())
}

/// One field: the values it takes, one bit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Field {
    bits: u64,
    /// It begins with `*`, which decides how the two day fields combine.
    star: bool,
    /// It is `*/n`, or `*` as a step of one.
    step: Option<u32>,
}

/// What a field may hold.
struct Kind {
    name: &'static str,
    first: u32,
    last: u32,
    /// Names for its values, from `first` on, whole or by their first three
    /// letters.
    names: &'static [&'static str],
}

const MINUTE: Kind = Kind {
    name: "minute",
    first: 0,
    last: 59,
    names: &[],
};
const HOUR: Kind = Kind {
    name: "hour",
    first: 0,
    last: 23,
    names: &[],
};
const MONTH_DAY: Kind = Kind {
    name: "day of the month",
    first: 1,
    last: 31,
    names: &[],
};
const MONTH: Kind = Kind {
    name: "month",
    first: 1,
    last: 12,
    names: &MONTHS,
};
/// 7 is Sunday too.
const WEEK_DAY: Kind = Kind {
    name: "day of the week",
    first: 0,
    last: 7,
    names: &DAYS,
};

impl Kind {
    fn value(&self, text: &str) -> Result<u32, String> {
        let named = || {
            let at = self.names.iter().position(|name| {
                let short = name.get(..3).unwrap_or(name);
                [name, short].iter().any(|n| n.eq_ignore_ascii_case(text))
            })?;
            Some(self.first + at as u32)
        };
        let digits = !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
        digits
            .then(|| text.parse().ok())
            .flatten()
            .or_else(named)
            .filter(|value| (self.first..=self.last).contains(value))
            .ok_or_else(|| self.wrong(text))
    }

    fn wrong(&self, text: &str) -> String {
        let named = match self.names {
            [first, .., last] => format!(", or {first} to {last}"),
            _ => String::new(),
        };
        format!(
            "{text:?} can't be the {}: it goes from {} to {}{named}",
            self.name, self.first, self.last
        )
    }

    fn parse(&self, text: &str) -> Result<Field, String> {
        let mut bits = 0u64;
        for part in text.split(',') {
            let (range, step) = match part.split_once('/') {
                Some((range, step)) => {
                    let step = step.parse().ok().filter(|step| *step > 0);
                    let step: u32 = step.ok_or_else(|| {
                        format!("{part:?} in the {} has no step above 0", self.name)
                    })?;
                    (range, Some(step))
                }
                None => (part, None),
            };
            let (from, to) = match range.split_once('-') {
                _ if range == "*" => (self.first, self.last),
                Some((from, to)) => (self.value(from)?, self.value(to)?),
                // As cron reads `5/15`: from 5 on.
                None if step.is_some() => (self.value(range)?, self.last),
                None => {
                    let value = self.value(range)?;
                    (value, value)
                }
            };
            // Friday to Sunday, whose number is 7 there.
            let to = if from > to && to == 0 && self.last == 7 {
                7
            } else {
                to
            };
            if from > to {
                return Err(format!("{range:?} in the {} runs backwards", self.name));
            }
            for value in (from..=to).step_by(step.unwrap_or(1) as usize) {
                bits |= 1 << value;
            }
        }
        let step = match text.strip_prefix('*') {
            Some("") => Some(1),
            Some(rest) => rest.strip_prefix('/').and_then(|step| step.parse().ok()),
            None => None,
        };
        Ok(Field {
            bits,
            star: text.starts_with('*'),
            step,
        })
    }
}

impl Field {
    fn has(&self, value: impl TryInto<u32>) -> bool {
        value
            .try_into()
            .is_ok_and(|value| value < 64 && self.bits & (1 << value) != 0)
    }

    fn values(&self) -> Vec<u32> {
        (0..64).filter(|value| self.has(*value)).collect()
    }

    /// Whether it takes every value: `*`.
    fn any(&self) -> bool {
        self.step == Some(1)
    }
}

/// A cron expression.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Cron {
    /// As it was written, one space between fields.
    text: String,
    minute: Field,
    hour: Field,
    month_day: Field,
    month: Field,
    week_day: Field,
}

impl Cron {
    /// Read `text`, or say what is wrong with it in words a person or the
    /// model can act on.
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        if text.chars().count() > MAX_EXPRESSION {
            return Err(format!(
                "a schedule can have at most {MAX_EXPRESSION} characters"
            ));
        }
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, month_day, month, week_day] = fields[..] else {
            return Err(format!(
                "a schedule has five fields (minute, hour, day of the month, month, day of the \
                 week), such as \"30 8 * * 1-5\"; {text:?} has {}",
                fields.len()
            ));
        };
        let mut week_day = WEEK_DAY.parse(week_day)?;
        // 7 is Sunday, as 0 is.
        if week_day.has(7u32) {
            week_day.bits = (week_day.bits | 1) & !(1 << 7);
        }
        let cron = Self {
            text: fields.join(" "),
            minute: MINUTE.parse(minute)?,
            hour: HOUR.parse(hour)?,
            month_day: MONTH_DAY.parse(month_day)?,
            month: MONTH.parse(month)?,
            week_day,
        };
        // The 31st of February, say.
        if cron.next(Timestamp::UNIX_EPOCH, &TimeZone::UTC).is_none() {
            return Err(format!("{:?} never comes", cron.text));
        }
        Ok(cron)
    }

    /// The expression, one space between its fields.
    pub(crate) fn text(&self) -> &str {
        &self.text
    }

    fn on(&self, date: Date) -> bool {
        let month_day = self.month_day.has(date.day());
        let week_day = self.week_day.has(weekday(date) as u32);
        let day = if self.month_day.star || self.week_day.star {
            month_day && week_day
        } else {
            month_day || week_day
        };
        day && self.month.has(date.month())
    }

    fn next(&self, after: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        // From the day before: a time that the clocks skip can move past
        // midnight.
        let today = tz.to_datetime(after).date();
        let mut date = today.yesterday().unwrap_or(today);
        for _ in 0..LOOK_AHEAD_DAYS {
            if self.on(date)
                && let Some(first) = self.times(date, tz).filter(|at| *at > after).min()
            {
                return Some(first);
            }
            date = date.tomorrow().ok()?;
        }
        None
    }

    fn latest(&self, after: Timestamp, until: Timestamp, tz: &TimeZone) -> Option<Timestamp> {
        let first = tz.to_datetime(after).date();
        // From the day before, as `next` begins.
        let first = first.yesterday().unwrap_or(first);
        let mut date = tz.to_datetime(until).date();
        while date >= first {
            let due = self
                .times(date, tz)
                .filter(|at| *at > after && *at <= until);
            if self.on(date)
                && let Some(last) = due.max()
            {
                return Some(last);
            }
            date = date.yesterday().ok()?;
        }
        None
    }

    /// When it is due on `date`: not in order on a day the clocks go back.
    fn times<'a>(&'a self, date: Date, tz: &'a TimeZone) -> impl Iterator<Item = Timestamp> + 'a {
        let hours = (0..24i8).filter(|hour| self.hour.has(*hour));
        hours
            .flat_map(|hour| {
                let minutes = (0..60i8).filter(|minute| self.minute.has(*minute));
                minutes.map(move |minute| (hour, minute))
            })
            .flat_map(move |(hour, minute)| {
                let at = tz.to_ambiguous_timestamp(date.at(hour, minute, 0, 0));
                let runs_at = |hour: i8| self.hour.has(hour.rem_euclid(24));
                let through = runs_at(hour - 1) && runs_at(hour + 1);
                let [first, second] = match at.offset() {
                    AmbiguousOffset::Unambiguous { .. } => [at.compatible().ok(), None],
                    // Skipped: moved on, unless the job runs right through.
                    AmbiguousOffset::Gap { .. } => {
                        [at.compatible().ok().filter(|_| !through), None]
                    }
                    // Twice: both only for a job that runs right through.
                    AmbiguousOffset::Fold { .. } => {
                        [at.earlier().ok(), at.later().ok().filter(|_| through)]
                    }
                };
                [first, second].into_iter().flatten()
            })
    }

    /// The schedule in plain words, or the expression itself for one that
    /// has no short ones.
    fn words(&self) -> String {
        self.plain()
            .unwrap_or_else(|| format!("On the schedule {}", self.text))
    }

    fn plain(&self) -> Option<String> {
        let days = self.day_words()?;
        let minutes = self.minute.values();
        // Every so many minutes, all day.
        if self.hour.any()
            && let Some(step) = self.minute.step
        {
            // `*/7` isn't every 7 minutes: it starts anew each hour.
            if 60 % step != 0 {
                return None;
            }
            let every = match step {
                1 => "Every minute".to_string(),
                step => format!("Every {step} minutes"),
            };
            return Some(match days {
                Days::Every => every,
                Days::On(days) => format!("{every}, {}", days.to_ascii_lowercase_first()),
            });
        }
        let [minute] = minutes[..] else { return None };
        // Every so many hours.
        if let Some(step) = self.hour.step.filter(|step| *step < 24) {
            if 24 % step != 0 {
                return None;
            }
            let mut every = match step {
                1 => "Every hour".to_string(),
                step => format!("Every {step} hours"),
            };
            if minute != 0 {
                every.push_str(&format!(" at :{minute:02}"));
            }
            return Some(match days {
                Days::Every => every,
                Days::On(days) => format!("{every}, {}", days.to_ascii_lowercase_first()),
            });
        }
        let hours = self.hour.values();
        if hours.len() > 4 {
            return None;
        }
        let times: Vec<String> = hours
            .iter()
            .map(|hour| clock(civil::time(*hour as i8, minute as i8, 0, 0)))
            .collect();
        let days = match days {
            Days::Every => "Every day".to_string(),
            Days::On(days) => days,
        };
        Some(format!("{days} at {}", listed(&times)))
    }

    /// The days it runs on; `None` for ones that take more than a few words.
    fn day_words(&self) -> Option<Days> {
        if !self.month.any() {
            return None;
        }
        if self.week_day.any() {
            if self.month_day.any() {
                return Some(Days::Every);
            }
            let days = self.month_day.values();
            if days.len() > 4 {
                return None;
            }
            let days: Vec<String> = days.into_iter().map(ordinal).collect();
            return Some(Days::On(format!("The {} of each month", listed(&days))));
        }
        if !self.month_day.any() {
            return None;
        }
        // Sunday last, as 7.
        let mut days: Vec<u32> = self.week_day.values();
        if days.first() == Some(&0) {
            days.remove(0);
            days.push(7);
        }
        let name = |day: u32| DAYS[day as usize % 7];
        Some(Days::On(match days[..] {
            [1, 2, 3, 4, 5, 6, 7] => return Some(Days::Every),
            [1, 2, 3, 4, 5] => "Weekdays".into(),
            [6, 7] => "Weekends".into(),
            [first, .., last] if days.len() > 2 && (last - first) as usize == days.len() - 1 => {
                format!("{} to {}", name(first), name(last))
            }
            _ => {
                let days: Vec<String> = days.iter().map(|day| format!("{}s", name(*day))).collect();
                listed(&days)
            }
        }))
    }
}

/// The days a schedule names.
enum Days {
    Every,
    On(String),
}

/// `days` after a comma: only `The` and the groups lose their capital, as a
/// day's own name keeps it.
trait LowercaseFirst {
    fn to_ascii_lowercase_first(&self) -> String;
}

impl LowercaseFirst for String {
    fn to_ascii_lowercase_first(&self) -> String {
        for word in ["The ", "Weekdays", "Weekends"] {
            if let Some(rest) = self.strip_prefix(word) {
                return format!("{}{rest}", word.to_ascii_lowercase());
            }
        }
        self.clone()
    }
}

/// `a`, `a and b`, `a, b and c`.
fn listed(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [one] => one.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}

fn ordinal(day: u32) -> String {
    let end = match day {
        1 | 21 | 31 => "st",
        2 | 22 => "nd",
        3 | 23 => "rd",
        _ => "th",
    };
    format!("{day}{end}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Texas: the clocks go from 2:00 to 3:00 on March 8, 2026 and from 2:00
    /// back to 1:00 on November 1, 2026.
    fn texas() -> TimeZone {
        TimeZone::posix("CST6CDT,M3.2.0,M11.1.0").unwrap()
    }

    /// The moment `local`, a time with its offset.
    fn at(local: &str) -> Timestamp {
        local.parse().unwrap()
    }

    /// The first `count` times `expression` is due after `after`.
    fn due(expression: &str, after: &str, count: usize) -> Vec<Timestamp> {
        let cron = Cron::parse(expression).unwrap();
        let mut last = at(after);
        (0..count)
            .map(|_| {
                last = cron.next(last, &texas()).unwrap();
                last
            })
            .collect()
    }

    #[test]
    fn the_next_times_of_a_schedule() {
        // 2026-12-26 is a Saturday.
        let now = "2026-12-26T10:00:00-06:00";
        for (expression, expected) in [
            (
                "30 8 * * 1-4",
                &["2026-12-28T08:30:00-06:00", "2026-12-29T08:30:00-06:00"][..],
            ),
            ("30 8 * * mon-THU", &["2026-12-28T08:30:00-06:00"]),
            // Later the same day, and not the very moment it is.
            (
                "0 10,18 * * *",
                &["2026-12-26T18:00:00-06:00", "2026-12-27T10:00:00-06:00"],
            ),
            (
                "*/10 * * * *",
                &["2026-12-26T10:10:00-06:00", "2026-12-26T10:20:00-06:00"],
            ),
            (
                "5/20 * * * *",
                &["2026-12-26T10:05:00-06:00", "2026-12-26T10:25:00-06:00"],
            ),
            // Sunday by either number.
            (
                "0 9 * * 7",
                &["2026-12-27T09:00:00-06:00", "2027-01-03T09:00:00-06:00"],
            ),
            ("0 9 * * 0", &["2026-12-27T09:00:00-06:00"]),
            // Months without a 31st are left out.
            (
                "0 0 31 * *",
                &[
                    "2026-12-31T00:00:00-06:00",
                    "2027-01-31T00:00:00-06:00",
                    "2027-03-31T00:00:00-05:00",
                ],
            ),
            (
                "0 0 29 feb *",
                &["2028-02-29T00:00:00-06:00", "2032-02-29T00:00:00-06:00"],
            ),
            // A leap day that is a Sunday.
            (
                "0 0 29 2 */7",
                &["2032-02-29T00:00:00-06:00", "2060-02-29T00:00:00-06:00"],
            ),
            (
                "0 9 * * fri-Sunday",
                &["2026-12-27T09:00:00-06:00", "2027-01-01T09:00:00-06:00"],
            ),
            // Both days where one begins with `*`: the odd Mondays.
            (
                "0 9 */2 * 1",
                &["2027-01-11T09:00:00-06:00", "2027-01-25T09:00:00-06:00"],
            ),
            // Either day, as in cron: the 1st, and every Monday.
            (
                "0 6 1 * 1",
                &[
                    "2026-12-28T06:00:00-06:00",
                    "2027-01-01T06:00:00-06:00",
                    "2027-01-04T06:00:00-06:00",
                ],
            ),
        ] {
            let expected: Vec<Timestamp> = expected.iter().map(|time| at(time)).collect();
            assert_eq!(
                due(expression, now, expected.len()),
                expected,
                "{expression}"
            );
        }
    }

    #[test]
    fn a_set_hour_runs_once_on_the_days_the_clocks_change() {
        // 2:30 isn't there on March 8: it runs an hour later that day.
        assert_eq!(
            due("30 2 * * *", "2026-03-07T12:00:00-06:00", 2),
            [
                at("2026-03-08T03:30:00-05:00"),
                at("2026-03-09T02:30:00-05:00")
            ]
        );
        // Moved onto another time of its own, it still runs once.
        assert_eq!(
            due("30 2,3 * * *", "2026-03-07T12:00:00-06:00", 2),
            [
                at("2026-03-08T03:30:00-05:00"),
                at("2026-03-09T02:30:00-05:00")
            ]
        );
        // 1:30 comes twice on November 1: only the first counts.
        assert_eq!(
            due("30 1 * * *", "2026-10-31T12:00:00-05:00", 2),
            [
                at("2026-11-01T01:30:00-05:00"),
                at("2026-11-02T01:30:00-06:00")
            ]
        );
        // Asked in between the two, it is due the next day.
        assert_eq!(
            due("30 1 * * *", "2026-11-01T01:10:00-06:00", 1),
            [at("2026-11-02T01:30:00-06:00")]
        );
    }

    #[test]
    fn a_job_that_runs_through_keeps_its_rhythm_when_the_clocks_change() {
        assert_eq!(
            due("0 * * * *", "2026-03-08T00:30:00-06:00", 3),
            [
                at("2026-03-08T01:00:00-06:00"),
                at("2026-03-08T03:00:00-05:00"),
                at("2026-03-08T04:00:00-05:00")
            ]
        );
        assert_eq!(
            due("*/30 * * * *", "2026-11-01T00:45:00-05:00", 5),
            [
                at("2026-11-01T01:00:00-05:00"),
                at("2026-11-01T01:30:00-05:00"),
                at("2026-11-01T01:00:00-06:00"),
                at("2026-11-01T01:30:00-06:00"),
                at("2026-11-01T02:00:00-06:00")
            ]
        );
        // Not all day, but before and after the hour that comes twice.
        assert_eq!(
            due("50 0-6 * * *", "2026-11-01T00:55:00-05:00", 3),
            [
                at("2026-11-01T01:50:00-05:00"),
                at("2026-11-01T01:50:00-06:00"),
                at("2026-11-01T02:50:00-06:00")
            ]
        );
        // Two set hours, one of them twice.
        assert_eq!(
            due("0 1,2 * * *", "2026-11-01T00:55:00-05:00", 2),
            [
                at("2026-11-01T01:00:00-05:00"),
                at("2026-11-01T02:00:00-06:00")
            ]
        );
        assert_eq!(
            due("0 0,1 * * *", "2026-11-01T00:55:00-05:00", 2),
            [
                at("2026-11-01T01:00:00-05:00"),
                at("2026-11-02T00:00:00-06:00")
            ]
        );
    }

    /// Clocks that move by half an hour, and at midnight.
    #[test]
    fn a_skipped_time_moves_by_what_the_clocks_skip() {
        let next = |tz: &TimeZone, expression: &str, after: &str| {
            Cron::parse(expression).unwrap().next(at(after), tz)
        };
        // Lord Howe goes from 2:00 to 2:30 on October 4, 2026.
        let howe = TimeZone::posix("<+1030>-10:30<+11>-11,M10.1.0,M4.1.0").unwrap();
        let before = "2026-10-04T01:30:00+10:30";
        assert_eq!(
            next(&howe, "0 2 * * *", before),
            Some(at("2026-10-04T02:30:00+11:00"))
        );
        assert_eq!(
            next(&howe, "0 * * * *", before),
            Some(at("2026-10-04T03:00:00+11:00")),
            "an hourly job has nothing at 2:30"
        );
        // Greenland goes from 23:00 to midnight on March 28, 2026: a time
        // moved into the next day is still due once that day has begun.
        let nuuk = TimeZone::posix("<-02>2<-01>,M3.5.0/-1,M10.5.0/0").unwrap();
        for after in ["2026-03-28T22:00:00-02:00", "2026-03-29T00:00:00-01:00"] {
            assert_eq!(
                next(&nuuk, "30 23 * * *", after),
                Some(at("2026-03-29T00:30:00-01:00")),
                "{after}"
            );
        }
        // Moved into a day that isn't one of the job's.
        assert_eq!(
            next(&nuuk, "30 0,23 * * 6", "2026-03-28T22:00:00-02:00"),
            Some(at("2026-03-29T00:30:00-01:00"))
        );
    }

    /// The one run that makes up for those missed: the last of them.
    #[test]
    fn the_last_missed_time() {
        let tz = texas();
        for (expression, after, until, expected) in [
            // Three nights asleep.
            (
                "30 8 * * *",
                "2026-12-23T09:00:00-06:00",
                "2026-12-26T10:00:00-06:00",
                Some("2026-12-26T08:30:00-06:00"),
            ),
            (
                "30 8 * * *",
                "2026-12-23T09:00:00-06:00",
                "2026-12-26T08:00:00-06:00",
                Some("2026-12-25T08:30:00-06:00"),
            ),
            (
                "*/10 * * * *",
                "2026-12-19T10:00:00-06:00",
                "2026-12-26T10:05:00-06:00",
                Some("2026-12-26T10:00:00-06:00"),
            ),
            // Due this very second, but not at the one it is counted from.
            (
                "0 10 * * *",
                "2026-12-26T09:00:00-06:00",
                "2026-12-26T10:00:00-06:00",
                Some("2026-12-26T10:00:00-06:00"),
            ),
            (
                "0 10 * * *",
                "2026-12-26T10:00:00-06:00",
                "2026-12-26T11:00:00-06:00",
                None,
            ),
            // Moved by the clocks.
            (
                "30 2 * * *",
                "2026-03-07T12:00:00-06:00",
                "2026-03-08T12:00:00-05:00",
                Some("2026-03-08T03:30:00-05:00"),
            ),
        ] {
            let cron = Cron::parse(expression).unwrap();
            assert_eq!(
                cron.latest(at(after), at(until), &tz),
                expected.map(at),
                "{expression} {after}"
            );
        }
    }

    /// The same job in another time zone is due at that zone's hour.
    #[test]
    fn a_time_is_the_computers_own() {
        let cron = Cron::parse("0 9 * * *").unwrap();
        let now = at("2026-12-26T10:00:00-06:00");
        let berlin = TimeZone::posix("CET-1CEST,M3.5.0,M10.5.0/3").unwrap();
        assert_eq!(
            cron.next(now, &texas()),
            Some(at("2026-12-27T09:00:00-06:00"))
        );
        assert_eq!(
            cron.next(now, &berlin),
            Some(at("2026-12-27T09:00:00+01:00"))
        );
    }

    #[test]
    fn a_bad_expression_says_what_is_wrong() {
        for (expression, says) in [
            ("0 9 * *", "has 4"),
            ("", "has 0"),
            ("60 9 * * *", "\"60\" can't be the minute"),
            ("0 24 * * *", "\"24\" can't be the hour"),
            ("0 9 0 * *", "\"0\" can't be the day of the month"),
            ("0 9 * * 8", "\"8\" can't be the day of the week"),
            (
                "0 9 * * mondays",
                "\"mondays\" can't be the day of the week",
            ),
            ("0 9 * * -1", "\"\" can't be the day of the week"),
            ("*/0 * * * *", "no step above 0"),
            ("*/x * * * *", "no step above 0"),
            ("0 17-9 * * *", "runs backwards"),
            ("0 9 31 2 *", "never comes"),
            ("@daily", "has 1"),
        ] {
            let error = Cron::parse(expression).unwrap_err();
            assert!(error.contains(says), "{expression}: {error}");
        }
        let long = format!("{} 9 * * *", "0,".repeat(MAX_EXPRESSION));
        assert!(Cron::parse(&long).unwrap_err().contains("at most 200"));
        // Past what the clock can hold, and past any time that is meant.
        for at in [i64::MAX, 10_000_000_000] {
            assert!(Schedule::read(&JobSchedule::Once(at)).is_err(), "{at}");
        }
    }

    #[test]
    fn a_schedule_in_plain_words() {
        for (expression, words) in [
            ("30 8 * * 1-4", "Monday to Thursday at 8:30 AM"),
            ("0 9 * * 1-5", "Weekdays at 9:00 AM"),
            ("0 9 * * 6,0", "Weekends at 9:00 AM"),
            ("0 10 * * 1", "Mondays at 10:00 AM"),
            (
                "0 10 * * 1,3,5",
                "Mondays, Wednesdays and Fridays at 10:00 AM",
            ),
            ("0 9 * * 5-7", "Friday to Sunday at 9:00 AM"),
            ("0 9 * * 0,3", "Wednesdays and Sundays at 9:00 AM"),
            ("5 */24 * * *", "Every day at 12:05 AM"),
            ("0 12,0 * * *", "Every day at 12:00 AM and 12:00 PM"),
            ("0 0 * * 0-7", "Every day at 12:00 AM"),
            ("*/10 * * * *", "Every 10 minutes"),
            ("* * * * *", "Every minute"),
            ("*/15 * * * 1-5", "Every 15 minutes, weekdays"),
            ("*/15 * * * 1", "Every 15 minutes, Mondays"),
            ("0 * * * *", "Every hour"),
            ("5 */6 * * *", "Every 6 hours at :05"),
            ("0 16 1,15 * *", "The 1st and 15th of each month at 4:00 PM"),
            // No short words, or none that would be true.
            ("*/7 * * * *", "On the schedule */7 * * * *"),
            ("0 */5 * * *", "On the schedule 0 */5 * * *"),
            ("0 9-17 * * *", "On the schedule 0 9-17 * * *"),
            ("0  9 1 1  *", "On the schedule 0 9 1 1 *"),
            ("0 6 1 * 1", "On the schedule 0 6 1 * 1"),
        ] {
            assert_eq!(
                Cron::parse(expression).unwrap().words(),
                words,
                "{expression}"
            );
        }
    }

    #[test]
    fn a_single_time_in_plain_words() {
        let now = at("2026-12-26T10:00:00-06:00");
        for (time, words) in [
            ("2026-12-26T15:00:00-06:00", "Once, today at 3:00 PM"),
            ("2026-12-29T15:00:00-06:00", "Once, Tuesday at 3:00 PM"),
            // A week on, the weekday would be read as today.
            (
                "2027-01-02T08:05:00-06:00",
                "Once, January 2, 2027 at 8:05 AM",
            ),
            ("2026-12-20T15:00:00-06:00", "Once, December 20 at 3:00 PM"),
        ] {
            let schedule = Schedule::Once(at(time));
            assert_eq!(schedule.words(now, &texas()), words);
        }
        let once = Schedule::Once(now);
        assert_eq!(
            once.next(at("2026-12-26T09:59:59-06:00"), &texas()),
            Some(now)
        );
        assert_eq!(once.next(now, &texas()), None, "its time has come");
    }
}
