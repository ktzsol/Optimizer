//! CPU family/model -> codename and microarchitecture (display family/model values).

type Hit = (Option<&'static str>, Option<&'static str>);

pub(crate) fn lookup(vendor: &str, family: u32, model: u32) -> Hit {
    match vendor {
        "AMD" => amd(family, model),
        "Intel" => intel(family, model),
        _ => (None, None),
    }
}

fn amd(family: u32, model: u32) -> Hit {
    let exact: Option<(&'static str, &'static str)> = match (family, model) {
        (0x17, 0x01) => Some(("Summit Ridge", "Zen")),
        (0x17, 0x08) => Some(("Pinnacle Ridge", "Zen+")),
        (0x17, 0x11) => Some(("Raven Ridge", "Zen")),
        (0x17, 0x18) => Some(("Picasso", "Zen+")),
        (0x17, 0x20) => Some(("Dali", "Zen")),
        (0x17, 0x31) => Some(("Castle Peak", "Zen 2")),
        (0x17, 0x60) => Some(("Renoir", "Zen 2")),
        (0x17, 0x68) => Some(("Lucienne", "Zen 2")),
        (0x17, 0x71) => Some(("Matisse", "Zen 2")),
        (0x17, 0x90) => Some(("Van Gogh", "Zen 2")),
        (0x17, 0xA0) => Some(("Mendocino", "Zen 2")),
        (0x19, 0x01) => Some(("Milan", "Zen 3")),
        (0x19, 0x08) => Some(("Chagall", "Zen 3")),
        (0x19, 0x21) => Some(("Vermeer", "Zen 3")),
        (0x19, 0x44) => Some(("Rembrandt", "Zen 3+")),
        (0x19, 0x50) => Some(("Cezanne", "Zen 3")),
        (0x19, 0x61) => Some(("Raphael", "Zen 4")),
        (0x19, 0x74 | 0x75) => Some(("Phoenix", "Zen 4")),
        (0x19, 0x78) => Some(("Phoenix 2", "Zen 4")),
        (0x19, 0x11) => Some(("Genoa", "Zen 4")),
        (0x1A, 0x44) => Some(("Granite Ridge", "Zen 5")),
        (0x1A, 0x24) => Some(("Strix Point", "Zen 5")),
        _ => None,
    };
    if let Some((code, arch)) = exact {
        return (Some(code), Some(arch));
    }
    let arch = match family {
        0x17 if model < 0x30 => "Zen/Zen+",
        0x17 => "Zen 2",
        0x19 if matches!(model, 0x10..=0x1F | 0x60..=0x7F | 0xA0..=0xAF) => "Zen 4",
        0x19 => "Zen 3",
        0x1A => "Zen 5",
        _ => return (None, None),
    };
    (None, Some(arch))
}

fn intel(family: u32, model: u32) -> Hit {
    if family != 6 {
        return (None, None);
    }
    let code = match model {
        0x2A => "Sandy Bridge",
        0x3A => "Ivy Bridge",
        0x3C | 0x45 | 0x46 => "Haswell",
        0x3D | 0x47 => "Broadwell",
        0x4E | 0x5E => "Skylake",
        0x55 => "Skylake-X/Cascade Lake",
        0x8E => "Kaby Lake/Coffee Lake (mobile)",
        0x9E => "Kaby Lake/Coffee Lake",
        0xA5 | 0xA6 => "Comet Lake",
        0xA7 => "Rocket Lake",
        0x7E => "Ice Lake",
        0x8C | 0x8D => "Tiger Lake",
        0x97 | 0x9A => "Alder Lake",
        0xB7 | 0xBA | 0xBF => "Raptor Lake",
        0xAA | 0xAC => "Meteor Lake",
        0xBD => "Lunar Lake",
        0xC5 | 0xC6 => "Arrow Lake",
        _ => return (None, None),
    };
    (Some(code), None)
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn exact_hits() {
        assert_eq!(lookup("AMD", 0x19, 0x61), (Some("Raphael"), Some("Zen 4")));
        assert_eq!(lookup("AMD", 0x1A, 0x44), (Some("Granite Ridge"), Some("Zen 5")));
        assert_eq!(lookup("Intel", 6, 0xB7), (Some("Raptor Lake"), None));
    }

    #[test]
    fn amd_fallback() {
        assert_eq!(lookup("AMD", 0x17, 0x10), (None, Some("Zen/Zen+")));
        assert_eq!(lookup("AMD", 0x17, 0x40), (None, Some("Zen 2")));
        assert_eq!(lookup("AMD", 0x19, 0x70), (None, Some("Zen 4")));
        assert_eq!(lookup("AMD", 0x19, 0x30), (None, Some("Zen 3")));
        assert_eq!(lookup("AMD", 0x1A, 0x99), (None, Some("Zen 5")));
    }

    #[test]
    fn unknown() {
        assert_eq!(lookup("AMD", 0x15, 0x01), (None, None));
        assert_eq!(lookup("Intel", 6, 0xFF), (None, None));
        assert_eq!(lookup("Intel", 15, 0x02), (None, None));
        assert_eq!(lookup("VIA", 6, 0x0F), (None, None));
    }
}
