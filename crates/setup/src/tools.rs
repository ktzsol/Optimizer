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
        id: "geek_uninstaller",
        name: "Geek Uninstaller",
        purpose: "Removes preinstalled and unwanted programs, including leftovers.",
        url: "https://geekuninstaller.com/download",
        host: "geekuninstaller.com",
        group: SetupToolGroup::Apps,
    },
    Tool {
        id: "nvcleanstall",
        name: "NVCleanstall",
        purpose: "Installs an NVIDIA driver with only the components you pick.",
        url: "https://www.techpowerup.com/download/techpowerup-nvcleanstall/",
        host: "www.techpowerup.com",
        group: SetupToolGroup::Apps,
    },
    Tool {
        id: "process_lasso",
        name: "Process Lasso",
        purpose: "Sets process priority, CPU affinity and power plan rules automatically.",
        url: "https://bitsum.com/processlasso/",
        host: "bitsum.com",
        group: SetupToolGroup::Apps,
    },
    Tool {
        id: "fancontrol",
        name: "FanControl",
        purpose: "Custom fan curves for case, CPU and GPU fans.",
        url: "https://getfancontrol.com/",
        host: "getfancontrol.com",
        group: SetupToolGroup::Apps,
    },
    Tool {
        id: "ninite",
        name: "Ninite",
        purpose: "Pick your apps and get one installer that installs them all.",
        url: "https://ninite.com/",
        host: "ninite.com",
        group: SetupToolGroup::Apps,
    },
    Tool {
        id: "amd_chipset",
        name: "AMD chipset drivers",
        purpose: "For AMD Ryzen boards: pick Chipsets, then your socket and chipset.",
        url: "https://www.amd.com/en/support/download/drivers.html",
        host: "www.amd.com",
        group: SetupToolGroup::Chipset,
    },
    Tool {
        id: "intel_chipset",
        name: "Intel chipset drivers",
        purpose: "Intel Chipset Device Software (INF utility) for Intel boards.",
        url: "https://www.intel.com/content/www/us/en/download/19347/chipset-inf-utility.html",
        host: "www.intel.com",
        group: SetupToolGroup::Chipset,
    },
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
