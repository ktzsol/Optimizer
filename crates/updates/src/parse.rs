//! Pure helpers: CIM date conversion.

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
}
