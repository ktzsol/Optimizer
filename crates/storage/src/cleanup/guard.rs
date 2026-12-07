//! Decides which directories the cleanup executor may ever be pointed at.
//!
//! Pure string logic over a [`Guard`] built from trustworthy sources (token profile, HKLM
//! known folders, the system directory; never environment variables or per-user shell-folder
//! registry values). The catalog is the only source of roots; this is a second, independent
//! gate that fails closed.

use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Denied {
    /// Not an absolute `X:\...` path, or contains something that makes it ambiguous
    /// (`..`, wildcards, alternate data stream, trailing dot/space, UNC).
    Malformed(String),
    DriveRoot,
    UserData(String),
    Protected(String),
    /// Not inside any zone cleanup is allowed to touch.
    OutsideAllowedZones,
}

impl fmt::Display for Denied {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "unusable path ({why})"),
            Self::DriveRoot => write!(f, "a drive root"),
            Self::UserData(what) => write!(f, "holds your own files ({what})"),
            Self::Protected(what) => write!(f, "protected location ({what})"),
            Self::OutsideAllowedZones => write!(f, "outside the locations cleanup is allowed to touch"),
        }
    }
}

/// Lower-cased, backslash-separated, no trailing separator; `None` when the path is ambiguous.
pub fn normalize(path: &str) -> Result<String, Denied> {
    let path = path.strip_prefix(r"\\?\").unwrap_or(path);
    if path.starts_with(r"\\") || path.starts_with("//") {
        return Err(Denied::Malformed("network path".into()));
    }
    let unified = path.replace('/', "\\");
    let trimmed = unified.trim_end_matches('\\');
    let bytes = trimmed.as_bytes();
    if bytes.len() < 2 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' {
        return Err(Denied::Malformed("not an absolute drive path".into()));
    }
    if bytes.len() > 2 && bytes[2] != b'\\' {
        return Err(Denied::Malformed("drive-relative path".into()));
    }
    for component in trimmed[2..].split('\\').skip(1) {
        if component.is_empty() {
            return Err(Denied::Malformed("empty component".into()));
        }
        if component == "." || component == ".." {
            return Err(Denied::Malformed("dot component".into()));
        }
        if component.ends_with('.') || component.ends_with(' ') {
            return Err(Denied::Malformed("trailing dot or space".into()));
        }
        if component.chars().any(|c| c.is_control() || matches!(c, '*' | '?' | '<' | '>' | '|' | '"' | ':')) {
            return Err(Denied::Malformed("illegal character".into()));
        }
    }
    Ok(trimmed.to_lowercase())
}

fn is_same_or_under(path: &str, base: &str) -> bool {
    path == base || path.strip_prefix(base).is_some_and(|rest| rest.starts_with('\\'))
}

/// The locations known at run time. All paths must be absolute.
#[derive(Debug, Clone)]
pub struct Guard {
    profile: String,
    /// The user's own folders (Documents, Desktop, ..., OneDrive roots).
    user_data: Vec<String>,
    system_root: String,
    program_files: Vec<String>,
    program_data: String,
    /// Zones a root may live in: local app data, `ProgramData\Microsoft\Windows\WER`,
    /// `%SystemRoot%\Temp`, `%SystemRoot%\Minidump`.
    allowed: Vec<String>,
}

impl Guard {
    pub fn new(
        profile: &str,
        user_data: &[String],
        system_root: &str,
        program_files: &[String],
        program_data: &str,
        local_app_data: &str,
    ) -> Result<Self, Denied> {
        let norm = |s: &str| normalize(s);
        let system_root = norm(system_root)?;
        let program_data = norm(program_data)?;
        Ok(Self {
            profile: norm(profile)?,
            user_data: user_data.iter().map(|p| norm(p)).collect::<Result<_, _>>()?,
            program_files: program_files.iter().map(|p| norm(p)).collect::<Result<_, _>>()?,
            allowed: vec![
                norm(local_app_data)?,
                format!(r"{program_data}\microsoft\windows\wer"),
                format!(r"{system_root}\temp"),
                format!(r"{system_root}\minidump"),
                format!(r"{system_root}\softwaredistribution\download"),
            ],
            system_root,
            program_data,
        })
    }

    /// Whether `root` may be cleaned. Deny rules win over the allowed zones.
    pub fn check_root(&self, root: &str) -> Result<(), Denied> {
        let n = normalize(root)?;
        if n.len() == 2 {
            return Err(Denied::DriveRoot);
        }
        if n.split('\\').any(|c| c == "system volume information" || c == "$recycle.bin") {
            return Err(Denied::Protected("system volume data".into()));
        }

        // The profile itself and anything above it, and every user-data folder, its parents and
        // everything below it.
        if n == self.profile || self.profile.starts_with(&format!("{n}\\")) {
            return Err(Denied::UserData("your profile folder".into()));
        }
        for folder in &self.user_data {
            if is_same_or_under(&n, folder) || folder.starts_with(&format!("{n}\\")) {
                return Err(Denied::UserData(folder.clone()));
            }
        }
        for pf in &self.program_files {
            if is_same_or_under(&n, pf) {
                return Err(Denied::Protected("Program Files".into()));
            }
        }
        if n == self.system_root || self.system_root.starts_with(&format!("{n}\\")) {
            return Err(Denied::Protected("the Windows folder".into()));
        }
        if n == self.program_data {
            return Err(Denied::Protected("ProgramData".into()));
        }

        if self.allowed.iter().any(|zone| is_same_or_under(&n, zone)) {
            Ok(())
        } else {
            Err(Denied::OutsideAllowedZones)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guard() -> Guard {
        Guard::new(
            r"C:\Users\Me",
            &[
                r"C:\Users\Me\Documents".to_owned(),
                r"C:\Users\Me\Desktop".to_owned(),
                r"C:\Users\Me\Downloads".to_owned(),
                r"C:\Users\Me\OneDrive".to_owned(),
                r"D:\Pictures".to_owned(), // a redirected known folder
            ],
            r"C:\Windows",
            &[r"C:\Program Files".to_owned(), r"C:\Program Files (x86)".to_owned()],
            r"C:\ProgramData",
            r"C:\Users\Me\AppData\Local",
        )
        .unwrap()
    }

    fn ok(p: &str) {
        assert_eq!(guard().check_root(p), Ok(()), "{p}");
    }

    fn denied(p: &str) -> Denied {
        guard().check_root(p).expect_err(p)
    }

    #[test]
    fn allowed_roots() {
        ok(r"C:\Users\Me\AppData\Local\Temp");
        ok(r"c:\users\me\appdata\local\temp\");
        ok(r"\\?\C:\Users\Me\AppData\Local\Google\Chrome\User Data\Default\Cache");
        ok(r"C:\Users\Me\AppData\Local\D3DSCache");
        ok(r"C:\Windows\Temp");
        ok(r"C:\Windows\Minidump");
        ok(r"C:\Windows\SoftwareDistribution\Download");
        ok(r"c:\windows\softwaredistribution\download\");
        ok(r"C:\ProgramData\Microsoft\Windows\WER\ReportQueue");
        ok("C:/Users/Me/AppData/Local/CrashDumps");
    }

    #[test]
    fn drive_roots_and_system_zones_are_denied() {
        assert_eq!(denied(r"C:\"), Denied::DriveRoot);
        assert_eq!(denied("D:"), Denied::DriveRoot);
        assert!(matches!(denied(r"C:\Windows"), Denied::Protected(_)));
        assert!(matches!(denied(r"C:\Windows\System32"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\WinSxS"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Program Files\Foo\Cache"), Denied::Protected(_)));
        assert!(matches!(denied(r"C:\Program Files (x86)"), Denied::Protected(_)));
        assert!(matches!(denied(r"C:\ProgramData"), Denied::Protected(_)));
        assert!(matches!(denied(r"C:\ProgramData\Other"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\System Volume Information"), Denied::Protected(_)));
        assert!(matches!(denied(r"C:\Users\Me\AppData\Local\Temp\$Recycle.Bin"), Denied::Protected(_)));
    }

    #[test]
    fn only_the_update_download_folder_is_allowed_under_software_distribution() {
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution\DataStore"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution\DownloadX"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution\Download."), Denied::Malformed(_)));
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution\Download "), Denied::Malformed(_)));
        // 8.3 short names of the folder don't match the allowed zone.
        assert!(matches!(denied(r"C:\Windows\SOFTWA~1\Download"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\SoftwareDistribution\DOWNLO~1"), Denied::OutsideAllowedZones));
    }

    #[test]
    fn user_data_wins_over_the_allowed_zone() {
        // The profile itself and its parents are never roots (exact match, not just "inside").
        assert!(matches!(denied(r"C:\Users\Me"), Denied::UserData(_)));
        assert!(matches!(denied(r"C:\Users"), Denied::UserData(_)));
        assert!(matches!(denied(r"C:\Users\Me\Documents"), Denied::UserData(_)));
        assert!(matches!(denied(r"C:\Users\Me\Documents\Temp"), Denied::UserData(_)));
        assert!(matches!(denied(r"C:\Users\Me\OneDrive\Cache"), Denied::UserData(_)));
        assert!(matches!(denied(r"D:\Pictures"), Denied::UserData(_)));
        assert!(matches!(denied(r"D:\Pictures\Cache"), Denied::UserData(_)));
        // An ancestor of user data is denied too: redirect Documents into Temp and Temp is off limits.
        let redirected = Guard::new(
            r"C:\Users\Me",
            &[r"C:\Users\Me\AppData\Local\Temp\Docs".to_owned()],
            r"C:\Windows",
            &[],
            r"C:\ProgramData",
            r"C:\Users\Me\AppData\Local",
        )
        .unwrap();
        assert!(matches!(redirected.check_root(r"C:\Users\Me\AppData\Local\Temp"), Err(Denied::UserData(_))));
        assert!(redirected.check_root(r"C:\Users\Me\AppData\Local\D3DSCache").is_ok());
    }

    #[test]
    fn ambiguous_paths_are_rejected() {
        for p in [
            r"C:\Users\Me\AppData\Local\Temp\..\..",
            r"C:\Users\Me\AppData\Local\.\Temp",
            r"C:\Users\Me\AppData\Local\Temp.",
            r"C:\Users\Me\AppData\Local\Temp ",
            r"C:\Users\Me\AppData\Local\Te*mp",
            r"C:\Users\Me\AppData\Local\Temp:stream",
            r"\\server\share\Temp",
            r"\\?\UNC\server\share\Temp",
            r"Temp",
            r"C:Temp",
            r"C:\Users\\Me\AppData\Local",
            "",
        ] {
            assert!(matches!(guard().check_root(p), Err(Denied::Malformed(_))), "{p:?}");
        }
    }

    #[test]
    fn case_and_prefix_tricks_do_not_slip_through() {
        assert!(matches!(denied(r"C:\USERS\ME\DOCUMENTS"), Denied::UserData(_)));
        assert!(matches!(denied(r"c:\windows\SYSTEM32"), Denied::OutsideAllowedZones));
        // A sibling that merely shares a prefix with an allowed zone is not inside it.
        assert!(matches!(denied(r"C:\Users\Me\AppData\LocalLow\Temp"), Denied::OutsideAllowedZones));
        assert!(matches!(denied(r"C:\Windows\Temporary"), Denied::OutsideAllowedZones));
        // Non-ASCII names fold like any other.
        ok(r"C:\Users\Me\AppData\Local\İstanbul");
    }
}
