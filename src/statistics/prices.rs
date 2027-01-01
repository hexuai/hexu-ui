//! What tokens cost at the list prices of the companies that sell them, per million tokens in US
//! dollars. The table is an extract of <https://models.dev/api.json>, which can be read again.

use crate::benchmarks::{resolve_alias, without_suffix};
use crate::session::{state_dir, write_private};
use crate::statistics::Amount;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ops::AddAssign;
use std::time::Duration;

pub use crate::benchmarks::is_refresh_due;

/// To renew it, press **Update prices** in the app and take `vendors` from its [`FILE`].
const BUNDLED_ZLIB: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/models.json.zlib"));

fn bundled_json() -> &'static str {
    static JSON: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    JSON.get_or_init(|| {
        use std::io::Read as _;
        let mut out = String::new();
        flate2::read::ZlibDecoder::new(BUNDLED_ZLIB)
            .read_to_string(&mut out)
            .expect("bundled model prices decode");
        out
    })
}
/// When the bundled table was taken.
pub const BUNDLED_DATE: &str = "2026-12-29";
const FILE: &str = "model-prices.json";
const ADDRESS: &str = "https://models.dev/api.json";
const MAX_DOWNLOAD: u64 = 64 << 20;
/// Retry cooldown for automatic refresh if list remains stale.
const RETRY: Duration = Duration::from_secs(60 * 60);
/// Whoever makes a model is asked for its price before those who resell it.
const MAKERS: [&str; 14] = [
    "anthropic", "openai", "google", "xai", "deepseek", "zai", "moonshotai", "minimax", "mistral",
    "alibaba", "xiaomi", "meta", "stepfun", "nvidia",
];
const RESELLERS: [&str; 3] = ["opencode", "opencode-go", "openrouter"];
/// Prompt sizes above which some prices change. Usage is kept by the number of them it exceeds.
pub const STEPS: [u64; 7] =
    [32_000, 100_000, 128_000, 200_000, 256_000, 272_000, 512_000];
/// The table has the price of a cache entry that lasts 5 minutes. Anthropic takes 2 times the
/// input price for one that lasts an hour.
const HOUR_CACHE: f64 = 2.0;
/// What Anthropic adds when a request has to be handled in the US.
const US_ONLY: f64 = 1.1;
/// Dollars for one web search of Claude.
const SEARCH: f64 = 0.01;

/// Which of [`STEPS`] a prompt of this many tokens exceeds.
pub fn size_class(prompt: u64) -> u8 {
    STEPS.iter().filter(|step| prompt > **step).count() as u8
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Rates {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write: Option<f64>,
}

impl Rates {
    fn is_free(&self) -> bool {
        self.input == 0.0 && self.output == 0.0
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Tier {
    #[serde(flatten)]
    rates: Rates,
    tier: TierSize,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct TierSize {
    #[serde(rename = "type")]
    kind: String,
    size: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Cost {
    #[serde(flatten)]
    rates: Rates,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    tiers: Vec<Tier>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Mode {
    #[serde(default)]
    cost: Option<Rates>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Experimental {
    #[serde(default)]
    modes: HashMap<String, Mode>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Model {
    #[serde(default)]
    cost: Option<Cost>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    experimental: Option<Experimental>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Vendor {
    models: HashMap<String, Model>,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    /// The day it was downloaded.
    date: String,
    vendors: HashMap<String, Vendor>,
}

/// The price of one model at one speed.
#[derive(Clone, Debug, PartialEq)]
pub struct Price {
    base: Rates,
    /// The largest prompt last.
    tiers: Vec<(u64, Rates)>,
    is_anthropic: bool,
}

/// Dollars for each kind of token.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Dollars {
    pub input: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub output: f64,
    pub searches: f64,
    /// Agent-reported cost for unpriced models.
    pub reported: f64,
    /// What the tokens from the cache would have cost more as input, less the surcharge for
    /// writing them there. Below 0 when little was read again.
    pub saved: f64,
}

impl Dollars {
    pub fn total(&self) -> f64 {
        self.input + self.cache_read + self.cache_write + self.output + self.searches + self.reported
    }
}

impl AddAssign for Dollars {
    fn add_assign(&mut self, other: Self) {
        self.input += other.input;
        self.cache_read += other.cache_read;
        self.cache_write += other.cache_write;
        self.output += other.output;
        self.searches += other.searches;
        self.reported += other.reported;
        self.saved += other.saved;
    }
}

impl Price {
    /// `size_class` is that of the prompt of each request.
    pub fn of(&self, amount: &Amount, size_class: u8, us_only: bool) -> Dollars {
        let above = size_class.checked_sub(1).and_then(|at| STEPS.get(usize::from(at)));
        let tier = self.tiers.iter().rev().find(|(size, _)| above.is_some_and(|above| size <= above));
        let rates = tier.map_or(&self.base, |(_, rates)| rates);
        let factor = if us_only && self.is_anthropic { US_ONLY } else { 1.0 } / 1e6;
        let cost = |tokens: u64, rate: f64| tokens as f64 * rate * factor;
        let write = rates.cache_write.unwrap_or(rates.input);
        let hour = if self.is_anthropic { rates.input * HOUR_CACHE } else { write };
        let cache_read = cost(amount.cache_read, rates.cache_read.unwrap_or(rates.input));
        let cache_write = cost(amount.cache_write, write) + cost(amount.cache_write_hour, hour);
        let cached = amount.cache_read + amount.cache_write + amount.cache_write_hour;
        Dollars {
            input: cost(amount.input, rates.input),
            cache_read,
            cache_write,
            output: cost(amount.output, rates.output),
            reported: 0.0,
            searches: if self.is_anthropic { amount.searches as f64 * SEARCH } else { 0.0 },
            saved: cost(cached, rates.input) - cache_read - cache_write,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Prices {
    /// The day of the table, such as `2026-12-29`.
    pub date: String,
    vendors: HashMap<String, Vendor>,
}

impl Prices {
    pub fn bundled() -> Self {
        let vendors = serde_json::from_str(bundled_json()).unwrap_or_default();
        Self { date: BUNDLED_DATE.into(), vendors }
    }

    /// Uses the newer bundled or downloaded table, retaining models found only in the other.
    pub fn load() -> Self {
        let bundled = Self::bundled();
        let text = state_dir().and_then(|dir| std::fs::read(dir.join(FILE)).ok());
        let saved = text.and_then(|text| serde_json::from_slice::<Saved>(&text).ok());
        match saved.map(|saved| Self { date: saved.date, vendors: saved.vendors }) {
            Some(saved) => bundled.or_newer(saved),
            None => bundled,
        }
    }

    fn or_newer(self, saved: Self) -> Self {
        if saved.date > self.date { saved.keeping(&self) } else { self.keeping(&saved) }
    }

    /// Keeps the prices of `text`, which is what [`ADDRESS`] answers.
    fn parse(text: &[u8], date: String) -> Result<Self, &'static str> {
        const UNKNOWN: &str = "The price list has a form that is not known here.";
        let mut vendors: HashMap<String, Vendor> =
            serde_json::from_slice(text).map_err(|_| UNKNOWN)?;
        let known = Self::bundled().vendors;
        vendors.retain(|name, _| known.contains_key(name));
        for vendor in vendors.values_mut() {
            vendor.models.retain(|_, model| model.cost.is_some());
        }
        let prices = Self { date, vendors };
        // A list without the two largest would take prices away.
        let has = |vendor: &str| prices.vendors.get(vendor).is_some_and(|v| !v.models.is_empty());
        if has("anthropic") && has("openai") { Ok(prices) } else { Err(UNKNOWN) }
    }

    /// Adds the models of `old` that this list no longer has, so that what was used of them keeps
    /// its price.
    fn keeping(mut self, old: &Self) -> Self {
        for (name, vendor) in &old.vendors {
            let models = &mut self.vendors.entry(name.clone()).or_default().models;
            for (name, model) in &vendor.models {
                models.entry(name.clone()).or_insert_with(|| model.clone());
            }
        }
        self
    }

    /// Reads the current list from models.dev, adds what only `old` has and saves it. Nothing
    /// about this computer is sent.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn download(date: String, old: &Self) -> Result<Self, &'static str> {
        const FAILED: &str = "The price list could not be downloaded.";
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        let mut response = ureq::Agent::new_with_config(config).get(ADDRESS).call().map_err(|error| {
            log::warn!("cannot download the price list: {error}");
            FAILED
        })?;
        let text = response.body_mut().with_config().limit(MAX_DOWNLOAD).read_to_vec();
        let prices = Self::parse(&text.map_err(|_| FAILED)?, date)?.keeping(old);
        let saved = Saved { date: prices.date.clone(), vendors: prices.vendors.clone() };
        if let (Some(dir), Ok(text)) = (state_dir(), serde_json::to_vec(&saved))
            && let Err(error) = write_private(&dir, FILE, &text)
        {
            log::warn!("cannot save the price list: {error}");
        }
        Ok(prices)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn download(_date: String, _old: &Self) -> Result<Self, &'static str> {
        Err("Price list downloads are unavailable in the browser.")
    }

    fn model(&self, vendor: &str, model: &str) -> Option<&Model> {
        let models = &self.vendors.get(vendor)?.models;
        let found = models.get(model).or_else(|| models.get(without_suffix(model)));
        found.filter(|model| model.cost.is_some())
    }

    /// The price of `model` at `vendor`, or at whoever makes it when the vendor has none. Vendors
    /// that sell a subscription list some models as free, for which the maker is asked too.
    pub fn find(&self, vendor: &str, model: &str, fast: bool) -> Option<Price> {
        let model = resolve_alias(model);
        let bare = model.rsplit_once('/').map_or(model, |(_, bare)| bare);
        let vendors = [vendor].into_iter().chain(MAKERS).chain(RESELLERS);
        let mut free = None;
        for vendor in vendors {
            for name in [model, bare] {
                let Some(found) = self.model(vendor, name) else { continue };
                let price = found.price(vendor, fast);
                if price.as_ref().is_some_and(|price| price.base.is_free() && price.tiers.is_empty()) {
                    free = free.or(price);
                } else if price.is_some() {
                    return price;
                }
            }
        }
        let paid = model.strip_suffix("-free").or_else(|| model.strip_suffix(":free"));
        let paid = paid.and_then(|paid| self.find(vendor, paid, fast));
        paid.or(free)
    }
}

impl Model {
    fn price(&self, vendor: &str, fast: bool) -> Option<Price> {
        let cost = self.cost.as_ref()?;
        let fast_rates = || self.experimental.as_ref()?.modes.get("fast")?.cost;
        let is_anthropic = vendor == "anthropic";
        if let Some(base) = fast.then(fast_rates).flatten() {
            return Some(Price { base, tiers: Vec::new(), is_anthropic });
        }
        let tiers = cost.tiers.iter().filter(|tier| tier.tier.kind == "context");
        let mut tiers: Vec<_> = tiers.map(|tier| (tier.tier.size, tier.rates)).collect();
        tiers.sort_by_key(|(size, _)| *size);
        Some(Price { base: cost.rates, tiers, is_anthropic })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Instant;

    fn close(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-9
    }

    #[test]
    fn claude_costs_what_its_price_list_says() {
        let prices = Prices::bundled();
        let opus = prices.find("anthropic", "claude-opus-4-5-20251101", false).expect("opus");
        let million = 1_000_000;
        let tokens = Amount {
            input: million,
            cache_read: million,
            cache_write: million,
            cache_write_hour: million,
            output: million,
            searches: 100,
            ..Amount::default()
        };
        let cost = opus.of(&tokens, 0, false);
        assert!(close(cost.input, 5.0) && close(cost.output, 25.0), "{cost:?}");
        assert!(close(cost.cache_read, 0.5) && close(cost.cache_write, 6.25 + 10.0), "{cost:?}");
        assert!(close(cost.searches, 1.0) && close(cost.saved, 15.0 - 16.75), "{cost:?}");
        let us = opus.of(&tokens, 0, true);
        assert!(close(us.input, 5.5) && close(us.searches, 1.0), "{us:?}");
    }

    #[test]
    fn a_large_prompt_and_fast_mode_have_their_own_prices() {
        let prices = Prices::bundled();
        let tokens = Amount { input: 1_000_000, ..Amount::default() };
        let haiku = prices.find("anthropic", "claude-haiku-5-5", false).expect("haiku");
        assert!(close(haiku.of(&tokens, size_class(100_000), false).input, 0.1));
        assert!(close(haiku.of(&tokens, size_class(100_001), false).input, 0.5));
        let normal = prices.find("anthropic", "claude-opus-5-5", false).expect("normal");
        let fast = prices.find("anthropic", "claude-opus-5-5", true).expect("fast");
        assert!(close(normal.base.input, 4.0) && close(fast.base.input, 8.0));
    }

    #[test]
    fn every_step_of_the_bundled_prices_is_kept_apart() {
        for (vendor, models) in &Prices::bundled().vendors {
            for (name, model) in &models.models {
                for tier in model.cost.iter().flat_map(|cost| &cost.tiers) {
                    assert!(STEPS.contains(&tier.tier.size), "{vendor}/{name} {}", tier.tier.size);
                }
            }
        }
    }

    #[test]
    fn a_model_is_found_at_its_maker_when_the_vendor_has_no_price() {
        let prices = Prices::bundled();
        let direct = prices.find("anthropic", "claude-fable-5-2", false);
        assert!(direct.is_some());
        assert_eq!(prices.find("unknown", "claude-fable-5-2[1m]", false), direct);
        assert_eq!(prices.find("gateway", "anthropic/claude-fable-5-2", false), direct);
        assert_eq!(prices.find("openai", "codex-auto-review", false), None);
        let google = prices.find("google", "gemini-helium", false);
        assert!(google.is_some());
        assert_eq!(prices.find("", "gemini-4-helium", false), google);
        assert_eq!(prices.find("", "", false), None);
    }

    #[test]
    fn a_downloaded_list_needs_the_form_that_is_known() {
        let day = || "2030-01-01".to_owned();
        assert!(Prices::parse(b"<html>", day()).is_err());
        assert!(Prices::parse(b"{}", day()).is_err());
        let prices = Prices::parse(bundled_json().as_bytes(), day()).expect("prices");
        assert!(prices.find("openai", "gpt-6.2-sol", false).is_some());
        assert_eq!(prices.date, "2030-01-01");
    }

    #[test]
    fn a_list_is_old_after_a_week() {
        let today = jiff::civil::date(2030, 1, 10);
        let due = |date| is_refresh_due(date, today, None, Instant::now());
        assert!(!due("2030-01-10"));
        assert!(!due("2030-01-04"), "6 days");
        assert!(due("2030-01-03"), "7 days");
        assert!(due("2029-01-10"));
        assert!(!due("2030-02-01"), "in the future");
        assert!(due("") && due("soon"), "cannot be read");
    }

    #[test]
    fn an_old_list_is_not_asked_for_again_within_an_hour() {
        let today = jiff::civil::date(2030, 1, 10);
        let tried = Instant::now();
        let due = |after| is_refresh_due("2030-01-01", today, Some(tried), tried + after);
        assert!(!due(Duration::ZERO));
        assert!(!due(RETRY - Duration::from_secs(1)));
        assert!(due(RETRY));
    }

    #[test]
    fn a_new_list_keeps_the_models_that_it_no_longer_has() {
        let list = |text: &str| Prices {
            date: String::new(),
            vendors: serde_json::from_str(text).expect("vendors"),
        };
        let old = list(
            r#"{"anthropic": {"models": {"retired": {"cost": {"input": 1}},
            "changed": {"cost": {"input": 2}}}}, "gone": {"models": {"last": {"cost": {"input": 3}}}}}"#,
        );
        let new = list(r#"{"anthropic": {"models": {"changed": {"cost": {"input": 4}}}}}"#);
        let merged = new.keeping(&old);
        let input = |vendor, model| merged.find(vendor, model, false).expect(model).base.input;
        assert!(close(input("anthropic", "retired"), 1.0));
        assert!(close(input("anthropic", "changed"), 4.0));
        assert!(close(input("gone", "last"), 3.0));
    }

    #[test]
    fn an_update_of_the_app_keeps_the_models_that_only_the_saved_list_has() {
        let list = |date: &str, name: &str, input: f64| {
            let cost = Cost { rates: Rates { input, ..Rates::default() }, tiers: Vec::new() };
            let model = |cost| Model { cost: Some(cost), experimental: None };
            let models = [("both".to_owned(), model(cost.clone())), (name.to_owned(), model(cost))];
            let vendor = Vendor { models: models.into_iter().collect() };
            Prices { date: date.into(), vendors: [("openai".to_owned(), vendor)].into() }
        };
        for (saved_date, date, both) in
            [("2030-01-01", "2030-02-01", 1.0), ("2030-03-01", "2030-03-01", 2.0)]
        {
            let bundled = list("2030-02-01", "bundled", 1.0);
            let prices = bundled.or_newer(list(saved_date, "saved", 2.0));
            let input = |model| prices.find("openai", model, false).expect(model).base.input;
            assert_eq!(prices.date, date);
            assert!(close(input("both"), both));
            assert!(close(input("bundled"), 1.0) && close(input("saved"), 2.0));
        }
    }
}
