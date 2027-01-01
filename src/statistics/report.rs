//! Adds up what is shown on the page.

use crate::statistics::prices::{Dollars, Price, Prices};
use crate::statistics::{Amount, Context, Data, SLOT_SECS};
use crate::ui::widgets::FxBuildHasher;
use jiff::civil::{Date, Weekday};
use jiff::tz::TimeZone;
use jiff::{ToSpan as _, ZonedDateTime};
use std::cmp::Reverse;
use std::ops::AddAssign;

/// Thousands of contexts are looked up by name for each report.
type HashMap<K, V> = std::collections::HashMap<K, V, FxBuildHasher>;
type HashSet<K> = std::collections::HashSet<K, FxBuildHasher>;

/// Calendar week count ending with the current week.
pub const WEEKS: usize = 53;
/// What is known about by its own column in the chart, the first at the bottom. Others follow.
pub const PROVIDERS: [&str; 5] = ["codex", "claude", "opencode", "antigravity", "microagent"];
/// How many of the prompts that were sent the most are listed.
const TOP_PROMPTS: usize = 5;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Range {
    Today,
    Week,
    #[default]
    Month,
    Quarter,
    All,
}

impl Range {
    pub const ALL: [(Self, &'static str); 5] = [
        (Self::Today, "Today"),
        (Self::Week, "7 days"),
        (Self::Month, "30 days"),
        (Self::Quarter, "90 days"),
        (Self::All, "All time"),
    ];

    const fn days(self) -> Option<usize> {
        match self {
            Self::Today => Some(1),
            Self::Week => Some(7),
            Self::Month => Some(30),
            Self::Quarter => Some(90),
            Self::All => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Metric {
    #[default]
    Cost,
    Tokens,
    Requests,
    Lines,
}

impl Metric {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Cost, "Cost"),
        (Self::Tokens, "Tokens"),
        (Self::Requests, "Requests"),
        (Self::Lines, "Lines written"),
    ];
}

/// What usage is broken down by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Part {
    #[default]
    Model,
    Effort,
    Provider,
    Project,
    Session,
    Subagent,
}

impl Part {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Model, "Models"),
        (Self::Effort, "Thinking"),
        (Self::Provider, "Providers"),
        (Self::Project, "Projects"),
        (Self::Session, "Agents"),
        (Self::Subagent, "Subagents"),
    ];

    fn of<'a>(self, context: &'a Context, project: &'a str) -> &'a str {
        match self {
            Self::Model => &context.model,
            Self::Effort => &context.effort,
            Self::Provider => &context.provider,
            Self::Project => project,
            Self::Session => &context.session,
            Self::Subagent => &context.subagent,
        }
    }
}

/// What is left out of the page.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct Filter {
    pub range: Range,
    /// Takes the place of the range.
    pub day: Option<Date>,
    pub only: Vec<(Part, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sum {
    pub amount: Amount,
    pub dollars: Dollars,
    /// Requests to unpriced models without agent-reported cost.
    pub unpriced: u64,
}

impl Sum {
    pub fn of(&self, metric: Metric) -> f64 {
        match metric {
            Metric::Cost => self.dollars.total(),
            Metric::Tokens => self.amount.tokens() as f64,
            Metric::Requests => self.amount.requests as f64,
            Metric::Lines => self.amount.added as f64,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.amount == Amount::default()
    }
}

impl AddAssign for Sum {
    fn add_assign(&mut self, other: Self) {
        self.amount += other.amount;
        self.dollars += other.dollars;
        self.unpriced += other.unpriced;
    }
}

/// Time span per chart bar.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Step {
    Hour,
    #[default]
    Day,
    Week,
    Month,
}

#[derive(Clone, Debug)]
pub struct Bar {
    pub start: ZonedDateTime,
    /// One for each of [`Report::providers`].
    pub sums: Vec<Sum>,
}

impl Bar {
    pub fn total(&self) -> Sum {
        let mut total = Sum::default();
        self.sums.iter().for_each(|sum| total += *sum);
        total
    }
}

/// Usage row for one model, project, or dimension.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// Empty when it is not known.
    pub key: String,
    pub sum: Sum,
    /// Top provider and project by usage.
    pub provider: String,
    pub project: String,
    pub sessions: usize,
    /// Unix seconds.
    pub last: i64,
}

/// All-time active usage days.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Streaks {
    /// Up to today, or to yesterday when nothing was used today yet.
    pub current: usize,
    pub longest: usize,
    pub active_days: usize,
}

/// The model, project or whatever else that has had the most requests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Favorite {
    pub key: String,
    /// The provider that used it the most.
    pub provider: String,
    pub requests: u64,
}

/// What the user goes back to the most. Each is `None` when nothing is known about it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Favorites {
    pub provider: Option<Favorite>,
    pub model: Option<Favorite>,
    pub project: Option<Favorite>,
    /// With its requests.
    pub weekday: Option<(Weekday, u64)>,
    /// The hour of the day at which it starts, with its requests.
    pub hour: Option<(usize, u64)>,
    /// Those that were sent more than once and how often, the most first.
    pub prompts: Vec<(String, u64)>,
    /// Whether the filter is by something that is not known about prompts.
    pub prompts_unknown: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Report {
    pub total: Sum,
    /// Preceding equal-length period if non-empty.
    pub before: Option<Sum>,
    pub sessions: usize,
    pub step: Step,
    pub bars: Vec<Bar>,
    pub providers: Vec<String>,
    /// Calendar start Monday and daily sums through today.
    pub calendar_start: Option<Date>,
    pub calendar: Vec<Sum>,
    pub streaks: Streaks,
    pub favorites: Favorites,
    /// Requested breakdown, largest first.
    pub lines: Vec<Line>,
    /// Unpriced models and request counts.
    pub unpriced: Vec<(String, u64)>,
    /// Agent-reported cost (USD).
    pub reported: f64,
    pub first_day: Option<Date>,
}

/// The local days from the first that has data to today.
struct Days {
    first: Date,
    /// When each starts, in Unix seconds, and when the last one ends.
    starts: Vec<i64>,
}

impl Days {
    fn new(first: i64, now: &ZonedDateTime) -> Self {
        let zone = now.time_zone();
        let first = jiff::Timestamp::from_second(first).unwrap_or(now.timestamp());
        let first = first.to_zoned_datetime(zone.clone()).date().min(now.date());
        let mut starts = Vec::new();
        let mut day = first;
        loop {
            starts.push(start_of(day, zone, now));
            if day > now.date() {
                break;
            }
            match day.tomorrow() {
                Ok(next) => day = next,
                Err(_) => break,
            }
        }
        Self { first, starts }
    }

    fn count(&self) -> usize {
        self.starts.len() - 1
    }

    fn date(&self, at: usize) -> Date {
        self.first.saturating_add((at as i64).days())
    }

    /// The hour of the day at a time, which is not the hours since midnight when the clock changes.
    fn hour(&self, day: usize, at: i64, zone: &TimeZone) -> usize {
        let start = self.starts[day];
        if self.starts[day + 1] - start == 24 * 3600 {
            // The clock of an agent can be ahead of the last day.
            return usize::try_from((at - start) / 3600).unwrap_or(0).min(23);
        }
        let time = jiff::Timestamp::from_second(at).unwrap_or_default();
        usize::try_from(zone.to_datetime(time).hour()).unwrap_or(0)
    }

    /// Day index (clamped to nearest).
    fn position(&self, day: Date) -> usize {
        let days = self.first.until(day).map_or(0, |span| span.get_days());
        usize::try_from(days).unwrap_or(0).min(self.count() - 1)
    }
}

fn start_of(day: Date, zone: &TimeZone, now: &ZonedDateTime) -> i64 {
    let start = day.to_zoned_datetime(zone.clone()).unwrap_or_else(|_| now.clone());
    start.timestamp().as_second()
}

fn streaks(is_active: impl DoubleEndedIterator<Item = bool>) -> Streaks {
    let mut streaks = Streaks::default();
    let (mut run, mut before_last) = (0, 0);
    let mut last = false;
    for active in is_active {
        before_last = run;
        run = if active { run + 1 } else { 0 };
        last = active;
        streaks.active_days += usize::from(active);
        streaks.longest = streaks.longest.max(run);
    }
    streaks.current = if last { run } else { before_last };
    streaks
}

impl Report {
    pub fn new(
        data: &Data,
        prices: &Prices,
        filter: &Filter,
        metric: Metric,
        part: Part,
        now: &ZonedDateTime,
    ) -> Self {
        let mut found: HashMap<(&str, &str, bool), Option<Price>> = HashMap::default();
        let contexts: Vec<(bool, Option<Price>)> = data
            .contexts
            .iter()
            .zip(&data.projects)
            .map(|(context, project)| {
                let model = (context.vendor.as_str(), context.model.as_str(), context.fast);
                let price = found.entry(model).or_insert_with(|| prices.find(model.0, model.1, model.2));
                let fits = |(part, key): &(Part, String)| part.of(context, project) == key;
                (filter.only.iter().all(fits), price.clone())
            })
            .collect();
        let first = data.rows.first().map_or(now.timestamp().as_second(), |row| row.slot * SLOT_SECS);
        let days = Days::new(first, now);
        let today = days.count() - 1;
        let (from, to) = match (filter.day, filter.range.days()) {
            (Some(day), _) => (days.position(day), days.position(day) + 1),
            (None, Some(count)) => ((today + 1).saturating_sub(count), today + 1),
            (None, None) => (0, today + 1),
        };
        let mut report = Self::empty(&days, from, to, now);
        report.providers = providers(data, &contexts);
        let positions: HashMap<&str, usize> =
            report.providers.iter().enumerate().map(|(at, name)| (name.as_str(), at)).collect();
        let columns: Vec<usize> = data
            .contexts
            .iter()
            .map(|context| positions.get(context.provider.as_str()).copied().unwrap_or(0))
            .collect();
        for bar in &mut report.bars {
            bar.sums = vec![Sum::default(); report.providers.len()];
        }
        let span = to - from;
        let has_before = filter.day.is_some() || filter.range != Range::All;
        let mut before = Sum::default();
        let mut by_day = vec![Sum::default(); days.count()];
        let mut by_context = vec![(Sum::default(), 0); data.contexts.len()];
        let bar_starts: Vec<i64> =
            report.bars.iter().map(|bar| bar.start.timestamp().as_second()).collect();
        let (mut day, mut bar) = (0, 0);
        let mut by_hour = [0; 24];
        for row in &data.rows {
            let (fits, price) = &contexts[row.context as usize];
            if !fits {
                continue;
            }
            let at = row.slot * SLOT_SECS;
            // Rows are in the order of time. The clock of an agent can be ahead.
            while day + 1 < days.count() && at >= days.starts[day + 1] {
                day += 1;
            }
            let context = &data.contexts[row.context as usize];
            let sum = Sum::priced(&row.amount, price.as_ref(), row.size_class, context.us_only);
            by_day[day] += sum;
            if (from..to).contains(&day) {
                while bar + 1 < bar_starts.len() && at >= bar_starts[bar + 1] {
                    bar += 1;
                }
                report.bars[bar].sums[columns[row.context as usize]] += sum;
                let (total, last) = &mut by_context[row.context as usize];
                *total += sum;
                *last = at;
                by_hour[days.hour(day, at, now.time_zone())] += row.amount.requests;
            } else if has_before && day < from && day + span >= from {
                before += sum;
            }
        }
        report.before = Some(before).filter(|sum| !sum.is_empty());
        report.streaks = streaks(by_day.iter().map(|sum| !sum.is_empty()));
        report.fill_calendar(&days, &by_day);
        report.add_up(data, &by_context, metric, part);
        let mut by_weekday = [0; 7];
        for (at, sum) in by_day.iter().enumerate().take(to).skip(from) {
            let weekday = days.date(at).weekday().to_monday_zero_offset();
            by_weekday[usize::from(weekday.unsigned_abs())] += sum.amount.requests;
        }
        let weekday = most(&by_weekday).and_then(|(at, requests)| {
            Some((Weekday::from_monday_zero_offset(i8::try_from(at).ok()?).ok()?, requests))
        });
        let prompts_unknown =
            filter.only.iter().any(|(part, _)| matches!(part, Part::Model | Part::Effort));
        let span = days.starts[from]..days.starts[to];
        let favorite = |part| favorite(data, &by_context, part);
        report.favorites = Favorites {
            provider: favorite(Part::Provider),
            model: favorite(Part::Model),
            project: favorite(Part::Project),
            weekday,
            hour: most(&by_hour),
            prompts: if prompts_unknown { Vec::new() } else { prompts(data, &contexts, &span) },
            prompts_unknown,
        };
        report
    }

    /// The bars of the days `from..to`, without any sums.
    fn empty(days: &Days, from: usize, to: usize, now: &ZonedDateTime) -> Self {
        let zone = now.time_zone();
        let count = to - from;
        let step = match count {
            0..=1 => Step::Hour,
            2..=92 => Step::Day,
            93..=740 => Step::Week,
            _ => Step::Month,
        };
        let mut bars = Vec::new();
        let mut add = |start: ZonedDateTime| bars.push(Bar { start, sums: Vec::new() });
        let at_midnight = |day: Date| day.to_zoned_datetime(zone.clone()).unwrap_or_else(|_| now.clone());
        if step == Step::Hour {
            let mut hour = days.starts[from];
            while hour < days.starts[to] {
                let time = jiff::Timestamp::from_second(hour).unwrap_or(now.timestamp());
                add(time.to_zoned_datetime(zone.clone()));
                hour += 3600;
            }
        } else {
            for at in from..to {
                let day = days.date(at);
                let is_start = match step {
                    Step::Week => day.weekday() == jiff::civil::Weekday::Monday,
                    Step::Month => day.day() == 1,
                    _ => true,
                };
                if is_start || at == from {
                    add(at_midnight(day));
                }
            }
        }
        Self { step, bars, first_day: Some(days.first), ..Self::default() }
    }

    fn fill_calendar(&mut self, days: &Days, by_day: &[Sum]) {
        let today = days.date(days.count() - 1);
        let monday = i64::from(today.weekday().to_monday_zero_offset());
        let start = today.saturating_sub((monday + 7 * (WEEKS as i64 - 1)).days());
        let mut day = start;
        while day <= today {
            let known = day >= days.first;
            self.calendar.push(if known { by_day[days.position(day)] } else { Sum::default() });
            day = day.saturating_add(1.day());
        }
        self.calendar_start = Some(start);
    }

    /// Groups context sums by `part`.
    fn add_up(&mut self, data: &Data, by_context: &[(Sum, i64)], metric: Metric, part: Part) {
        #[derive(Default)]
        struct Group<'a> {
            sum: Sum,
            last: i64,
            providers: HashMap<&'a str, f64>,
            projects: HashMap<&'a str, f64>,
            sessions: HashSet<(&'a str, &'a str)>,
        }
        let mut groups: HashMap<&str, Group<'_>> = HashMap::default();
        let mut unpriced: HashMap<&str, u64> = HashMap::default();
        let mut sessions = HashSet::default();
        for ((context, project), (sum, last)) in
            data.contexts.iter().zip(&data.projects).zip(by_context)
        {
            if sum.is_empty() {
                continue;
            }
            self.total += *sum;
            self.reported += sum.amount.reported as f64 / 1e6;
            let session = (context.provider.as_str(), context.session.as_str());
            sessions.insert(session);
            if sum.unpriced > 0 {
                *unpriced.entry(&context.model).or_default() += sum.unpriced;
            }
            let group = groups.entry(part.of(context, project)).or_default();
            group.sum += *sum;
            group.last = group.last.max(*last);
            // Edits have no tokens, but come with some use.
            let weight = sum.of(metric) + 1e-9;
            *group.providers.entry(&context.provider).or_default() += weight;
            *group.projects.entry(project).or_default() += weight;
            group.sessions.insert(session);
        }
        self.sessions = sessions.len();
        let most = |of: HashMap<&str, f64>| {
            let most = of.into_iter().max_by(|a, b| a.1.total_cmp(&b.1).then_with(|| b.0.cmp(a.0)));
            most.map(|(name, _)| name.to_owned()).unwrap_or_default()
        };
        let lines = groups.into_iter().map(|(key, group)| Line {
            key: key.to_owned(),
            sum: group.sum,
            provider: most(group.providers),
            project: most(group.projects),
            sessions: group.sessions.len(),
            last: group.last,
        });
        self.lines = lines.collect();
        self.lines.sort_by(|a, b| {
            let by_value = b.sum.of(metric).total_cmp(&a.sum.of(metric));
            by_value
                .then_with(|| b.sum.amount.tokens().cmp(&a.sum.amount.tokens()))
                .then_with(|| a.key.cmp(&b.key))
        });
        self.unpriced = unpriced.into_iter().map(|(name, count)| (name.to_owned(), count)).collect();
        self.unpriced.sort_by_key(|(name, count)| (Reverse(*count), name.clone()));
    }

    /// From 0 for a day without usage to 4 for the busiest quarter of the days with some.
    pub fn levels(&self, metric: Metric) -> Vec<u8> {
        let mut used: Vec<f64> =
            self.calendar.iter().map(|sum| sum.of(metric)).filter(|value| *value > 0.0).collect();
        used.sort_by(f64::total_cmp);
        let quarter = |part: usize| used.get(used.len() * part / 4).copied().unwrap_or(f64::MAX);
        let steps = [quarter(1), quarter(2), quarter(3)];
        let level = |value: f64| match value {
            value if value <= 0.0 => 0,
            value => 1 + steps.iter().filter(|step| value > **step).count() as u8,
        };
        self.calendar.iter().map(|sum| level(sum.of(metric))).collect()
    }
}

impl Sum {
    fn priced(amount: &Amount, price: Option<&Price>, size_class: u8, us_only: bool) -> Self {
        let mut sum = Self { amount: *amount, ..Self::default() };
        match price {
            Some(price) => sum.dollars = price.of(amount, size_class, us_only),
            None if amount.reported > 0 => sum.dollars.reported = amount.reported as f64 / 1e6,
            None => sum.unpriced = amount.requests,
        }
        sum
    }
}

/// The position and the count of the largest, the first of those that are equal.
fn most(counts: &[u64]) -> Option<(usize, u64)> {
    let counts = counts.iter().copied().enumerate().filter(|(_, count)| *count > 0);
    counts.max_by_key(|(at, count)| (*count, Reverse(*at)))
}

/// What had the most requests of the sums of contexts. What is not known cannot be a favorite.
fn favorite(data: &Data, by_context: &[(Sum, i64)], part: Part) -> Option<Favorite> {
    // With the provider of the context that had the most of them.
    let mut found: HashMap<&str, (u64, u64, &str)> = HashMap::default();
    for ((context, project), (sum, _)) in data.contexts.iter().zip(&data.projects).zip(by_context) {
        let (key, requests) = (part.of(context, project), sum.amount.requests);
        if requests == 0 || key.is_empty() {
            continue;
        }
        let (total, largest, provider) = found.entry(key).or_default();
        *total += requests;
        if requests > *largest {
            (*largest, *provider) = (requests, &context.provider);
        }
    }
    let (key, (requests, _, provider)) =
        found.into_iter().max_by_key(|(key, (requests, ..))| (*requests, Reverse(*key)))?;
    Some(Favorite { key: key.to_owned(), provider: provider.to_owned(), requests })
}

/// The prompts that were sent the most in a span of Unix seconds.
fn prompts(
    data: &Data,
    contexts: &[(bool, Option<Price>)],
    span: &std::ops::Range<i64>,
) -> Vec<(String, u64)> {
    let mut counts = vec![0; data.prompts.texts.len()];
    for sent in &data.prompts.sent {
        if contexts[sent.context as usize].0 && span.contains(&(sent.slot * SLOT_SECS)) {
            counts[sent.text as usize] += sent.count;
        }
    }
    let mut found: Vec<(&String, u64)> =
        data.prompts.texts.iter().zip(counts).filter(|(_, count)| *count > 1).collect();
    found.sort_by_key(|(text, count)| (Reverse(*count), *text));
    found.into_iter().take(TOP_PROMPTS).map(|(text, count)| (text.clone(), count)).collect()
}

/// The providers with usage that is not left out: those with a colour of their own, then others.
/// Some contexts have prompts alone.
fn providers(data: &Data, contexts: &[(bool, Option<Price>)]) -> Vec<String> {
    let mut is_used = vec![false; data.contexts.len()];
    data.rows.iter().for_each(|row| is_used[row.context as usize] = true);
    let used = data.contexts.iter().zip(contexts).zip(is_used);
    let used: std::collections::BTreeSet<&str> = used
        .filter(|((_, (fits, _)), is_used)| *fits && *is_used)
        .map(|((context, _), _)| context.provider.as_str())
        .collect();
    let mut names: Vec<&str> = used.into_iter().collect();
    names.sort_by_key(|name| PROVIDERS.iter().position(|known| known == name).unwrap_or(usize::MAX));
    names.into_iter().map(str::to_owned).collect()
}
