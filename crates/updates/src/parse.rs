//! Pure helpers: date conversion, update classification and error descriptions.

use core_types::{RebootBehavior, UpdateKind};

/// `HRESULT` Windows Update returns when a search finds nothing applicable.
pub const WU_E_NO_UPDATE: i32 = 0x8024_0024_u32 as i32;
/// `HRESULT` for a cancelled search.
pub const WU_E_OPERATIONCANCELLED: i32 = 0x8024_000B_u32 as i32;

/// Year, month, day for a count of days since 1970-01-01 (proleptic Gregorian).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// `20230405000000.000000+000` -> `2023-04-05`.
pub fn cim_date(s: &str) -> Option<String> {
    let b = s.as_bytes();
    if b.len() < 8 || !b[..8].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let year = &s[0..4];
    let month: u32 = s[4..6].parse().ok()?;
    let day: u32 = s[6..8].parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    Some(format!("{year}-{month:02}-{day:02}"))
}

/// Days from 1899-12-30 (OLE automation epoch) to 1970-01-01.
const OLE_TO_UNIX_DAYS: i64 = 25_569;

fn ole_valid(days: f64) -> bool {
    days.is_finite() && days > 0.0
}

/// OLE DATE -> `YYYY-MM-DD`. Zero means "unknown" to Windows Update.
pub fn ole_date(days: f64) -> Option<String> {
    if !ole_valid(days) {
        return None;
    }
    let (y, m, d) = civil_from_days(days.floor() as i64 - OLE_TO_UNIX_DAYS);
    (y <= 9999).then(|| format!("{y:04}-{m:02}-{d:02}"))
}

/// OLE DATE -> `YYYY-MM-DD HH:MM`.
pub fn ole_datetime(days: f64) -> Option<String> {
    if !ole_valid(days) {
        return None;
    }
    let total_minutes = (days * 1440.0).round() as i64;
    let (day, minute) = (total_minutes.div_euclid(1440), total_minutes.rem_euclid(1440));
    let (y, m, d) = civil_from_days(day - OLE_TO_UNIX_DAYS);
    (y <= 9999).then(|| format!("{y:04}-{m:02}-{d:02} {:02}:{:02}", minute / 60, minute % 60))
}

pub fn classify(is_driver: bool, categories: &[String], severity: Option<&str>) -> UpdateKind {
    if is_driver {
        return UpdateKind::Driver;
    }
    let has = |name: &str| categories.iter().any(|c| c.eq_ignore_ascii_case(name));
    if has("Security Updates") || severity.is_some_and(|s| !s.trim().is_empty()) {
        UpdateKind::Security
    } else if has("Critical Updates") {
        UpdateKind::Critical
    } else {
        UpdateKind::Other
    }
}

/// Maps `InstallationRebootBehavior`: irbNeverReboots = 0, irbAlwaysRequiresReboot = 1,
/// irbCanRequestReboot = 2.
pub fn reboot_behavior(v: i32) -> RebootBehavior {
    match v {
        0 => RebootBehavior::Never,
        1 => RebootBehavior::Always,
        2 => RebootBehavior::MayRequire,
        _ => RebootBehavior::Unknown,
    }
}

pub fn describe_wu_error(hr: i32) -> String {
    let code = hr as u32;
    let text = match code {
        0x8024_000B => "The search was cancelled.",
        0x8024_001E => "The Windows Update service is stopping.",
        0x8024_001F | 0x8024_402C | 0x8007_2EE7 | 0x8007_2EFD => "No connection to Windows Update (check the network).",
        0x8024_0021 | 0x8024_401C | 0x8007_2EE2 => "Windows Update timed out.",
        0x8024_0025 | 0x8024_002E | 0x8024_002F => "Windows Update is disabled by policy.",
        0x8024_0032 => "Invalid search criteria (bug).",
        0x8024_004A => "Windows setup is in progress; try later.",
        0x8007_0422 => "The Windows Update service is disabled.",
        0x8007_0005 => "Access denied by Windows Update.",
        _ => return format!("Windows Update error 0x{code:08X}"),
    };
    format!("{text} (0x{code:08X})")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cim_dates() {
        assert_eq!(cim_date("20230405000000.000000+000").as_deref(), Some("2023-04-05"));
        assert_eq!(cim_date("20230405").as_deref(), Some("2023-04-05"));
        assert_eq!(cim_date("2023040"), None);
        assert_eq!(cim_date("2023-04-05"), None);
        assert_eq!(cim_date("20231305000000.000000+000"), None);
        assert_eq!(cim_date("20230400000000.000000+000"), None);
        assert_eq!(cim_date(""), None);
    }

    #[test]
    fn ole_dates() {
        assert_eq!(ole_date(45000.0).as_deref(), Some("2023-03-15"));
        assert_eq!(ole_date(45000.75).as_deref(), Some("2023-03-15"));
        assert_eq!(ole_date(0.0), None);
        assert_eq!(ole_date(-5.0), None);
        assert_eq!(ole_date(f64::NAN), None);
        assert_eq!(ole_date(f64::INFINITY), None);
        assert_eq!(ole_date(3_000_000.0), None);
        assert_eq!(ole_date(2_958_465.0).as_deref(), Some("9999-12-31"));
        assert_eq!(ole_datetime(45000.5).as_deref(), Some("2023-03-15 12:00"));
        assert_eq!(ole_datetime(0.0), None);
        assert_eq!(ole_datetime(f64::NAN), None);
    }

    #[test]
    fn classification() {
        let cats = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(classify(true, &cats(&["Security Updates"]), Some("Critical")), UpdateKind::Driver);
        assert_eq!(classify(false, &cats(&["security updates"]), None), UpdateKind::Security);
        assert_eq!(classify(false, &cats(&["Updates"]), Some("Important")), UpdateKind::Security);
        assert_eq!(classify(false, &cats(&["Critical UPDATES"]), None), UpdateKind::Critical);
        assert_eq!(classify(false, &cats(&["Definition Updates"]), Some("")), UpdateKind::Other);
        assert_eq!(classify(false, &[], None), UpdateKind::Other);
    }

    #[test]
    fn reboot_mapping() {
        assert_eq!(reboot_behavior(0), RebootBehavior::Never);
        assert_eq!(reboot_behavior(1), RebootBehavior::Always);
        assert_eq!(reboot_behavior(2), RebootBehavior::MayRequire);
        assert_eq!(reboot_behavior(7), RebootBehavior::Unknown);
    }

    #[test]
    fn wu_errors() {
        let m = describe_wu_error(0x8024_001F_u32 as i32);
        assert!(m.contains("0x8024001F"));
        assert!(m.contains("No connection to Windows Update"));
        assert_eq!(describe_wu_error(0x1234_i32), "Windows Update error 0x00001234");
        assert!(describe_wu_error(0x8007_0422_u32 as i32).contains("disabled"));
    }
}
