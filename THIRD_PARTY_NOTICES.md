# Third-party notices

Open-source components and their licenses are listed in `THIRD_PARTY_LICENSES.md`. The sections below cover items that need more detail.

## MPL-2.0 components

The following components are used unmodified under the Mozilla Public License 2.0: cssparser, cssparser-macros, dtoa-short, option-ext and selectors (versions listed in `THIRD_PARTY_LICENSES.md`). Their source code is available from https://crates.io under each package's name and version.

## Microsoft Edge WebView2

The installer embeds Microsoft's Edge WebView2 bootstrapper (`embedBootstrapper`), which downloads the WebView2 runtime if it is missing. The bootstrapper and runtime are Microsoft's redistributable software, provided under Microsoft's own terms, and are not covered by this application's license.

## PawnIO AMDFamily17 module (bundled)

- File: `crates/updates/resources/pawnio/AMDFamily17.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read AMD SMN registers (read-only).
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`AMDFamily17.p`). The binary is the unmodified signed release asset.
- sha256: `dae74615761b78bdf064dfb3e136252ddcc6fc727d88f14738d0e5800d427a91` (identical to the copy shipped in ZenStates-Core `Resources/PawnIo`).
- To replace the module with your own build, substitute the file above and rebuild.

## PawnIO IntelMCHBAR module (bundled)

- File: `crates/updates/resources/pawnio/IntelMCHBAR.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read Intel memory-controller (MCHBAR) registers (read-only: `ioctl_read_dword`, `ioctl_read_qword`).
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`IntelMCHBAR.p`). The binary is the unmodified signed release asset.
- sha256: `3f82b832d99b4aac37d2a20fdb7c9baa2a3bc0488612c9019c9484eb0e8a6eae`
- To replace the module with your own build, substitute the file above and rebuild.

## PawnIO IntelMSR module (bundled)

- File: `crates/updates/resources/pawnio/IntelMSR.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read Intel thermal and RAPL energy MSRs (read-only: `ioctl_read_msr`; `ioctl_write_msr` is never called).
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`IntelMSR.p`). The binary is the unmodified signed release asset.
- sha256: `d6ed85d65ab17a22f813ef98207d6d537155ee2ded5976a21cb48413c9b92e5f`
- To replace the module with your own build, substitute the file above and rebuild.

## Intel memory-controller register layout

The Intel MCHBAR offsets and bit ranges used to decode DRAM timings and data rate (Skylake to Comet Lake, Rocket Lake, Alder/Raptor Lake, Meteor/Arrow Lake) are facts about Intel hardware, taken from reading the memtest86+ project (https://github.com/memtest86plus/memtest86plus, GPL-2.0; `system/imc/x86/intel_skl.c`, `intel_icl.c`, `intel_adl.c`, `intel_mtl.c`). Only register addresses and field positions are used; no code from that project is copied. Only Alder Lake (DDR4, primary timings) has been checked on real hardware so far; other generations are shown without an 'unverified' label and corrected if a mismatch is reported. When decoding fails, the application includes a raw register dump for diagnosis.

## DRAM controller register layout

The UMC register offsets and bit ranges used to decode DRAM timings are facts about AMD hardware, derived from reading the ZenStates-Core project (https://github.com/irusanov/ZenStates-Core) and the PawnIO client in LibreHardwareMonitor. No code from those projects is copied.

## PawnIO driver (installed by the installer, not bundled)

The Optimizer installer downloads the official signed PawnIO_setup.exe 2.2.0 from https://github.com/namazso/PawnIO.Setup/releases at install time, verifies its SHA-256 (1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032) and runs it silently. The PawnIO driver (https://pawnio.eu, https://github.com/namazso/PawnIO) is GPL-2.0-or-later with an exception. It is not redistributed in the Optimizer installer. Uninstalling Optimizer leaves PawnIO installed (other tools use it); remove it via Windows Settings > Apps or `winget uninstall namazso.PawnIO`.
