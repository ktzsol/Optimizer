//! Checks the account, PC name, password and locale before they go into an answer file. A value
//! Windows Setup rejects fails the install late and with a vague error, so anything doubtful is
//! refused here.

use core_types::{AnswerFileOptions, AppError, InstallEdition, PrivacyLevel};

use crate::locales;

/// Locale tags after checking, in the canonical spelling from the table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CheckedLocale {
    pub language: &'static str,
    pub region: &'static str,
    pub keyboard: &'static str,
}

/// Options after trimming and checking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Checked {
    pub account_name: String,
    /// `None` when blank. Not trimmed.
    pub password: Option<String>,
    pub computer_name: Option<String>,
    pub skip_network: bool,
    pub locale: Option<CheckedLocale>,
    pub edition: InstallEdition,
    pub accept_license: bool,
    pub privacy: PrivacyLevel,
    pub install_optimizer: bool,
}

/// Characters Windows does not allow in a local account name.
const ACCOUNT_FORBIDDEN: &[char] = &['"', '/', '\\', '[', ']', ':', ';', '|', '=', ',', '+', '*', '?', '<', '>', '@', '%'];

/// Built-in accounts, well-known identities and local groups, which share one namespace with
/// accounts.
const RESERVED_ACCOUNTS: &[&str] = &[
    "administrator",
    "guest",
    "defaultaccount",
    "defaultuser0",
    "wdagutilityaccount",
    "system",
    "local service",
    "network service",
    "none",
    "everyone",
    "administrators",
    "users",
    "guests",
    "power users",
];

/// DOS device names; an account named like one gets a broken profile folder.
fn is_device_name(lower: &str) -> bool {
    matches!(lower, "con" | "prn" | "aux" | "nul")
        || (lower.len() == 4
            && (lower.starts_with("com") || lower.starts_with("lpt"))
            && lower.as_bytes()[3].is_ascii_digit()
            && lower.as_bytes()[3] != b'0')
}

fn refused(message: &str) -> AppError {
    AppError::Refused(message.to_owned())
}

fn check_account(raw: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if name.is_empty() {
        return Err(refused("Enter a name for the account."));
    }
    if name.encode_utf16().count() > 20 {
        return Err(refused("The account name can be at most 20 characters."));
    }
    if let Some(bad) = name.chars().find(|c| c.is_control() || ACCOUNT_FORBIDDEN.contains(c)) {
        return Err(if bad.is_control() {
            refused("The account name contains a character that can't be typed.")
        } else {
            AppError::Refused(format!("The account name can't contain {bad}"))
        });
    }
    if name.ends_with('.') {
        return Err(refused("The account name can't end with a period."));
    }
    let lower = name.to_lowercase();
    if RESERVED_ACCOUNTS.contains(&lower.as_str()) || is_device_name(&lower) {
        return Err(AppError::Refused(format!("Windows reserves the name {name}. Pick another one.")));
    }
    Ok(name.to_owned())
}

fn check_computer(raw: &str) -> Result<Option<String>, AppError> {
    let name = raw.trim();
    if name.is_empty() {
        return Ok(None);
    }
    if name.len() > 15 {
        return Err(refused("The PC name can be at most 15 characters."));
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(refused("The PC name can only use the letters A to Z, digits and hyphens."));
    }
    if name.starts_with('-') || name.ends_with('-') {
        return Err(refused("The PC name can't start or end with a hyphen."));
    }
    if name.bytes().all(|b| b.is_ascii_digit()) {
        return Err(refused("The PC name can't be only digits."));
    }
    Ok(Some(name.to_owned()))
}

fn check_password(raw: Option<&str>) -> Result<Option<String>, AppError> {
    let Some(password) = raw.filter(|p| !p.is_empty()) else {
        return Ok(None);
    };
    if password.chars().count() > 127 {
        return Err(refused("The password can be at most 127 characters."));
    }
    if password.chars().any(char::is_control) {
        return Err(refused("The password contains a character that can't be typed."));
    }
    Ok(Some(password.to_owned()))
}

fn check_tag(tag: &str, what: &str) -> Result<&'static locales::Locale, AppError> {
    locales::find(tag).ok_or_else(|| AppError::Refused(format!("Pick a {what} from the list.")))
}

fn check_locale(options: &AnswerFileOptions) -> Result<Option<CheckedLocale>, AppError> {
    let Some(locale) = &options.locale else {
        return Ok(None);
    };
    let language = check_tag(&locale.language, "language")?;
    let region = check_tag(&locale.region, "region")?;
    let keyboard = check_tag(&locale.keyboard, "keyboard")?;
    if !language.display_language {
        return Err(AppError::Refused(format!(
            "{} can't be used as the Windows display language. Pick it as the region instead.",
            language.name
        )));
    }
    Ok(Some(CheckedLocale { language: language.tag, region: region.tag, keyboard: keyboard.tag }))
}

pub(crate) fn check(options: &AnswerFileOptions) -> Result<Checked, AppError> {
    let account_name = check_account(&options.account_name)?;
    let computer_name = check_computer(options.computer_name.as_deref().unwrap_or(""))?;
    if computer_name.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(&account_name)) {
        return Err(refused("The account name and the PC name must be different."));
    }
    let password = check_password(options.password.as_deref())?;
    let locale = check_locale(options)?;
    Ok(Checked {
        account_name,
        password,
        computer_name,
        skip_network: options.skip_network,
        locale,
        edition: options.edition,
        accept_license: options.accept_license,
        privacy: options.privacy,
        install_optimizer: options.install_optimizer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(account: &str, computer: Option<&str>) -> AnswerFileOptions {
        AnswerFileOptions {
            account_name: account.to_owned(),
            password: None,
            computer_name: computer.map(str::to_owned),
            skip_network: true,
            locale: None,
            edition: InstallEdition::Ask,
            accept_license: false,
            privacy: PrivacyLevel::Off,
            install_optimizer: false,
        }
    }

    fn with_locale(language: &str, region: &str, keyboard: &str) -> AnswerFileOptions {
        let mut o = options("sam", None);
        o.locale = Some(core_types::LocaleOptions { language: language.to_owned(), region: region.to_owned(), keyboard: keyboard.to_owned() });
        o
    }

    fn refusal(o: &AnswerFileOptions) -> String {
        match check(o) {
            Err(AppError::Refused(m)) => m,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    fn message(account: &str, computer: Option<&str>) -> String {
        match check(&options(account, computer)) {
            Err(AppError::Refused(m)) => m,
            other => panic!("expected a refusal for {account:?}/{computer:?}, got {other:?}"),
        }
    }

    #[test]
    fn names_are_trimmed() {
        let c = check(&options("  Sam Lee ", Some(" DESK-01 "))).unwrap();
        assert_eq!(c.account_name, "Sam Lee");
        assert_eq!(c.computer_name.as_deref(), Some("DESK-01"));
        assert!(c.skip_network);
    }

    #[test]
    fn blank_computer_name_means_windows_picks() {
        assert_eq!(check(&options("sam", None)).unwrap().computer_name, None);
        assert_eq!(check(&options("sam", Some("   "))).unwrap().computer_name, None);
    }

    #[test]
    fn account_name_rules() {
        assert!(message("", None).contains("Enter a name"));
        assert!(message("   ", None).contains("Enter a name"));
        assert!(message(&"a".repeat(21), None).contains("20"));
        assert!(check(&options(&"a".repeat(20), None)).is_ok());
        for bad in ["a/b", "a\\b", "a:b", "a<b", "a>b", "a\"b", "a@b.c", "a|b", "a*b", "a?b", "a=b", "a,b", "a+b", "a;b", "[a]", "a%b"] {
            assert!(message(bad, None).contains("can't contain"), "{bad}");
        }
        assert!(message("a\tb", None).contains("can't be typed"));
        assert!(message("sam.", None).contains("period"));
        assert!(check(&options("sam.lee", None)).is_ok());
        assert!(check(&options("Zoë Müller", None)).is_ok());
    }

    #[test]
    fn utf16_length_is_what_counts() {
        // Ten emoji are 20 UTF-16 units; eleven are 22.
        assert!(check(&options(&"😀".repeat(10), None)).is_ok());
        assert!(message(&"😀".repeat(11), None).contains("20"));
    }

    #[test]
    fn reserved_names_are_refused_in_any_case() {
        for bad in ["Administrator", "GUEST", "defaultuser0", "System", "Users", "CON", "nul", "Com1", "LPT9"] {
            assert!(message(bad, None).contains("reserves"), "{bad}");
        }
        for fine in ["com0", "com10", "admin", "console"] {
            assert!(check(&options(fine, None)).is_ok(), "{fine}");
        }
    }

    #[test]
    fn computer_name_rules() {
        assert!(message("sam", Some("ABCDEFGHIJKLMNOP")).contains("15"));
        assert!(check(&options("sam", Some("ABCDEFGHIJKLMNO"))).is_ok());
        assert!(message("sam", Some("my pc")).contains("letters"));
        assert!(message("sam", Some("pc_1")).contains("letters"));
        assert!(message("sam", Some("büro")).contains("letters"));
        assert!(message("sam", Some("-pc")).contains("hyphen"));
        assert!(message("sam", Some("pc-")).contains("hyphen"));
        assert!(message("sam", Some("12345")).contains("digits"));
        assert!(check(&options("sam", Some("pc-12345"))).is_ok());
    }

    #[test]
    fn account_and_computer_must_differ() {
        assert!(message("Desk", Some("DESK")).contains("different"));
    }

    #[test]
    fn password_rules() {
        let mut o = options("sam", None);
        assert_eq!(check(&o).unwrap().password, None);
        o.password = Some(String::new());
        assert_eq!(check(&o).unwrap().password, None);
        // Kept exactly as typed, spaces included.
        o.password = Some("  pw 1 ".to_owned());
        assert_eq!(check(&o).unwrap().password.as_deref(), Some("  pw 1 "));
        o.password = Some("é".repeat(127));
        assert!(check(&o).is_ok());
        o.password = Some("a".repeat(128));
        assert!(refusal(&o).contains("127"));
        o.password = Some("a\tb".to_owned());
        assert!(refusal(&o).contains("can't be typed"));
    }

    #[test]
    fn locale_rules() {
        assert_eq!(check(&options("sam", None)).unwrap().locale, None);
        let c = check(&with_locale("EN-us", "en-ca", "FR-ca")).unwrap().locale.unwrap();
        assert_eq!((c.language, c.region, c.keyboard), ("en-US", "en-CA", "fr-CA"));
        assert!(refusal(&with_locale("xx-XX", "en-US", "en-US")).contains("language"));
        assert!(refusal(&with_locale("en-US", "", "en-US")).contains("region"));
        assert!(refusal(&with_locale("en-US", "en-US", "nope")).contains("keyboard"));
        let m = refusal(&with_locale("en-CA", "en-CA", "en-CA"));
        assert!(m.contains("English (Canada) can't be used as the Windows display language"), "{m}");
        assert!(m.contains("region instead"));
    }

    #[test]
    fn edition_licence_and_privacy_pass_through() {
        let mut o = options("sam", None);
        o.edition = InstallEdition::Pro;
        o.accept_license = true;
        o.privacy = PrivacyLevel::Recommended;
        let c = check(&o).unwrap();
        assert_eq!((c.edition, c.accept_license, c.privacy), (InstallEdition::Pro, true, PrivacyLevel::Recommended));
        assert!(!c.install_optimizer);
        o.install_optimizer = true;
        assert!(check(&o).unwrap().install_optimizer);
    }
}
