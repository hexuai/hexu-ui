use crate::protocol::ProviderSnapshotEntry;
use std::time::Duration;

/// A number with a comma between thousands.
pub(crate) fn format_grouped_count(number: u64) -> String {
    let digits = number.to_string();
    let mut text = String::with_capacity(digits.len() * 4 / 3 + 1);
    for (at, digit) in digits.char_indices() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            text.push(',');
        }
        text.push(digit);
    }
    text
}

/// A compact token count.
pub(crate) fn format_tokens(n: u64) -> String {
    let scaled = |by: f64, unit: &str| {
        let value = n as f64 / by;
        let text = if value < 100.0 { format!("{value:.1}") } else { format!("{value:.0}") };
        format!("{}{unit}", text.trim_end_matches(".0"))
    };
    match n {
        // Rounds to a thousand thousands.
        999_500.. => scaled(1e6, "M"),
        1_000.. => scaled(1e3, "k"),
        _ => n.to_string(),
    }
}

/// USD cost with common precision for usage and statistics views.
pub(crate) fn format_cost(amount: f64) -> String {
    match amount.abs() {
        0.0 => "$0".to_owned(),
        small if small < 0.005 => "<$0.01".to_owned(),
        size => {
            let sign = if amount < 0.0 { "-" } else { "" };
            if size < 999.995 {
                format!("{sign}${size:.2}")
            } else {
                format!("{sign}${}", format_grouped_count(size.round() as u64))
            }
        }
    }
}

/// `text` with a capital at its start. The name hexu has none anywhere.
pub fn capitalize(text: &str) -> String {
    if text.starts_with("hexu") {
        return text.to_owned();
    }
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// `text` from the middle of a sentence as one of its own. A first word such as "iOS" stays.
pub fn as_sentence(text: &str) -> String {
    let is_name = text.split_whitespace().next().is_some_and(|word| word.chars().any(char::is_uppercase));
    if is_name { text.to_owned() } else { capitalize(text) }
}

/// A count with its noun, such as "1 file" or "2 files".
pub fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        return format!("1 {noun}");
    }
    match noun.strip_suffix('y') {
        Some(stem) if !stem.ends_with(['a', 'e', 'o', 'u']) => format!("{count} {stem}ies"),
        _ if noun.ends_with(['s', 'x']) || noun.ends_with("ch") || noun.ends_with("sh") => format!("{count} {noun}es"),
        _ => format!("{count} {noun}s"),
    }
}

/// The message of `error` without the kind before it and the system code behind it.
pub fn error_text(error: &impl std::fmt::Display) -> String {
    let mut text = error.to_string();
    if let Some(at) = text.rfind(" (os error ") {
        text.truncate(at);
    }
    match text.strip_prefix("IO error: ") {
        Some(rest) => rest.to_owned(),
        None => text,
    }
}

/// Shortens paths under the user's home folder to `~/…`.
pub fn home_relative(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").filter(|home| !home.is_empty());
    #[cfg(windows)]
    let home = home.or_else(|| std::env::var_os("USERPROFILE").filter(|home| !home.is_empty()));
    if let Some(home) = home
        && let Ok(rest) = path.strip_prefix(&home)
    {
        if rest.as_os_str().is_empty() {
            return "~".to_owned();
        }
        return format!("~/{}", rest.display());
    }
    path.display().to_string()
}

/// Longest one-line summary kept for a tool call.
pub const SUMMARY_LENGTH: usize = 240;

/// Collapses newlines and runs of whitespace into a clean single-line summary of about
/// `max_chars` bytes. It ends with an ellipsis when text was left out.
pub fn single_line_summary(input: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(input.len().min(max_chars));
    let mut prev_ws = true;
    let mut is_cut = false;
    let mut chars = input.chars();
    while let Some(ch) = chars.next() {
        if ch.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
        if out.len() >= max_chars {
            is_cut = chars.any(|ch| !ch.is_whitespace());
            break;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    if is_cut {
        out.push('…');
    }
    out
}

/// The first `max` characters, with an ellipsis when there are more.
pub fn head(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((end, _)) => format!("{}…", text[..end].trim_end()),
        None => text.to_owned(),
    }
}

/// Fallback provider display name before daemon provider list arrives.
pub fn provider_label_cow(id: &str) -> std::borrow::Cow<'static, str> {
    use std::borrow::Cow;
    match id {
        "claude" => Cow::Borrowed("Claude"),
        "codex" => Cow::Borrowed("Codex"),
        "opencode" => Cow::Borrowed("OpenCode"),
        "copilot" => Cow::Borrowed("GitHub Copilot"),
        "gemini" => Cow::Borrowed("Gemini"),
        "antigravity" => Cow::Borrowed("Antigravity"),
        "microagent" => Cow::Borrowed("Microagent"),
        "muse" => Cow::Borrowed("Muse Code"),
        "grok" => Cow::Borrowed("Grok Build"),
        "grok-cloud" => Cow::Borrowed("Grok Build Cloud"),
        "pi" => Cow::Borrowed("Pi"),
        "omp" => Cow::Borrowed("OMP"),
        "glm" => Cow::Borrowed("GLM"),
        "zai" | "z-ai" => Cow::Borrowed("Z.ai"),
        "kimi" => Cow::Borrowed("Kimi"),
        "minimax" => Cow::Borrowed("MiniMax"),
        "openrouter" => Cow::Borrowed("OpenRouter"),
        _ => match id.strip_suffix("-cloud").filter(|base| !base.is_empty()) {
            Some(base) => Cow::Owned(format!("{} Cloud", provider_label_cow(base))),
            None => Cow::Owned(capitalize(id)),
        },
    }
}

/// Whether `id` is a cloud provider listed below local providers in menus.
pub fn is_cloud_provider(id: &str) -> bool {
    id.ends_with("-cloud")
}

pub fn provider_label(id: &str) -> String {
    provider_label_cow(id).into_owned()
}

/// Provider display name from a daemon label or ID fallback, normalizing old Grok labels.
pub fn provider_entry_name<'a>(id: &str, label: Option<&'a str>) -> std::borrow::Cow<'a, str> {
    if let Some(label) = label.filter(|label| !label.is_empty()) {
        if id == "grok"
            && (label.eq_ignore_ascii_case("grok") || label.eq_ignore_ascii_case("grok cli"))
        {
            return std::borrow::Cow::Borrowed("Grok Build");
        }
        if id == "grok-cloud" && label.eq_ignore_ascii_case("grok cloud") {
            return std::borrow::Cow::Borrowed("Grok Build Cloud");
        }
        return std::borrow::Cow::Borrowed(label);
    }
    provider_label_cow(id)
}

/// The name the daemon reports for a provider, or one derived from its id, without allocating
/// for built-in providers when the daemon provides no custom label.
pub fn provider_name_cow<'a>(
    providers: &'a [ProviderSnapshotEntry],
    id: &str,
) -> std::borrow::Cow<'a, str> {
    let label = providers
        .iter()
        .find(|e| e.provider == id)
        .and_then(|e| e.label.as_deref());
    provider_entry_name(id, label)
}

/// The name the daemon reports for a provider, or one derived from its id.
pub fn provider_name(providers: &[ProviderSnapshotEntry], id: &str) -> String {
    provider_name_cow(providers, id).into_owned()
}

/// The name the daemon reports for a model, or one derived from its id.
pub fn model_name<'a>(
    providers: &'a [ProviderSnapshotEntry],
    provider: &str,
    id: &'a str,
) -> std::borrow::Cow<'a, str> {
    use std::borrow::Cow;
    providers
        .iter()
        .find(|e| e.provider == provider)
        .and_then(|e| e.models.as_ref()?.iter().find(|m| m.id == id))
        .map(|m| m.label.as_str())
        .filter(|label| !label.is_empty())
        .map_or_else(|| unlisted_model_name(id), Cow::Borrowed)
}

/// The name of a model that is not in the list of its provider.
pub fn unlisted_model_name(id: &str) -> std::borrow::Cow<'_, str> {
    use std::borrow::Cow;
    let id = id.rsplit('/').next().unwrap_or(id);
    claude_model_name(id).map_or(Cow::Borrowed(id), Cow::Owned)
}

/// "Opus 4.1" for `claude-opus-4-1-20250805`, as the daemon names the models it lists.
fn claude_model_name(id: &str) -> Option<String> {
    let id = id.strip_prefix("claude-")?;
    let (id, context) = id.strip_suffix("[1m]").map_or((id, ""), |id| (id, " 1M"));
    let (mut family, mut version) = (None, Vec::new());
    for part in id.split('-') {
        let is_number = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
        if is_number && part.len() <= 2 {
            version.push(part);
        } else if !(is_number && part.len() == 8) {
            let is_word = part.len() > 1 && part.bytes().all(|b| b.is_ascii_lowercase());
            if !is_word || family.replace(part).is_some() {
                return None;
            }
        }
    }
    let family = family.filter(|_| !version.is_empty())?;
    Some(format!("{} {}{context}", capitalize(family), version.join(".")))
}

/// Fast parser for UTC ISO-8601 timestamps (`YYYY-MM-DDTHH:MM:SS(.frac)?Z`) with Howard Hinnant's
/// `days_from_civil` (<https://howardhinnant.github.io/date_algorithms.html#days_from_civil>).
/// Offsets and non-canonical forms go to `jiff::Timestamp::parse`.
pub fn parse_iso_secs(iso: &str) -> Option<i64> {
    let b = iso.as_bytes();
    if b.len() >= 20
        && b[4] == b'-'
        && b[7] == b'-'
        && b[10] == b'T'
        && b[13] == b':'
        && b[16] == b':'
        && b[b.len() - 1] == b'Z'
        && (b.len() == 20
            || (b[19] == b'.'
                && b.len() > 21
                && b[20..b.len() - 1].iter().all(u8::is_ascii_digit)))
    {
        let d2 = |i: usize| -> Option<i64> {
            let a = b[i].checked_sub(b'0')?;
            let c = b[i + 1].checked_sub(b'0')?;
            (a < 10 && c < 10).then(|| i64::from(a) * 10 + i64::from(c))
        };
        if let (Some(y_hi), Some(y_lo), Some(month), Some(day), Some(hour), Some(min), Some(sec)) =
            (d2(0), d2(2), d2(5), d2(8), d2(11), d2(14), d2(17))
        {
            let year = y_hi * 100 + y_lo;
            let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
            let max_day = match month {
                1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
                4 | 6 | 9 | 11 => 30,
                2 => if leap { 29 } else { 28 },
                _ => 0,
            };
            if (1..=max_day).contains(&day) && hour <= 23 && min <= 59 && sec <= 59 {
                let y = if month <= 2 { year - 1 } else { year };
                let era = y.div_euclid(400);
                let yoe = y.rem_euclid(400);
                let doy = (153 * (if month > 2 { month - 3 } else { month + 9 }) + 2) / 5 + day - 1;
                let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
                let days = era * 146_097 + doe - 719_468;
                return Some(days * 86_400 + hour * 3_600 + min * 60 + sec);
            }
        }
    }
    iso.parse::<jiff::Timestamp>().ok().map(jiff::Timestamp::as_second)
}

/// The time a message takes to the daemon and back, in the largest unit that does not show zero.
pub fn format_latency(rtt: Duration) -> String {
    match rtt.as_nanos() {
        ns @ 0..1_000 => format!("{ns} ns"),
        ns @ 1_000..1_000_000 => format!("{} µs", ns / 1_000),
        ns => format!("{} ms", ns / 1_000_000),
    }
}

/// Formats a duration in seconds compactly, e.g. "42s", "1m 24s", "1h 5m".
pub fn format_duration_secs(secs: i64) -> String {
    let secs = secs.max(0);
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        let m = secs / 60;
        let s = secs % 60;
        if s == 0 {
            format!("{m}m")
        } else {
            format!("{m}m {s}s")
        }
    } else if secs < 86_400 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m == 0 {
            format!("{h}h")
        } else {
            format!("{h}h {m}m")
        }
    } else {
        let d = secs / 86_400;
        let h = (secs % 86_400) / 3600;
        if h == 0 {
            format!("{d}d")
        } else {
            format!("{d}d {h}h")
        }
    }
}

/// Formats a line count compactly, e.g. "107", "1.2k", "45.4k".
pub fn format_compact_count(n: usize) -> String {
    if n >= 1_000_000 {
        format!("{:.1}m", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

/// How long before `now` something happened, such as "5m" or "3d".
pub fn relative_time(secs: i64, now: i64) -> String {
    let elapsed = now.saturating_sub(secs);
    let unit = match elapsed {
        ..3600 => 60,
        3600..86_400 => 3600,
        _ => 86_400,
    };
    crate::pane::changes_in(unit - elapsed.rem_euclid(unit));
    match elapsed {
        ..60 => "now".to_owned(),
        60..3600 => format!("{}m", elapsed / 60),
        3600..86_400 => format!("{}h", elapsed / 3600),
        _ => format!("{}d", elapsed / 86_400),
    }
}

/// The local time of an ISO timestamp, such as "14:32", or "Dec 24, 14:32" on another day.
pub(crate) fn clock_time_from_timestamp(timestamp: jiff::Timestamp) -> String {
    let zone = jiff::tz::TimeZone::system();
    let at = timestamp.to_zoned_datetime(zone.clone());
    let today = jiff::Timestamp::now().to_zoned_datetime(zone).date();
    let format = if at.date() == today {
        "%H:%M"
    } else {
        "%b %-d, %H:%M"
    };
    at.strftime(format).to_string()
}

/// A date such as "2027-01-14" as "Jan 14, 2027", or "Jan 14" in the year `now` is in.
pub fn calendar_date(date: &str, now: i64) -> String {
    let Ok(date) = date.parse::<jiff::civil::Date>() else {
        return date.to_owned();
    };
    let year = jiff::Timestamp::from_second(now).map(|now| now.to_zoned_datetime(jiff::tz::TimeZone::system()).year());
    let format = if year.is_ok_and(|year| year == date.year()) { "%b %-d" } else { "%b %-d, %Y" };
    date.strftime(format).to_string()
}

pub fn clock_time(iso: &str) -> String {
    let Ok(timestamp) = iso.parse::<jiff::Timestamp>() else {
        return String::new();
    };
    clock_time_from_timestamp(timestamp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn provider_fallback_labels_match_cloud_variants() {
        for (id, label) in [
            ("claude", "Claude"),
            ("codex", "Codex"),
            ("antigravity", "Antigravity"),
            ("opencode", "OpenCode"),
            ("grok", "Grok Build"),
            ("pi", "Pi"),
            ("omp", "OMP"),
            ("microagent", "Microagent"),
            ("glm", "GLM"),
            ("kimi", "Kimi"),
            ("minimax", "MiniMax"),
            ("openrouter", "OpenRouter"),
        ] {
            assert_eq!(provider_label(id), label);
            assert_eq!(provider_label(&format!("{id}-cloud")), format!("{label} Cloud"));
            assert_eq!(provider_entry_name(id, Some("Custom account")), "Custom account");
        }
    }

    #[test]
    fn a_reason_starts_with_a_capital_unless_a_name_does_not() {
        assert_eq!(as_sentence("waiting for the key"), "Waiting for the key");
        assert_eq!(as_sentence("iOS build fails"), "iOS build fails");
        assert_eq!(as_sentence("hexu-server stopped"), "hexu-server stopped");
        assert_eq!(as_sentence("`npm test` fails"), "`npm test` fails");
        assert_eq!(as_sentence(""), "");
    }

    #[test]
    fn a_date_names_its_year_unless_it_is_this_one() {
        let now = "2026-12-30T12:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
        assert_eq!(calendar_date("2027-01-14", now), "Jan 14, 2027");
        assert_eq!(calendar_date("2026-03-02", now), "Mar 2");
        assert_eq!(calendar_date("soon", now), "soon");
    }

    #[test]
    fn a_model_that_is_not_listed_is_named_like_the_listed_ones() {
        for (id, name) in [
            ("claude-opus-5-6", "Opus 5.6"),
            ("claude-sonnet-5", "Sonnet 5"),
            ("claude-haiku-4-5-20251001", "Haiku 4.5"),
            ("claude-3-5-sonnet-20241022", "Sonnet 3.5"),
            ("claude-opus-4-8[1m]", "Opus 4.8 1M"),
            ("anthropic/claude-opus-4-1", "Opus 4.1"),
            ("claude-instant", "claude-instant"),
            ("claude-3-5-sonnet-latest", "claude-3-5-sonnet-latest"),
            ("claude-opus-4-5@20251101", "claude-opus-4-5@20251101"),
            ("claude-", "claude-"),
            ("openai/gpt-6.2-sol", "gpt-6.2-sol"),
        ] {
            assert_eq!(model_name(&[], "claude", id), name);
        }
        let listed: Vec<ProviderSnapshotEntry> = serde_json::from_value(json!([{
            "provider": "claude", "models": [{"id": "claude-opus-5-6", "label": "Opus"}],
        }]))
        .unwrap();
        assert_eq!(model_name(&listed, "claude", "claude-opus-5-6"), "Opus");
    }

    #[test]
    fn a_summary_that_was_cut_ends_with_an_ellipsis() {
        for (text, expected) in [
            ("ls  a\n-1", "ls a -1"),
            ("12345678", "12345678"),
            ("12345678 \n", "12345678"),
            ("123456789", "12345678…"),
            ("1234567 89", "1234567…"),
        ] {
            assert_eq!(single_line_summary(text, 8), expected, "{text:?}");
        }
        assert_eq!(head("rm -rf build", 12), "rm -rf build");
        assert_eq!(head("rm -rf build/", 12), "rm -rf build…");
    }

    #[test]
    fn home_relative_shortens_only_paths_under_home() {
        let Ok(home) = std::env::var("HOME") else {
            return;
        };
        let inside = std::path::Path::new(&home).join(".config/hexu-ui/config.json");
        assert_eq!(home_relative(&inside), "~/.config/hexu-ui/config.json");
        assert_eq!(home_relative(std::path::Path::new(&home)), "~");
        assert_eq!(
            home_relative(std::path::Path::new("/etc/paseo.json")),
            "/etc/paseo.json"
        );
    }

    #[test]
    fn error_texts_leave_out_the_system_code() {
        let refused = std::io::Error::from_raw_os_error(1);
        assert!(refused.to_string().contains("os error"));
        assert_eq!(error_text(&refused), "Operation not permitted");
        assert_eq!(error_text(&"it already ended"), "it already ended");
        assert_eq!(error_text(&"IO error: Connection refused (os error 111)"), "Connection refused");
    }

    #[test]
    fn relative_time_picks_the_largest_unit() {
        for (elapsed, expected) in [
            (-5, "now"),
            (59, "now"),
            (60, "1m"),
            (3_599, "59m"),
            (3_600, "1h"),
            (86_400, "1d"),
        ] {
            assert_eq!(relative_time(1_000, 1_000 + elapsed), expected);
        }
        assert_eq!(format_duration_secs(42), "42s");
        assert_eq!(format_duration_secs(84), "1m 24s");
        assert_eq!(format_duration_secs(120), "2m");
        assert_eq!(format_duration_secs(3_660), "1h 1m");
        assert_eq!(format_duration_secs(86_399), "23h 59m");
        assert_eq!(format_duration_secs(172_859), "2d");
        assert_eq!(format_duration_secs(265_200), "3d 1h");
        assert_eq!(format_compact_count(107), "107");
        assert_eq!(format_compact_count(45_400), "45.4k");
    }

    #[test]
    fn grok_provider_is_named_grok_build() {
        assert_eq!(provider_label("grok"), "Grok Build");
        assert_eq!(provider_label("grok-cloud"), "Grok Build Cloud");
        assert_eq!(provider_label("microagent"), "Microagent");
        assert_eq!(provider_entry_name("grok", Some("Grok")), "Grok Build");
        assert_eq!(provider_entry_name("grok", Some("Grok CLI")), "Grok Build");
        assert_eq!(provider_entry_name("grok", Some("Grok Work")), "Grok Work");
        assert_eq!(provider_entry_name("grok-cloud", Some("Grok Cloud")), "Grok Build Cloud");
        assert_eq!(provider_entry_name("grok-cloud", Some("Grok Build Cloud")), "Grok Build Cloud");
    }
}
