//! Third-party tools the Setup page links to. Only table entries can be opened.

use core_types::SetupToolGroup;

pub(crate) struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub purpose: &'static str,
    pub url: &'static str,
    pub host: &'static str,
    pub group: SetupToolGroup,
}

pub(crate) const TOOLS: &[Tool] = &[
    Tool {
        id: "mas",
        name: "Microsoft Activation Scripts (MAS)",
        purpose: "Open-source script that activates Windows and Office.",
        url: "https://massgrave.dev/",
        host: "massgrave.dev",
        group: SetupToolGroup::Activation,
    },
    Tool {
        id: "windows_download",
        name: "Windows 11 download",
        purpose: "Microsoft's Media Creation Tool makes a Windows 11 install USB.",
        url: "https://www.microsoft.com/software-download/windows11",
        host: "www.microsoft.com",
        group: SetupToolGroup::InstallMedia,
    },
    Tool {
        id: "rufus",
        name: "Rufus",
        purpose: "Makes an install USB from a Windows ISO file.",
        url: "https://rufus.ie/",
        host: "rufus.ie",
        group: SetupToolGroup::InstallMedia,
    },
];
