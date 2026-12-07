//! Fixed official-page links for GPU vendors and PC/motherboard makers. Model strings from the
//! inventory are percent-encoded and length-limited before they go into a template; the
//! result is always validated again when it is opened.

use core_types::{BoardInfo, DeviceDriver, SystemInfo};

/// Every host a vendor link may point to.
pub const LINK_HOSTS: &[&str] = &[
    "www.nvidia.com",
    "www.amd.com",
    "www.intel.com",
    "www.gigabyte.com",
    "www.asus.com",
    "www.msi.com",
    "www.asrock.com",
    "pcsupport.lenovo.com",
    "www.dell.com",
    "support.hp.com",
];

const MAX_MODEL_CHARS: usize = 80;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub label: String,
}

impl Link {
    fn new(url: impl Into<String>, label: &str) -> Self {
        Self { url: url.into(), label: label.to_owned() }
    }
}

/// True when `url` is a well-formed https address on the vendor-link allow-list.
pub fn is_allowed_link(url: &str) -> bool {
    net::https_host(url).is_ok_and(|h| LINK_HOSTS.contains(&h.to_ascii_lowercase().as_str()))
}

/// RFC 3986 unreserved characters are kept; every other byte becomes %XX.
pub fn percent_encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Trimmed and limited to 80 characters.
fn clean_model(s: &str) -> String {
    s.trim().chars().take(MAX_MODEL_CHARS).collect::<String>().trim().to_owned()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GpuVendor {
    Nvidia,
    Amd,
    Intel,
}

impl GpuVendor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Nvidia => "NVIDIA",
            Self::Amd => "AMD",
            Self::Intel => "Intel",
        }
    }
}

/// Real GPUs only: virtual monitors, Microsoft Basic Display and remote-desktop adapters give `None`.
pub fn gpu_vendor(vendor: Option<&str>, name: Option<&str>) -> Option<GpuVendor> {
    let v = vendor.unwrap_or("").to_lowercase();
    let n = name.unwrap_or("").to_lowercase();
    if v.contains("nvidia") || n.contains("nvidia") {
        Some(GpuVendor::Nvidia)
    } else if v.contains("advanced micro devices") || v.starts_with("amd") || v.contains("ati technologies") || n.starts_with("amd") || n.contains("radeon") {
        Some(GpuVendor::Amd)
    } else if v.contains("intel") || n.starts_with("intel") {
        Some(GpuVendor::Intel)
    } else {
        None
    }
}

/// Link for AMD and Intel GPUs (NVIDIA uses the lookup's own details page).
pub fn gpu_link(vendor: GpuVendor) -> Link {
    match vendor {
        GpuVendor::Nvidia => Link::new("https://www.nvidia.com/en-us/drivers/", "Driver details on nvidia.com"),
        GpuVendor::Amd => Link::new("https://www.amd.com/en/support/download/drivers.html", "AMD driver downloads"),
        GpuVendor::Intel => {
            Link::new("https://www.intel.com/content/www/us/en/support/detect.html", "Intel Driver & Support Assistant")
        }
    }
}

/// CPU vendors that publish chipset drivers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChipsetVendor {
    Amd,
    Intel,
}

impl ChipsetVendor {
    pub fn label(self) -> &'static str {
        match self {
            Self::Amd => "AMD",
            Self::Intel => "Intel",
        }
    }

    /// Words a driver's provider/manufacturer contains when this vendor made it.
    fn matches(self, text: &str) -> bool {
        let t = text.to_lowercase();
        match self {
            Self::Amd => t.contains("amd") || t.contains("advanced micro devices"),
            Self::Intel => t.contains("intel"),
        }
    }
}

/// Chooses the chipset vendor from `Win32_Processor.Manufacturer` ("AuthenticAMD", "GenuineIntel").
pub fn chipset_vendor(cpu_manufacturer: Option<&str>) -> Option<ChipsetVendor> {
    let m = cpu_manufacturer?.to_lowercase();
    if m.contains("amd") || m.contains("advanced micro devices") {
        Some(ChipsetVendor::Amd)
    } else if m.contains("intel") {
        Some(ChipsetVendor::Intel)
    } else {
        None
    }
}

/// Link-out only: neither vendor publishes a machine-readable latest-version source. Intel's
/// Chipset INF Utility page could not be verified, so Intel uses the Driver & Support Assistant.
pub fn chipset_link(vendor: ChipsetVendor) -> Link {
    match vendor {
        ChipsetVendor::Amd => Link::new("https://www.amd.com/en/support/download/drivers.html", "AMD chipset drivers"),
        ChipsetVendor::Intel => {
            Link::new("https://www.intel.com/content/www/us/en/support/detect.html", "Intel chipset drivers (Driver & Support Assistant)")
        }
    }
}

/// Device-name fragments that identify chipset-level SYSTEM devices; the first two are preferred.
const CHIPSET_PREFERRED: &[&str] = &["chipset", "smbus"];
const CHIPSET_OTHER: &[&str] = &["psp", "pci express root", "gpio", "i2c", "management engine"];

/// The SYSTEM-class driver that best represents the installed chipset package: made by the CPU
/// vendor, named like a chipset device, preferring "chipset"/"SMBus" names and then the newest date.
pub fn chipset_installed(vendor: ChipsetVendor, drivers: &[DeviceDriver]) -> Option<&DeviceDriver> {
    drivers
        .iter()
        .filter(|d| d.device_class.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("SYSTEM")))
        .filter(|d| {
            vendor.matches(d.provider.as_deref().unwrap_or("")) || vendor.matches(d.manufacturer.as_deref().unwrap_or(""))
        })
        .filter_map(|d| {
            let name = d.device_name.as_deref()?.to_lowercase();
            let rank = if CHIPSET_PREFERRED.iter().any(|k| name.contains(k)) {
                2
            } else if CHIPSET_OTHER.iter().any(|k| name.contains(k)) {
                1
            } else {
                return None;
            };
            Some((rank, d.driver_date.as_deref().unwrap_or(""), d))
        })
        .max_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)))
        .map(|(_, _, d)| d)
}

/// Who made the machine/board and what to search for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirmwareTarget {
    /// As reported by the firmware.
    pub maker: String,
    /// "<maker short> <model> (BIOS)".
    pub device: String,
    pub link: Option<Link>,
}

fn is_placeholder(s: &str) -> bool {
    let l = s.trim().to_lowercase();
    l.is_empty()
        || ["to be filled", "o.e.m", "default string", "system manufacturer", "system product name", "unknown", "not specified", "n/a"]
            .iter()
            .any(|p| l.contains(p))
}

fn usable(s: &Option<String>) -> Option<&str> {
    s.as_deref().filter(|v| !is_placeholder(v)).map(str::trim)
}

fn short_name(maker: &str) -> String {
    let l = maker.to_lowercase();
    let words: Vec<String> = l.split(|c: char| !c.is_ascii_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_owned).collect();
    let has = |w: &str| words.iter().any(|x| x == w);
    if l.contains("gigabyte") {
        "Gigabyte".to_owned()
    } else if l.contains("asus") {
        "ASUS".to_owned()
    } else if l.contains("micro-star") || has("msi") {
        "MSI".to_owned()
    } else if l.contains("asrock") {
        "ASRock".to_owned()
    } else if l.contains("lenovo") {
        "Lenovo".to_owned()
    } else if l.contains("dell") {
        "Dell".to_owned()
    } else if has("hp") || l.contains("hewlett") {
        "HP".to_owned()
    } else {
        maker.split([',', ' ']).find(|w| !w.is_empty()).unwrap_or(maker).to_owned()
    }
}

fn firmware_link(short: &str, product: &str) -> Option<Link> {
    let p = percent_encode_component(&clean_model(product));
    Some(match short {
        "Gigabyte" => Link::new(format!("https://www.gigabyte.com/Search?kw={p}"), "Gigabyte support search"),
        "ASUS" => Link::new(format!("https://www.asus.com/support/search-result/?searchKey={p}"), "ASUS support search"),
        "MSI" => Link::new(format!("https://www.msi.com/search/{p}"), "MSI search"),
        "ASRock" => Link::new("https://www.asrock.com/support/index.asp?cat=BIOS", "ASRock BIOS downloads"),
        "Lenovo" => Link::new("https://pcsupport.lenovo.com/", "Lenovo PC support"),
        "Dell" => Link::new("https://www.dell.com/support/home/", "Dell support"),
        "HP" => Link::new("https://support.hp.com/drivers", "HP drivers & support"),
        _ => return None,
    })
}

/// The one firmware hint target: the PC maker for branded machines, the board maker for DIY
/// builds (where the system strings are generic placeholders). `None` if nothing is known.
pub fn firmware_target(system: &SystemInfo, board: &BoardInfo) -> Option<FirmwareTarget> {
    let maker = usable(&system.manufacturer).or_else(|| usable(&board.manufacturer))?;
    let model = usable(&system.model).or_else(|| usable(&board.product));
    let short = short_name(maker);
    let product = clean_model(model.unwrap_or(""));
    let device = if product.is_empty() { format!("{short} (BIOS)") } else { format!("{short} {product} (BIOS)") };
    let link = firmware_link(&short, &product);
    Some(FirmwareTarget { maker: maker.to_owned(), device, link })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sys(m: &str, model: &str) -> SystemInfo {
        SystemInfo { manufacturer: Some(m.to_owned()), model: Some(model.to_owned()) }
    }
    fn board(m: &str, p: &str) -> BoardInfo {
        BoardInfo { manufacturer: Some(m.to_owned()), product: Some(p.to_owned()), version: None }
    }

    fn assert_valid(link: &Link) {
        assert!(net::https_host(&link.url).is_ok(), "bad url {}", link.url);
        assert!(is_allowed_link(&link.url), "host not allowed: {}", link.url);
    }

    #[test]
    fn encoding() {
        assert_eq!(percent_encode_component("a b&c=d#e"), "a%20b%26c%3Dd%23e");
        assert_eq!(percent_encode_component("AZaz09-._~"), "AZaz09-._~");
        assert_eq!(percent_encode_component("é"), "%C3%A9");
        assert_eq!(percent_encode_component("\"..\\"), "%22..%5C");
    }

    #[test]
    fn every_template_validates_even_with_hostile_models() {
        let hostile = ["a b&c=d#e", "\"quoted\"", "..\\..\\x", "ünïcödé 日本", &"x".repeat(500), "", "https://evil.example/", "a/../b?c"];
        for maker in ["Gigabyte Technology", "ASUSTeK COMPUTER INC.", "Micro-Star International", "ASRock", "LENOVO", "Dell Inc.", "HP", "Hewlett-Packard"] {
            for h in hostile {
                let t = firmware_target(&sys(maker, h), &board(maker, h)).unwrap();
                let link = t.link.unwrap_or_else(|| panic!("no link for {maker}"));
                assert_valid(&link);
                assert!(link.url.len() < 400, "{}", link.url);
            }
        }
        for v in [GpuVendor::Nvidia, GpuVendor::Amd, GpuVendor::Intel] {
            assert_valid(&gpu_link(v));
        }
    }

    #[test]
    fn long_models_are_truncated() {
        let t = firmware_target(&sys("Gigabyte", &"x".repeat(500)), &board("Gigabyte", "b")).unwrap();
        let kw = t.link.unwrap().url.split("kw=").nth(1).unwrap().to_owned();
        assert_eq!(kw.len(), 80);
    }

    #[test]
    fn firmware_targets() {
        let t = firmware_target(
            &sys("System manufacturer", "System Product Name"),
            &board("Gigabyte Technology Co., Ltd.", "EXAMPLE BOARD X1"),
        )
        .unwrap();
        assert_eq!(t.device, "Gigabyte EXAMPLE BOARD X1 (BIOS)");
        assert_eq!(t.link.unwrap().url, "https://www.gigabyte.com/Search?kw=EXAMPLE%20BOARD%20X1");

        let t = firmware_target(&sys("Dell Inc.", "XPS 8960"), &board("Dell Inc.", "0XYZ")).unwrap();
        assert_eq!(t.device, "Dell XPS 8960 (BIOS)");
        assert_eq!(t.link.unwrap().url, "https://www.dell.com/support/home/");

        let t = firmware_target(&sys("Acme Corp", "Box 1"), &board("Acme", "b")).unwrap();
        assert_eq!(t.device, "Acme Box 1 (BIOS)");
        assert!(t.link.is_none());

        let none = SystemInfo { manufacturer: None, model: None };
        let nob = BoardInfo { manufacturer: None, product: None, version: None };
        assert!(firmware_target(&none, &nob).is_none());
        assert_eq!(short_name("HP Inc."), "HP");
        assert_eq!(short_name("Hewlett-Packard"), "HP");
        assert_eq!(short_name("Micro-Star International Co., Ltd."), "MSI");
        assert_eq!(short_name("ASUSTeK COMPUTER INC."), "ASUS");
    }

    #[test]
    fn gpu_vendor_table() {
        let t = |v: Option<&str>, n: Option<&str>| gpu_vendor(v, n);
        assert_eq!(t(Some("NVIDIA"), Some("NVIDIA GeForce RTX 5080")), Some(GpuVendor::Nvidia));
        assert_eq!(t(None, Some("NVIDIA GeForce RTX 5080")), Some(GpuVendor::Nvidia));
        assert_eq!(t(Some("Advanced Micro Devices, Inc."), Some("AMD Radeon(TM) Graphics")), Some(GpuVendor::Amd));
        assert_eq!(t(None, Some("Radeon RX 7800 XT")), Some(GpuVendor::Amd));
        assert_eq!(t(Some("Intel Corporation"), Some("Intel(R) UHD Graphics")), Some(GpuVendor::Intel));
        assert_eq!(t(Some("Meta"), Some("Meta Virtual Monitor")), None);
        assert_eq!(t(Some("Microsoft"), Some("Microsoft Basic Display Adapter")), None);
        assert_eq!(t(Some("Microsoft"), Some("Microsoft Remote Display Adapter")), None);
        assert_eq!(t(None, None), None);
    }

    fn drv(name: &str, provider: &str, date: Option<&str>, class: &str) -> DeviceDriver {
        DeviceDriver {
            device_name: Some(name.to_owned()),
            device_class: Some(class.to_owned()),
            driver_version: Some("1.0".to_owned()),
            driver_date: date.map(str::to_owned),
            provider: Some(provider.to_owned()),
            manufacturer: Some(provider.to_owned()),
            is_signed: Some(true),
            score: 0,
            risk: core_types::Risk::Low,
            reasons: vec![],
            problem_code: None,
        }
    }

    #[test]
    fn chipset_vendor_choice_and_links() {
        assert_eq!(chipset_vendor(Some("AuthenticAMD")), Some(ChipsetVendor::Amd));
        assert_eq!(chipset_vendor(Some("GenuineIntel")), Some(ChipsetVendor::Intel));
        assert_eq!(chipset_vendor(Some("Qualcomm")), None);
        assert_eq!(chipset_vendor(None), None);
        assert_valid(&chipset_link(ChipsetVendor::Amd));
        assert_valid(&chipset_link(ChipsetVendor::Intel));
    }

    #[test]
    fn chipset_matcher_prefers_chipset_names_then_newest() {
        let drivers = vec![
            drv("AMD GPIO Controller", "Advanced Micro Devices, Inc", Some("2025-06-01"), "SYSTEM"),
            drv("AMD SMBus", "Advanced Micro Devices, Inc", Some("2023-01-01"), "SYSTEM"),
            drv("AMD SMBus", "Advanced Micro Devices, Inc", Some("2024-01-01"), "SYSTEM"),
            drv("Intel(R) Management Engine Interface", "Intel", Some("2026-01-01"), "SYSTEM"),
            drv("AMD Radeon", "Advanced Micro Devices, Inc", Some("2026-01-01"), "DISPLAY"),
            drv("Standard SMBus", "Microsoft", Some("2026-02-01"), "SYSTEM"),
        ];
        let amd = chipset_installed(ChipsetVendor::Amd, &drivers).unwrap();
        assert_eq!((amd.device_name.as_deref(), amd.driver_date.as_deref()), (Some("AMD SMBus"), Some("2024-01-01")));
        let intel = chipset_installed(ChipsetVendor::Intel, &drivers).unwrap();
        assert_eq!(intel.device_name.as_deref(), Some("Intel(R) Management Engine Interface"));
        assert!(chipset_installed(ChipsetVendor::Amd, &[]).is_none());
        let only_gpu = vec![drv("AMD Radeon", "Advanced Micro Devices, Inc", None, "DISPLAY")];
        assert!(chipset_installed(ChipsetVendor::Amd, &only_gpu).is_none());
    }

    #[test]
    fn disallowed_links_are_rejected() {
        assert!(!is_allowed_link("https://evil.example/"));
        assert!(!is_allowed_link("http://www.amd.com/"));
        assert!(!is_allowed_link("https://www.amd.com.evil.example/"));
        assert!(!is_allowed_link("https://www.amd.com@evil.example/"));
    }
}
