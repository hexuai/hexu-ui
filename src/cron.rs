//! Convert cron to English and back using daemon rules. Five numeric fields, no names, Sunday = 0. If
//! neither day field starts with `*`, either can match.

const FIELDS: [(&str, u32, u32); 5] =
    [("minute", 0, 59), ("hour", 0, 23), ("day of month", 1, 31), ("month", 1, 12), ("weekday", 0, 6)];
const WEEKDAYS: [&str; 7] =
    ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September",
    "October", "November", "December",
];

/// What the five fields are for, and what may stand in them.
pub const SYNTAX: &str = "Five fields: minute (0-59), hour (0-23), day of month (1-31), month (1-12), \
weekday (0-6, Sunday is 0). * means any, 1,15 a list, 9-17 a range, */5 every fifth.";

/// The five fields of a valid expression.
pub fn parse(expression: &str) -> Result<[&str; 5], String> {
    let fields: Vec<&str> = expression.split_whitespace().collect();
    let fields: [&str; 5] =
        fields.try_into().map_err(|_| "A cron expression has 5 fields".to_owned())?;
    for (field, (name, min, max)) in fields.iter().zip(FIELDS) {
        let number = |text: &str| {
            text.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| text.parse::<u32>().ok())
                .flatten()
                .filter(|n| (min..=max).contains(n))
                .ok_or_else(|| format!("The {name} field takes {min}-{max}, not \"{text}\""))
        };
        for part in field.split(',') {
            let (base, step) = part.split_once('/').map_or((part, None), |(b, s)| (b, Some(s)));
            if let Some(step) = step
                && (step.starts_with('0') || step.parse::<u32>().map_or(true, |n| n == 0))
            {
                return Err(format!("\"{part}\" has no valid step"));
            }
            if base == "*" {
                continue;
            }
            if let Some((from, to)) = base.split_once('-') {
                if number(from)? > number(to)? {
                    return Err(format!("The range \"{base}\" runs backwards"));
                }
            } else {
                number(base)?;
                if step.is_some() {
                    return Err(format!("\"{part}\": a step needs * or a range before the /"));
                }
            }
        }
    }
    Ok(fields)
}

fn value_name(field: usize, value: &str) -> String {
    let n: usize = value.parse().unwrap_or(0);
    match field {
        0 => format!(":{n:02}"),
        1 => format!("{n:02}:00"),
        3 => MONTHS.get(n.wrapping_sub(1)).map_or_else(|| value.to_owned(), |m| (*m).to_owned()),
        4 => WEEKDAYS.get(n).map_or_else(|| value.to_owned(), |d| (*d).to_owned()),
        _ => n.to_string(),
    }
}

fn join(mut words: Vec<String>) -> String {
    let last = words.pop().unwrap_or_default();
    if words.is_empty() { last } else { format!("{} and {last}", words.join(", ")) }
}

/// One field on its own, such as `"every 5 minutes"` or `"Monday through Friday"`.
fn phrase(field: usize, text: &str) -> String {
    let unit = ["minute", "hour", "day", "month", "weekday"][field];
    let parts = text.split(',').map(|part| {
        let (base, step) = part.split_once('/').map_or((part, None), |(b, s)| (b, Some(s)));
        let every = match step {
            None | Some("1") => format!("every {unit}"),
            Some(n) => format!("every {n} {unit}s"),
        };
        match base.split_once('-') {
            _ if base == "*" => every,
            Some((from, to)) => {
                let range = format!("{} through {}", value_name(field, from), value_name(field, to));
                if step.is_some() { format!("{every} from {range}") } else { range }
            }
            None => value_name(field, base),
        }
    });
    join(parts.collect())
}

/// The plain numbers of a field that lists nothing else.
fn numbers(text: &str) -> Option<Vec<u32>> {
    text.split(',').map(|part| part.parse().ok()).collect()
}

fn step_of(text: &str) -> Option<u32> {
    text.strip_prefix("*/")?.parse().ok()
}

/// The time of day, and whether it names clock times that need a time zone.
fn time_phrase(minute: &str, hour: &str) -> (String, bool) {
    let one_minute = numbers(minute).filter(|m| m.len() == 1).map(|m| m[0]);
    if let (Some(m), Some(hours)) = (one_minute, numbers(hour)) {
        return (join(hours.iter().map(|h| format!("{h:02}:{m:02}")).collect()), true);
    }
    // A step that does not divide its cycle starts over early, so say where it is counted.
    let every = |n: u32, unit: &str, cycle: u32, whole: &str| {
        let restart = if cycle % n == 0 { String::new() } else { format!(" of each {whole}") };
        format!("Every {n} {unit}s{restart}")
    };
    let text = match (minute, hour, one_minute) {
        ("*", "*", _) => "Every minute".to_owned(),
        (_, "*", _) if step_of(minute).is_some_and(|n| n > 1) => {
            every(step_of(minute).unwrap_or(1), "minute", 60, "hour")
        }
        (_, "*", Some(0)) => "Every hour".to_owned(),
        (_, "*", Some(m)) => format!("Every hour at :{m:02}"),
        (_, _, Some(m)) if step_of(hour).is_some_and(|n| n > 1) => {
            let base = every(step_of(hour).unwrap_or(1), "hour", 24, "day");
            if m == 0 { base } else { format!("{base} at :{m:02}") }
        }
        _ => {
            let minutes = match numbers(minute) {
                Some(_) => format!("At {}", phrase(0, minute)),
                None => capital(&phrase(0, minute)),
            };
            match hour {
                "*" => format!("{minutes} of every hour"),
                _ => format!("{minutes}, during hours {}", phrase(1, hour)),
            }
        }
    };
    (text, false)
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |c| c.to_uppercase().chain(chars).collect())
}

/// Sentence form of expression with `zone` after clock times (`None` if invalid).
pub fn describe(expression: &str, zone: &str) -> Option<String> {
    let [minute, hour, dom, month, dow] = parse(expression).ok()?;
    let (time, clock) = time_phrase(minute, hour);
    let zone = if clock { format!(" {zone}") } else { String::new() };
    let days = match dow {
        "*" => None,
        "1-5" => Some("weekdays".to_owned()),
        "0,6" | "6,0" => Some("weekends".to_owned()),
        _ => Some(match numbers(dow) {
            Some(list) => join(list.iter().map(|d| format!("{}s", value_name(4, &d.to_string()))).collect()),
            None => phrase(4, dow),
        }),
    };
    if clock && dom == "*" && month == "*" {
        let days = days.map_or_else(|| "Daily".to_owned(), |d| capital(&d));
        return Some(format!("{days} at {time}{zone}"));
    }
    let time = if clock { format!("At {time}{zone}") } else { time };
    let dates = (dom != "*").then(|| match numbers(dom) {
        Some(list) if list.len() == 1 => format!("day {} of the month", list[0]),
        Some(_) => format!("days {} of the month", phrase(2, dom)),
        None => format!("{} of the month", phrase(2, dom)),
    });
    let either = !dom.starts_with('*') && !dow.starts_with('*');
    let mut sentence = time;
    match (dates, days) {
        (Some(dates), Some(days)) if either => sentence += &format!(", on {dates} or on {days}"),
        (Some(dates), Some(days)) => sentence += &format!(", on {dates} if it falls on {days}"),
        (Some(dates), None) => sentence += &format!(", on {dates}"),
        (None, Some(days)) => sentence += &format!(", on {days}"),
        (None, None) => {}
    }
    if month != "*" {
        sentence += &format!(", in {}", phrase(3, month));
    }
    Some(sentence)
}

/// The expression in words that read back as it, or else itself.
pub fn plain(expression: &str) -> String {
    describe(expression, "")
        .map(|said| said.replace(" ,", ",").trim().to_owned())
        .filter(|said| read(said).as_deref() == Ok(expression))
        .unwrap_or_else(|| expression.to_owned())
}

/// Each field with what it means, for showing under the expression.
pub fn explain(expression: &str) -> Option<[(&'static str, String, String); 5]> {
    let fields = parse(expression).ok()?;
    Some(std::array::from_fn(|i| {
        let meaning = if fields[i] == "*" { format!("any {}", FIELDS[i].0) } else { phrase(i, fields[i]) };
        (FIELDS[i].0, fields[i].to_owned(), meaning)
    }))
}

const UNREAD: &str = "Try \"every 15 minutes\", \"weekdays at 9:30\", \"mondays and fridays at 5pm\" \
or \"on the 1st at midnight\"";

fn named(word: &str, names: &[&str]) -> Option<usize> {
    let word = word.strip_suffix('s').filter(|w| w.len() >= 3).unwrap_or(word);
    names.iter().position(|name| {
        let name = name.to_ascii_lowercase();
        word.len() >= 3 && (name == word || name[..3] == *word || (word == "tues" || word == "thur") && name.starts_with(word))
    })
}

/// `9`, `9:30`, `9am`, `17:00`, `noon`, `midnight`, as hour and minute.
pub fn clock(word: &str) -> Option<(u32, u32)> {
    match word {
        "noon" => return Some((12, 0)),
        "midnight" => return Some((0, 0)),
        _ => {}
    }
    let (digits, half) = if let Some(rest) = word.strip_suffix("am") {
        (rest, Some(0))
    } else if let Some(rest) = word.strip_suffix("pm") {
        (rest, Some(12))
    } else {
        (word, None)
    };
    let (hour, minute) = match digits.split_once(':') {
        Some((h, m)) if m.len() == 2 => (h.parse::<u32>().ok()?, m.parse::<u32>().ok()?),
        Some(_) => return None,
        None => (digits.parse::<u32>().ok()?, 0),
    };
    let hour = match half {
        Some(add) if (1..=12).contains(&hour) => hour % 12 + add,
        Some(_) => return None,
        None => hour,
    };
    (hour < 24 && minute < 60).then_some((hour, minute))
}

fn list(values: &[u32]) -> String {
    let mut values = values.to_vec();
    values.sort_unstable();
    values.dedup();
    values.iter().map(u32::to_string).collect::<Vec<_>>().join(",")
}

/// Converts English to cron. Reject any unknown word to avoid scheduling the wrong time.
pub fn from_english(text: &str) -> Result<String, String> {
    let lower = text.to_ascii_lowercase().replace([',', '&'], " and ").replace("a.m.", "am").replace("p.m.", "pm");
    let mut words: Vec<String> = Vec::new();
    for word in lower.split_whitespace().map(|w| w.trim_end_matches('.')) {
        // "9 am" is one time.
        match (word, words.last_mut()) {
            ("am" | "pm", Some(last)) if clock(last).is_some() => last.push_str(word),
            _ => words.push(word.to_owned()),
        }
    }
    let words: Vec<&str> = words.iter().map(String::as_str).collect();

    let unread = || UNREAD.to_owned();
    let (mut every_minutes, mut every_hours) = (None, None);
    let (mut at_minute, mut between) = (None, None);
    let mut times: Vec<(u32, u32)> = Vec::new();
    let (mut weekdays, mut dates, mut months) = (Vec::new(), Vec::new(), Vec::new());
    // A period such as "daily" or "monthly", which fills in what nothing else says.
    let mut period = None;
    let mut i = 0;
    while i < words.len() {
        let word = words[i];
        let next = words.get(i + 1).copied().unwrap_or("");
        i += 1;
        match word {
            "every" | "each" => {
                let (count, unit) = match next.parse::<u32>() {
                    Ok(n) => (n, words.get(i + 1).copied().unwrap_or("")),
                    Err(_) => (1, next),
                };
                let counted = next.parse::<u32>().is_ok();
                let cycle = match unit.trim_end_matches('s') {
                    "minute" | "min" => 60,
                    "hour" => 24,
                    "month" if !counted => {
                        period = Some("month");
                        i += 1;
                        continue;
                    }
                    _ if counted => return Err("Cron counts only minutes and hours this way".to_owned()),
                    _ => continue,
                };
                if count == 0 || count >= cycle && count != 1 || cycle % count != 0 {
                    return Err(format!("Cron cannot run every {count} {unit} evenly"));
                }
                if cycle == 60 { every_minutes = Some(count) } else { every_hours = Some(count) }
                i += if counted { 2 } else { 1 };
            }
            "hourly" => every_hours = Some(1),
            "day" | "days" if next.parse::<u32>().is_ok_and(|d| (1..=31).contains(&d)) => {
                dates.extend(next.parse::<u32>().ok());
                i += 1;
            }
            "daily" | "day" | "days" => period = period.or(Some("day")),
            "weekly" | "week" => period = Some("week"),
            "monthly" => period = Some("month"),
            "yearly" | "annually" | "year" => period = Some("year"),
            "weekday" | "weekdays" => weekdays.extend([1, 2, 3, 4, 5]),
            "weekend" | "weekends" => weekdays.extend([0, 6]),
            "minute" if next.parse::<u32>().is_ok_and(|m| m < 60) => {
                at_minute = next.parse().ok();
                i += 1;
            }
            "between" | "from" => {
                let (from, _) = clock(next).ok_or_else(unread)?;
                let link = words.get(i + 1).copied().unwrap_or("");
                let (to, _) = words.get(i + 2).and_then(|w| clock(w)).ok_or_else(unread)?;
                if !matches!(link, "and" | "to" | "until" | "through") || to <= from {
                    return Err(unread());
                }
                between = Some((from, to));
                i += 3;
            }
            "at" | "on" | "in" | "of" | "the" | "and" | "a" | "an" | "month" | "months" | "past" | "run" => {}
            _ => {
                if let Some(minute) = word.strip_prefix(':').and_then(|m| m.parse::<u32>().ok()) {
                    at_minute = Some(minute).filter(|m| *m < 60);
                    at_minute.ok_or_else(unread)?;
                } else if let Some(day) = named(word, &WEEKDAYS) {
                    if matches!(next, "to" | "through" | "-") {
                        let end = words.get(i + 1).and_then(|w| named(w, &WEEKDAYS)).ok_or_else(unread)?;
                        if end < day && end != 0 {
                            return Err(unread());
                        }
                        // A week that ends on Sunday wraps to 0.
                        let end = if end < day { 7 } else { end };
                        weekdays.extend((day..=end).map(|d| (d % 7) as u32));
                        i += 2;
                    } else {
                        weekdays.push(day as u32);
                    }
                } else if let Some(month) = named(word, &MONTHS) {
                    months.push(month as u32 + 1);
                } else if let Some(date) = ["st", "nd", "rd", "th"]
                    .iter()
                    .find_map(|end| word.strip_suffix(end))
                    .and_then(|n| n.parse::<u32>().ok())
                {
                    dates.push(Some(date).filter(|d| (1..=31).contains(d)).ok_or_else(unread)?);
                } else {
                    // A bare number is an hour only where a time is expected.
                    let before = i.checked_sub(2).map_or("", |at| words[at]);
                    if word.parse::<u32>().is_ok()
                        && !(before == "at" || before == "and" && !times.is_empty())
                    {
                        return Err(unread());
                    }
                    times.push(clock(word).ok_or_else(unread)?);
                }
            }
        }
    }

    let repeats = every_minutes.is_some() || every_hours.is_some();
    let nothing = !repeats
        && times.is_empty()
        && period.is_none()
        && weekdays.is_empty()
        && dates.is_empty()
        && months.is_empty();
    if nothing || every_minutes.is_some() && every_hours.is_some() || repeats && !times.is_empty() {
        return Err(unread());
    }
    let step = |n: u32| if n == 1 { "*".to_owned() } else { format!("*/{n}") };
    let (minute, hour) = if let Some(n) = every_minutes {
        // Up to, not through, the hour that ends the window.
        let hours = between.map_or("*".to_owned(), |(from, to)| format!("{from}-{}", to - 1));
        (step(n), hours)
    } else if let Some(n) = every_hours {
        let hours = match between {
            Some((from, to)) if n == 1 => format!("{from}-{to}"),
            Some((from, to)) => format!("{from}-{to}/{n}"),
            None => step(n),
        };
        (at_minute.unwrap_or(0).to_string(), hours)
    } else {
        if between.is_some() || at_minute.is_some() {
            return Err(unread());
        }
        let minute = times.first().map_or(0, |t| t.1);
        if times.iter().any(|t| t.1 != minute) {
            return Err("One expression cannot hold times with different minutes".to_owned());
        }
        let hours: Vec<u32> = times.iter().map(|t| t.0).collect();
        (minute.to_string(), if hours.is_empty() { "0".to_owned() } else { list(&hours) })
    };
    if period == Some("week") && weekdays.is_empty() {
        weekdays.push(1);
    }
    if matches!(period, Some("month" | "year")) && dates.is_empty() && weekdays.is_empty() {
        dates.push(1);
    }
    if period == Some("year") && months.is_empty() {
        months.push(1);
    }
    if !dates.is_empty() && !weekdays.is_empty() {
        return Err("Name dates or weekdays, not both".to_owned());
    }
    let weekdays = match list(&weekdays).as_str() {
        "" => "*".to_owned(),
        "1,2,3,4,5" => "1-5".to_owned(),
        other => other.to_owned(),
    };
    let or_any = |values: &[u32]| if values.is_empty() { "*".to_owned() } else { list(values) };
    Ok(format!("{minute} {hour} {} {} {weekdays}", or_any(&dates), or_any(&months)))
}

/// Parses a cron expression or English schedule.
pub fn read(input: &str) -> Result<String, String> {
    let words: Vec<&str> = input.split_whitespace().collect();
    let cron_like = !words.is_empty()
        && words.iter().all(|w| w.bytes().all(|b| b.is_ascii_digit() || b"*,-/".contains(&b)));
    if cron_like {
        parse(input)?;
        Ok(words.join(" "))
    } else {
        from_english(input)
    }
}

/// Preset cadence button choice (`Custom` is typed).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Repeat {
    Minutes,
    Hourly,
    Daily,
    Weekly,
    Monthly,
    #[default]
    Custom,
}

/// A time picked without writing cron.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub repeat: Repeat,
    /// Minutes between runs.
    pub every: u32,
    /// Minute of the hour, for hourly runs.
    pub past: u32,
    /// Time of day as typed.
    pub time: String,
    /// Bit 0 is Sunday.
    pub days: u8,
    /// Day of the month.
    pub date: u32,
}

const WORKDAYS: u8 = 0b011_1110;

impl Default for Picked {
    fn default() -> Self {
        Self { repeat: Repeat::Custom, every: 15, past: 0, time: "9:00".to_owned(), days: WORKDAYS, date: 1 }
    }
}

impl Picked {
    /// The cron expression of the choice. `Custom` has none.
    pub fn expression(&self) -> Result<String, String> {
        match self.repeat {
            Repeat::Minutes => return Ok(format!("*/{} * * * *", self.every)),
            Repeat::Hourly => return Ok(format!("{} * * * *", self.past)),
            Repeat::Custom => return Err("Describe when it should run".to_owned()),
            _ => {}
        }
        let time = self.time.to_ascii_lowercase().replace(' ', "");
        let (hour, minute) = clock(&time).ok_or("Enter a time, such as 9:00 or 5:30 pm")?;
        Ok(match self.repeat {
            Repeat::Weekly if self.days == 0 => return Err("Pick at least one day".to_owned()),
            Repeat::Weekly if self.days == WORKDAYS => format!("{minute} {hour} * * 1-5"),
            Repeat::Weekly => {
                let days: Vec<u32> = (0..7).filter(|day| self.days & (1 << day) != 0).collect();
                format!("{minute} {hour} * * {}", list(&days))
            }
            Repeat::Monthly => format!("{minute} {hour} {} * *", self.date),
            _ => format!("{minute} {hour} * * *"),
        })
    }

    /// The buttons that stand for exactly `expression`, if any do.
    pub fn from_expression(expression: &str) -> Option<Self> {
        let [minute, hour, dom, month, dow] = parse(expression).ok()?;
        let mut picked = Self::default();
        if let Ok(h) = hour.parse::<u32>() {
            picked.time = format!("{h}:{:02}", minute.parse::<u32>().ok()?);
        }
        picked.repeat = match (hour, dom, month, dow) {
            ("*", "*", "*", "*") if step_of(minute).is_some() => {
                picked.every = step_of(minute)?;
                Repeat::Minutes
            }
            ("*", "*", "*", "*") => {
                picked.past = minute.parse().ok()?;
                Repeat::Hourly
            }
            (_, "*", "*", "*") => Repeat::Daily,
            (_, "*", "*", _) => {
                let days = if dow == "1-5" { vec![1, 2, 3, 4, 5] } else { numbers(dow)? };
                picked.days = days.iter().fold(0, |mask, day| mask | 1 << day);
                Repeat::Weekly
            }
            (_, _, "*", "*") => {
                picked.date = dom.parse().ok()?;
                Repeat::Monthly
            }
            _ => return None,
        };
        // Anything the buttons would write differently stays as typed.
        (picked.expression().ok()? == expression).then_some(picked)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_expressions() {
        for (cron, english) in [
            ("* * * * *", "Every minute"),
            ("*/15 * * * *", "Every 15 minutes"),
            ("*/7 * * * *", "Every 7 minutes of each hour"),
            ("0 * * * *", "Every hour"),
            ("15 */2 * * *", "Every 2 hours at :15"),
            ("0 9 * * *", "Daily at 09:00 UTC"),
            ("30 9,17 * * 1-5", "Weekdays at 09:30 and 17:30 UTC"),
            ("0 9 * * 1,5", "Mondays and Fridays at 09:00 UTC"),
            ("0 0 1 * *", "At 00:00 UTC, on day 1 of the month"),
            ("0 0 1 * 1", "At 00:00 UTC, on day 1 of the month or on Mondays"),
            ("0 0 */2 * 1", "At 00:00 UTC, on every 2 days of the month if it falls on Mondays"),
            ("*/5 9-17 * 1 *", "Every 5 minutes, during hours 09:00 through 17:00, in January"),
        ] {
            assert_eq!(describe(cron, "UTC").as_deref(), Some(english), "{cron}");
        }
    }

    #[test]
    fn rejects_what_the_daemon_rejects() {
        for cron in ["* * * *", "60 * * * *", "0 0 * * 7", "0 0 * * MON", "5/10 * * * *", "*/0 * * * *", "9-5 * * * *", "+1 * * * *"] {
            assert!(parse(cron).is_err(), "{cron}");
            assert_eq!(describe(cron, "UTC"), None, "{cron}");
        }
    }

    #[test]
    fn reads_english() {
        for (english, cron) in [
            ("every minute", "* * * * *"),
            ("Every 15 minutes", "*/15 * * * *"),
            ("every 15 minutes between 9am and 5pm on weekdays", "*/15 9-16 * * 1-5"),
            ("hourly", "0 * * * *"),
            ("every hour at :30", "30 * * * *"),
            ("every 2 hours", "0 */2 * * *"),
            ("daily at 9:30", "30 9 * * *"),
            ("every day at 9 pm", "0 21 * * *"),
            ("weekdays at 9 and 17", "0 9,17 * * 1-5"),
            ("Mondays and Fridays at 5pm", "0 17 * * 1,5"),
            ("monday to friday at noon", "0 12 * * 1-5"),
            ("friday through sunday at 8", "0 8 * * 0,5,6"),
            ("weekly", "0 0 * * 1"),
            ("on the 1st and 15th at midnight", "0 0 1,15 * *"),
            ("monthly", "0 0 1 * *"),
            ("yearly", "0 0 1 1 *"),
            ("every month", "0 0 1 * *"),
            ("on day 1 of the month at 9am", "0 9 1 * *"),
            ("every day in january at 6am", "0 6 * 1 *"),
        ] {
            assert_eq!(from_english(english).as_deref(), Ok(cron), "{english}");
        }
    }

    #[test]
    fn refuses_what_it_cannot_say_exactly() {
        for english in [
            "", "soon", "every 45 minutes", "every 90 minutes", "every 2 weeks", "every 3 days",
            "at 9:00 and 17:30", "every 5 minutes at 9", "weekdays at 9 except holidays",
            "on the 32nd", "on the 1st on mondays", "at 25:00", "the", "on 15", "mondays 9",
        ] {
            assert!(from_english(english).is_err(), "{english}");
        }
    }

    #[test]
    fn buttons_stand_for_exactly_their_expression() {
        for cron in ["*/15 * * * *", "30 * * * *", "5 9 * * *", "0 17 * * 1-5", "0 8 * * 0,6", "0 9 15 * *"] {
            let picked = Picked::from_expression(cron).expect(cron);
            assert_eq!(picked.expression().as_deref(), Ok(cron));
        }
        for cron in ["* * * * *", "0 9,17 * * *", "0 9 * * 1,2,3,4,5", "0 9 1 1 *", "0 */2 * * *"] {
            assert_eq!(Picked::from_expression(cron), None, "{cron}");
        }
        let mut picked = Picked { repeat: Repeat::Daily, time: "5:30 pm".into(), ..Picked::default() };
        assert_eq!(picked.expression().as_deref(), Ok("30 17 * * *"));
        picked.time = "soon".into();
        assert!(picked.expression().is_err());
    }

    #[test]
    fn what_it_says_it_reads_back() {
        for cron in ["* * * * *", "*/15 * * * *", "0 * * * *", "0 9 * * *", "30 9,17 * * 1-5", "0 9 * * 1,5", "0 8 * * 0,6"] {
            let said = describe(cron, "").expect("valid");
            assert_eq!(read(&said).as_deref(), Ok(cron), "{said}");
        }
        assert_eq!(plain("30 9,17 * * 1-5"), "Weekdays at 09:30 and 17:30");
        assert_eq!(plain("0 0 1 * 1"), "0 0 1 * 1");
    }
}
