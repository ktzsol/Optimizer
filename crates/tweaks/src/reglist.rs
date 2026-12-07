//! One `key=value` entry inside a semicolon-separated REG_SZ (e.g. `DirectXUserGlobalSettings`).

fn entries(current: &str) -> impl Iterator<Item = (&str, &str)> {
    current.split(';').filter_map(|seg| {
        let seg = seg.trim();
        if seg.is_empty() {
            return None;
        }
        let (k, v) = seg.split_once('=').unwrap_or((seg, ""));
        Some((k.trim(), v.trim()))
    })
}

/// The value of the first entry named `key` (case-insensitive), or `None`.
pub fn list_get(current: Option<&str>, key: &str) -> Option<String> {
    entries(current?).find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.to_owned())
}

/// The string after setting (`Some`) or removing (`None`) the entry `key`. A `None` result means
/// nothing is left and the registry value should be deleted. Other segments are kept exactly as
/// they were (spacing, casing, empty and bare segments included).
pub fn list_set(current: Option<&str>, key: &str, value: Option<&str>) -> Option<String> {
    let mut kept: Vec<String> = Vec::new();
    let mut placed = false;
    for seg in current.unwrap_or("").split(';') {
        let trimmed = seg.trim();
        let name = trimmed.split_once('=').map_or(trimmed, |(k, _)| k).trim();
        if !name.eq_ignore_ascii_case(key) {
            kept.push(seg.to_owned());
        } else if let (Some(new), false) = (value, placed) {
            kept.push(format!("{name}={new}"));
            placed = true;
        }
    }
    let mut out = kept.join(";");
    if let (Some(new), false) = (value, placed) {
        if out.chars().any(|c| !c.is_whitespace()) && !out.ends_with(';') {
            out.push(';');
        }
        out.push_str(&format!("{key}={new};"));
    }
    out.chars().any(|c| !c.is_whitespace()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn get_table() {
        assert_eq!(list_get(None, "A"), None);
        assert_eq!(list_get(Some(""), "A"), None);
        assert_eq!(list_get(Some("A=1;B=2;"), "b"), Some("2".into()));
        assert_eq!(list_get(Some("A=1;B=2"), "B"), Some("2".into()));
        assert_eq!(list_get(Some(" A = 1 ; a=2;"), "A"), Some("1".into()));
        assert_eq!(list_get(Some("A=1;"), "C"), None);
    }

    #[test]
    fn set_table() {
        assert_eq!(list_set(None, "A", Some("1")), Some("A=1;".into()));
        assert_eq!(list_set(Some(""), "A", Some("1")), Some("A=1;".into()));
        assert_eq!(list_set(Some("X=1;"), "A", Some("1")), Some("X=1;A=1;".into()));
        assert_eq!(list_set(Some("X=1"), "A", Some("1")), Some("X=1;A=1;".into()));
        assert_eq!(list_set(Some("A=0;X=1;"), "a", Some("1")), Some("A=1;X=1;".into()));
        assert_eq!(list_set(Some("A=0;X=1;a=5;"), "A", Some("1")), Some("A=1;X=1;".into()));
        assert_eq!(list_set(Some("A=1;X=1;"), "A", None), Some("X=1;".into()));
        assert_eq!(list_set(Some("A=1;a=2;"), "A", None), None);
        assert_eq!(list_set(Some(""), "A", None), None);
        assert_eq!(list_set(None, "A", None), None);
        // Unrelated segments stay byte-for-byte.
        assert_eq!(list_set(Some("a=1;b=2;"), "b", Some("3")), Some("a=1;b=3;".into()));
        assert_eq!(list_set(Some("X;a=1;"), "a", Some("2")), Some("X;a=2;".into()));
        assert_eq!(list_set(Some(" a = 1 ;b=2;"), "b", Some("5")), Some(" a = 1 ;b=5;".into()));
        assert_eq!(list_set(Some("a=1;x=2;b=3;"), "x", None), Some("a=1;b=3;".into()));
        assert_eq!(list_set(Some("x=1;"), "x", None), None);
        assert_eq!(list_set(Some("a=1"), "k", Some("v")), Some("a=1;k=v;".into()));
        assert_eq!(list_set(Some("a=1;A=2;"), "a", Some("9")), Some("a=9;".into()));
        assert_eq!(list_set(Some("x=1;x=2;y=3;"), "x", Some("5")), Some("x=5;y=3;".into()));
    }
}
