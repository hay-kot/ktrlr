//! The schedule editor's time picker: the few cron shapes people pick, read back from a manifest's cron, written out
//! again, and put into words for the schedule list. A cron that is none of these shapes is Custom and shows as written.
//! Only the shapes this module writes read back as a preset, so an untouched schedule saves the cron it had.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Repeat {
    Hourly,
    Daily,
    Weekdays,
    Weekly,
    Monthly,
    Custom,
}

pub const REPEATS: [Repeat; 6] = [Repeat::Hourly, Repeat::Daily, Repeat::Weekdays, Repeat::Weekly, Repeat::Monthly, Repeat::Custom];

impl Repeat {
    pub fn label(self) -> &'static str {
        match self {
            Repeat::Hourly => "Hourly",
            Repeat::Daily => "Daily",
            Repeat::Weekdays => "Weekdays",
            Repeat::Weekly => "Weekly",
            Repeat::Monthly => "Monthly",
            Repeat::Custom => "Custom",
        }
    }
}

/// Cron's day numbers, Sunday first; the picker lists Monday first.
pub const WEEK: [(u32, &str, &str); 7] =
    [(1, "Mon", "Mondays"), (2, "Tue", "Tuesdays"), (3, "Wed", "Wednesdays"), (4, "Thu", "Thursdays"), (5, "Fri", "Fridays"), (6, "Sat", "Saturdays"), (0, "Sun", "Sundays")];

/// What the picker holds. The fields a repeat does not use keep their value, so switching back restores it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Timing {
    pub repeat: Repeat,
    pub minute: u32,
    pub hour: u32,
    /// Cron's day of the week: 0 is Sunday.
    pub weekday: u32,
    pub day: u32,
}

impl Default for Timing {
    /// A new schedule: weekdays at 9:00.
    fn default() -> Self {
        Timing { repeat: Repeat::Weekdays, minute: 0, hour: 9, weekday: 1, day: 1 }
    }
}

fn number(field: &str, max: u32) -> Option<u32> {
    if field.is_empty() || field.len() > 2 || !field.chars().all(|ch| ch.is_ascii_digit()) {
        return None;
    }
    field.parse().ok().filter(|n| *n <= max)
}

/// The preset a cron is, or Custom with the default fields.
pub fn read(cron: &str) -> Timing {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    let custom = Timing { repeat: Repeat::Custom, ..Timing::default() };
    let [minute, hour, dom, month, dow] = fields[..] else { return custom };
    let Some(minute) = number(minute, 59) else { return custom };
    let mut timing = Timing { minute, ..Timing::default() };
    match (hour, dom, month, dow) {
        ("*", "*", "*", "*") => timing.repeat = Repeat::Hourly,
        (hour, dom, "*", dow) => {
            let Some(hour) = number(hour, 23) else { return custom };
            timing.hour = hour;
            timing.repeat = match (dom, dow) {
                ("*", "*") => Repeat::Daily,
                ("*", "1-5") => Repeat::Weekdays,
                ("*", day) => match number(day, 6) {
                    Some(day) => {
                        timing.weekday = day;
                        Repeat::Weekly
                    }
                    None => return custom,
                },
                (day, "*") => match number(day, 31).filter(|d| *d >= 1) {
                    Some(day) => {
                        timing.day = day;
                        Repeat::Monthly
                    }
                    None => return custom,
                },
                _ => return custom,
            };
        }
        _ => return custom,
    }
    // A preset must write back the same text, or an untouched schedule would read as edited.
    if write(&timing).as_deref() != Some(fields.join(" ").as_str()) {
        return custom;
    }
    timing
}

/// The cron a preset writes; `None` for Custom, whose cron is typed.
pub fn write(t: &Timing) -> Option<String> {
    let (m, h) = (t.minute, t.hour);
    Some(match t.repeat {
        Repeat::Hourly => format!("{m} * * * *"),
        Repeat::Daily => format!("{m} {h} * * *"),
        Repeat::Weekdays => format!("{m} {h} * * 1-5"),
        Repeat::Weekly => format!("{m} {h} * * {}", t.weekday),
        Repeat::Monthly => format!("{m} {h} {} * *", t.day),
        Repeat::Custom => return None,
    })
}

/// A time of day as the picker shows it: `09:00`.
pub fn clock(hour: u32, minute: u32) -> String {
    format!("{hour:02}:{minute:02}")
}

/// A typed time of day: `9`, `9:30`, `09:30` or `0930`.
pub fn parse_clock(text: &str) -> Option<(u32, u32)> {
    let text = text.trim();
    let (hour, minute) = match text.split_once(':') {
        Some((h, m)) => (h, m),
        None if text.len() == 4 => text.split_at(2),
        None => (text, "0"),
    };
    Some((number(hour, 23)?, if minute.len() == 2 || minute == "0" { number(minute, 59)? } else { return None }))
}

/// A minute past the hour: `0` to `59`, with an optional leading colon.
pub fn parse_minute(text: &str) -> Option<u32> {
    number(text.trim().trim_start_matches(':'), 59)
}

/// A day of the month: `1` to `31`.
pub fn parse_day(text: &str) -> Option<u32> {
    number(text.trim(), 31).filter(|d| *d >= 1)
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

/// When a cron comes due, in words (`Weekdays at 9:00`), or `None` for a cron the picker does not write.
pub fn describe(cron: &str) -> Option<String> {
    let alias = match cron.trim() {
        "@hourly" => Some("0 * * * *"),
        "@daily" | "@midnight" => Some("0 0 * * *"),
        "@weekly" => Some("0 0 * * 0"),
        "@monthly" => Some("0 0 1 * *"),
        _ => None,
    };
    let t = read(alias.unwrap_or(cron));
    let at = format!("{}:{:02}", t.hour, t.minute);
    Some(match t.repeat {
        Repeat::Hourly if t.minute == 0 => "Every hour".to_owned(),
        Repeat::Hourly => format!("Every hour at :{:02}", t.minute),
        Repeat::Daily => format!("Every day at {at}"),
        Repeat::Weekdays => format!("Weekdays at {at}"),
        Repeat::Weekly => format!("{} at {at}", WEEK.iter().find(|(n, _, _)| *n == t.weekday).map_or("Weekly", |(_, _, name)| name)),
        Repeat::Monthly => format!("Monthly on the {} at {at}", ordinal(t.day)),
        Repeat::Custom => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_preset_reads_back_what_it_writes() {
        for cron in ["15 * * * *", "30 2 * * *", "0 9 * * 1-5", "0 18 * * 0", "0 9 1 * *"] {
            let t = read(cron);
            assert_ne!(t.repeat, Repeat::Custom, "{cron}");
            assert_eq!(write(&t).as_deref(), Some(cron));
        }
    }

    #[test]
    fn a_cron_the_picker_does_not_write_stays_custom() {
        for cron in ["0 09 * * 1-5", "*/5 * * * *", "0 9 * * MON", "0 9 * 1 *", "0 9 1 * 1", "@daily", "0 9 * *", "", "0 24 * * *"] {
            assert_eq!(read(cron).repeat, Repeat::Custom, "{cron}");
        }
    }

    #[test]
    fn spaces_between_fields_do_not_matter() {
        assert_eq!(read(" 0  9 * * 1-5 ").repeat, Repeat::Weekdays);
    }

    #[test]
    fn presets_and_aliases_read_as_words_and_the_rest_does_not() {
        assert_eq!(describe("0 9 * * 1-5").as_deref(), Some("Weekdays at 9:00"));
        assert_eq!(describe("30 2 * * *").as_deref(), Some("Every day at 2:30"));
        assert_eq!(describe("0 18 * * 0").as_deref(), Some("Sundays at 18:00"));
        assert_eq!(describe("0 * * * *").as_deref(), Some("Every hour"));
        assert_eq!(describe("5 * * * *").as_deref(), Some("Every hour at :05"));
        assert_eq!(describe("0 9 22 * *").as_deref(), Some("Monthly on the 22nd at 9:00"));
        assert_eq!(describe("0 9 11 * *").as_deref(), Some("Monthly on the 11th at 9:00"));
        assert_eq!(describe("@daily").as_deref(), Some("Every day at 0:00"));
        assert_eq!(describe("*/5 * * * *"), None);
    }

    #[test]
    fn typed_times_parse_in_the_usual_forms() {
        assert_eq!(parse_clock("9"), Some((9, 0)));
        assert_eq!(parse_clock("9:30"), Some((9, 30)));
        assert_eq!(parse_clock("09:05"), Some((9, 5)));
        assert_eq!(parse_clock("0930"), Some((9, 30)));
        assert_eq!(parse_clock("25:00"), None);
        assert_eq!(parse_clock("9:5"), None);
        assert_eq!(parse_clock("nine"), None);
        assert_eq!(parse_minute(":15"), Some(15));
        assert_eq!(parse_minute("60"), None);
        assert_eq!(parse_day("0"), None);
        assert_eq!(parse_day("31"), Some(31));
    }
}
