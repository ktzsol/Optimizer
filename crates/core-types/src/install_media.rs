//! DTOs for preparing Windows install media: an answer file on an install USB.

use serde::{Deserialize, Serialize};
use specta::Type;

/// Which Windows edition Setup installs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InstallEdition {
    /// Setup shows its own product key and edition screens.
    Ask,
    Home,
    Pro,
}

/// How the privacy questions at the end of Setup are answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum PrivacyLevel {
    /// Everything off (`ProtectYourPC` 3).
    Off,
    /// Microsoft's recommended settings (`ProtectYourPC` 1).
    Recommended,
}

/// Language, region format and keyboard, each a tag from `list_answer_file_locales`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LocaleOptions {
    pub language: String,
    pub region: String,
    pub keyboard: String,
}

/// What the generated answer file should set up. Everything else in Windows Setup stays interactive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AnswerFileOptions {
    /// Name of the local administrator account created instead of a Microsoft account sign-in.
    pub account_name: String,
    /// `None` or empty = no password.
    pub password: Option<String>,
    /// PC name; `None` or blank lets Windows pick one.
    pub computer_name: Option<String>,
    /// Hide the "connect to a network" screen during setup.
    pub skip_network: bool,
    /// `None` = Setup asks for language, region and keyboard itself.
    pub locale: Option<LocaleOptions>,
    pub edition: InstallEdition,
    /// Accept the Microsoft licence terms in the first part of Setup.
    pub accept_license: bool,
    pub privacy: PrivacyLevel,
    /// Run the Optimizer installer from the USB at the first sign-in.
    pub install_optimizer: bool,
}

/// One choice for the language / region / keyboard lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct LocaleChoice {
    pub tag: String,
    pub name: String,
    /// Usable as the Windows display language.
    pub display_language: bool,
}

/// Whether a drive already has an `autounattend.xml` in its root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum AnswerFileState {
    None,
    /// Written by this app; safe to overwrite or remove.
    Ours,
    /// Made by something else; only replaced when the user says so, after a backup copy.
    Other,
}

/// A drive that holds Windows install files and can take an answer file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InstallDrive {
    /// Drive designator such as `E:`. The only thing the UI may pass to write or remove.
    pub id: String,
    pub label: String,
    pub fs: String,
    pub removable: bool,
    pub free: u64,
    pub answer_file: AnswerFileState,
    /// The media creator added its own answer file (`sources\$OEM$\$$\Panther\unattend.xml`),
    /// whose settings can mix with ours.
    pub creator_answer_file: bool,
    /// Display languages the install files contain (from `sources\lang.ini`); empty if unknown.
    pub languages: Vec<String>,
    /// The USB already carries an installer this app put there.
    pub installer: bool,
}

/// Result of writing the answer files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct AnswerFileWritten {
    /// Every file written, `autounattend.xml` first.
    pub paths: Vec<String>,
    /// Where foreign answer files that were there before were copied (empty if none).
    pub backup_paths: Vec<String>,
    /// Where the installer was copied, if one was.
    pub installer_path: Option<String>,
}

/// The installer this copy of the app was installed from, kept next to the exe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct OwnInstaller {
    pub version: String,
    pub size: u64,
}
