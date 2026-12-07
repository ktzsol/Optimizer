//! Scores an installed device driver by how much attention it needs. Pure functions over
//! [`DriverFacts`]; no OS access. Like the process score this is a triage aid, never a verdict.

use core_types::{Reason, Risk};

/// Weights (points added to the score). Tunable.
pub const W_PROBLEM: i32 = 60;
pub const W_UNSIGNED: i32 = 45;
pub const W_GENERIC: i32 = 40;
pub const W_OLD_5Y: i32 = 25;
pub const W_OLD_3Y: i32 = 12;

/// Age limits in days (365.25 days per year, rounded down).
const DAYS_5Y: i64 = 1826;
const DAYS_3Y: i64 = 1095;

/// What the score is computed from; built from one WMI row.
#[derive(Debug, Clone, Default)]
pub struct DriverFacts {
    pub device_name: Option<String>,
    pub device_class: Option<String>,
    pub provider: Option<String>,
    pub manufacturer: Option<String>,
    /// `YYYY-MM-DD`.
    pub driver_date: Option<String>,
    pub is_signed: Option<bool>,
    pub problem_code: Option<u32>,
}

fn reason(code: &str, text: impl Into<String>, weight: i32) -> Reason {
    Reason { code: code.to_owned(), text: text.into(), weight }
}

/// Days since 1970-01-01 for a proleptic Gregorian date.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `YYYY-MM-DD` -> days since the Unix epoch.
fn parse_days(date: &str) -> Option<i64> {
    let mut parts = date.trim().split('-');
    let y: i64 = parts.next()?.parse().ok()?;
    let m: i64 = parts.next()?.parse().ok()?;
    let d: i64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) || !(1601..=9999).contains(&y) {
        return None;
    }
    Some(days_from_civil(y, m, d))
}

fn problem_text(code: u32) -> String {
    let meaning = match code {
        1 => Some("the device isn't configured correctly"),
        10 => Some("the device can't start"),
        18 => Some("the drivers need to be reinstalled"),
        28 => Some("drivers not installed"),
        31 => Some("the device isn't working properly"),
        43 => Some("device stopped and reported a problem"),
        52 => Some("driver signature couldn't be verified"),
        _ => None,
    };
    match meaning {
        Some(m) => format!("Windows reports a problem with this device (code {code}: {m})"),
        None => format!("Windows reports a problem with this device (code {code})"),
    }
}

fn contains_ci(s: &Option<String>, needle: &str) -> bool {
    s.as_deref().is_some_and(|v| v.to_lowercase().contains(needle))
}

fn is_generic_fallback(f: &DriverFacts) -> bool {
    let class = f.device_class.as_deref().unwrap_or("").to_ascii_uppercase();
    match class.as_str() {
        "DISPLAY" => {
            let basic = |s: &Option<String>| contains_ci(s, "basic display") || contains_ci(s, "basic render");
            basic(&f.device_name) || basic(&f.provider)
        }
        "NET" | "MEDIA" => contains_ci(&f.device_name, "microsoft basic"),
        _ => false,
    }
}

fn is_microsoft(f: &DriverFacts) -> bool {
    match f.provider.as_ref().or(f.manufacturer.as_ref()) {
        Some(p) => p.to_lowercase().contains("microsoft"),
        None => false,
    }
}

pub fn score_driver(f: &DriverFacts, now_unix: u64) -> (u8, Risk, Vec<Reason>) {
    let mut reasons = Vec::new();

    if let Some(code) = f.problem_code.filter(|c| *c != 0) {
        if code == 22 {
            // Disabled by the user in Device Manager: a choice, not a fault.
            reasons.push(reason("driver.disabled", "Disabled in Device Manager", 0));
        } else {
            reasons.push(reason("driver.problem", problem_text(code), W_PROBLEM));
        }
    }
    if f.is_signed == Some(false) {
        reasons.push(reason(
            "driver.unsigned",
            "Windows doesn't consider this driver package signed by a trusted publisher",
            W_UNSIGNED,
        ));
    }
    if is_generic_fallback(f) {
        reasons.push(reason(
            "driver.generic",
            "Using Windows' basic display driver; the GPU vendor's driver isn't installed",
            W_GENERIC,
        ));
    }

    let microsoft = is_microsoft(f);
    if !microsoft && let Some(date_days) = f.driver_date.as_deref().and_then(parse_days) {
        let now_days = (now_unix / 86_400) as i64;
        let age = now_days - date_days;
        if age > DAYS_5Y {
            reasons.push(reason("driver.old5", "The driver is more than 5 years old", W_OLD_5Y));
        } else if age > DAYS_3Y {
            reasons.push(reason("driver.old3", "The driver is more than 3 years old", W_OLD_3Y));
        }
    }

    if reasons.is_empty() && microsoft && f.is_signed == Some(true) {
        reasons.push(reason("driver.inbox", "Windows inbox driver", 0));
    }

    let total: i32 = reasons.iter().map(|r| r.weight).sum();
    let score = total.clamp(0, 100) as u8;
    (score, Risk::from_score(score), reasons)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-10-24 00:00 UTC.
    const NOW: u64 = 1_792_800_000;

    fn facts() -> DriverFacts {
        DriverFacts {
            device_name: Some("Some Device".to_owned()),
            device_class: Some("NET".to_owned()),
            provider: Some("Acme".to_owned()),
            manufacturer: Some("Acme".to_owned()),
            driver_date: Some("2026-01-01".to_owned()),
            is_signed: Some(true),
            problem_code: None,
        }
    }

    fn codes(r: &[Reason]) -> Vec<&str> {
        r.iter().map(|x| x.code.as_str()).collect()
    }

    #[test]
    fn date_math() {
        assert_eq!(parse_days("1970-01-01"), Some(0));
        assert_eq!(parse_days("2000-03-01"), Some(11_017));
        assert_eq!(parse_days("2026-13-01"), None);
        assert_eq!(parse_days("junk"), None);
        assert_eq!(NOW / 86_400, parse_days("2026-10-24").unwrap() as u64);
    }

    #[test]
    fn clean_third_party_driver_is_low_with_no_reasons() {
        let (s, r, why) = score_driver(&facts(), NOW);
        assert_eq!((s, r), (0, Risk::Low));
        assert!(why.is_empty());
    }

    #[test]
    fn problem_alone() {
        let f = DriverFacts { problem_code: Some(28), ..facts() };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (60, Risk::High));
        assert_eq!(codes(&why), ["driver.problem"]);
        assert!(why[0].text.contains("code 28") && why[0].text.contains("drivers not installed"));
        let f = DriverFacts { problem_code: Some(99), ..facts() };
        assert!(score_driver(&f, NOW).2[0].text.ends_with("(code 99)"));
        let f = DriverFacts { problem_code: Some(0), ..facts() };
        assert_eq!(score_driver(&f, NOW).0, 0);
    }

    #[test]
    fn disabled_device_is_not_a_fault() {
        let f = DriverFacts { problem_code: Some(22), ..facts() };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (0, Risk::Low));
        assert_eq!(codes(&why), ["driver.disabled"]);
        assert_eq!(why[0].weight, 0);
    }

    #[test]
    fn unsigned_alone() {
        let f = DriverFacts { is_signed: Some(false), ..facts() };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (45, Risk::Medium));
        assert_eq!(codes(&why), ["driver.unsigned"]);
        let f = DriverFacts { is_signed: None, ..facts() };
        assert_eq!(score_driver(&f, NOW).0, 0);
    }

    #[test]
    fn generic_display_and_net() {
        let f = DriverFacts {
            device_name: Some("Microsoft Basic Display Adapter".to_owned()),
            device_class: Some("DISPLAY".to_owned()),
            provider: Some("Microsoft".to_owned()),
            manufacturer: Some("(Standard display types)".to_owned()),
            driver_date: Some("2006-06-21".to_owned()),
            ..facts()
        };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (40, Risk::Medium));
        assert_eq!(codes(&why), ["driver.generic"]);

        let net = DriverFacts { device_name: Some("Microsoft Basic Network".to_owned()), ..facts() };
        assert_eq!(score_driver(&net, NOW).0, 40);
        // A real display adapter is not generic.
        let gpu = DriverFacts { device_class: Some("DISPLAY".to_owned()), ..facts() };
        assert_eq!(score_driver(&gpu, NOW).0, 0);
    }

    #[test]
    fn age_tiers() {
        let old5 = DriverFacts { driver_date: Some("2019-01-01".to_owned()), ..facts() };
        assert_eq!(codes(&score_driver(&old5, NOW).2), ["driver.old5"]);
        assert_eq!(score_driver(&old5, NOW).0, 25);
        let old3 = DriverFacts { driver_date: Some("2022-01-01".to_owned()), ..facts() };
        assert_eq!(codes(&score_driver(&old3, NOW).2), ["driver.old3"]);
        assert_eq!(score_driver(&old3, NOW).0, 12);
        let missing = DriverFacts { driver_date: None, ..facts() };
        assert!(score_driver(&missing, NOW).2.is_empty());
        let bad = DriverFacts { driver_date: Some("garbage".to_owned()), ..facts() };
        assert!(score_driver(&bad, NOW).2.is_empty());
    }

    #[test]
    fn microsoft_is_exempt_from_age_and_old_inbox_scores_low() {
        let f = DriverFacts {
            provider: Some("Microsoft".to_owned()),
            manufacturer: Some("Microsoft".to_owned()),
            driver_date: Some("2006-06-21".to_owned()),
            ..facts()
        };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (0, Risk::Low));
        assert_eq!(codes(&why), ["driver.inbox"]);
        assert_eq!(why[0].weight, 0);
    }

    #[test]
    fn combinations_clamp_at_100() {
        let f = DriverFacts {
            problem_code: Some(52),
            is_signed: Some(false),
            driver_date: Some("2010-01-01".to_owned()),
            ..facts()
        };
        let (s, r, why) = score_driver(&f, NOW);
        assert_eq!((s, r), (100, Risk::High));
        assert_eq!(why.iter().map(|x| x.weight).sum::<i32>(), 130);
    }

    #[test]
    fn unsigned_problem_device_is_high() {
        let f = DriverFacts { problem_code: Some(43), is_signed: Some(false), ..facts() };
        assert_eq!(score_driver(&f, NOW).1, Risk::High);
    }
}
