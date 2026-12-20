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

## PawnIO RyzenSMU module (bundled)

- File: `crates/updates/resources/pawnio/RyzenSMU.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read the AMD Ryzen power-management (telemetry) table: power limits, rail voltages, clocks and per-core temperature, voltage and frequency.
- Calls made (read-only): `ioctl_get_code_name`, `ioctl_resolve_pm_table`, `ioctl_update_pm_table` (the driver's own request to copy the table to memory) and `ioctl_read_pm_table`. `ioctl_send_smu_command`, `ioctl_read_smu_register`, `ioctl_write_smu_register` and every other write are never called.
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`RyzenSMU.p`). The binary is the unmodified signed release asset (50764 bytes).
- sha256: `301d9ca397108e09f31bfbd5ac4c9bb4f352a5de68532c32db3ba7ddcde93450`
- To replace the module with your own build, substitute the file above and rebuild.

## PawnIO SmbusPIIX4 module (bundled)

- File: `crates/updates/resources/pawnio/SmbusPIIX4.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read the temperature sensor of DDR5 memory modules over the AMD chipset's SMBus (read-only).
- Calls made (read-only): `ioctl_identity`, `ioctl_piix4_port_sel` with the argument -1 only (it reports the current port and changes nothing) and `ioctl_smbus_xfer` as a byte read (direction read, BYTE_DATA protocol) at the memory-module addresses 0x50 to 0x57 only. `ioctl_clock_freq`, any port change and any SMBus write or QUICK transfer are never called.
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`SmbusPIIX4.p`). The binary is the unmodified signed release asset (42404 bytes).
- sha256: `91f9b4b1c39e3d399ce48477a89d8f6bd3e58a2241064a4daec3a1513dff56e5`
- To replace the module with your own build, substitute the file above and rebuild.

## PawnIO SmbusI801 module (bundled)

- File: `crates/updates/resources/pawnio/SmbusI801.bin`, embedded in the application and loaded into the user-installed PawnIO driver to read the temperature sensor of DDR5 memory modules over the Intel chipset's SMBus (read-only).
- Calls made (read-only): `ioctl_identity` and `ioctl_smbus_xfer` as a byte read (direction read, BYTE_DATA protocol) at the memory-module addresses 0x50 to 0x57 only. `ioctl_clock_freq` and any SMBus write or QUICK transfer are never called.
- License: GNU Lesser General Public License v2.1 or later (SPDX `LGPL-2.1-or-later`); the license text is in `crates/updates/resources/pawnio/COPYING`.
- Source: https://github.com/namazso/PawnIO.Modules, release tag `0.2.11` (`SmbusI801.p`). The binary is the unmodified signed release asset (55540 bytes).
- sha256: `a0f7d066e7efda28c0e754c1f52dbd8dc280d388ba8575b514a80cb67490530c`
- To replace the module with your own build, substitute the file above and rebuild.

## Intel memory-controller register layout

The Intel MCHBAR offsets and bit ranges used to decode DRAM timings and data rate (Skylake to Comet Lake, Rocket Lake, Alder/Raptor Lake, Meteor/Arrow Lake) are facts about Intel hardware, taken from reading the memtest86+ project (https://github.com/memtest86plus/memtest86plus, GPL-2.0; `system/imc/x86/intel_skl.c`, `intel_icl.c`, `intel_adl.c`, `intel_mtl.c`). Only register addresses and field positions are used; no code from that project is copied. Only Alder Lake (DDR4, primary timings) has been checked on real hardware so far; other generations are shown without an 'unverified' label and corrected if a mismatch is reported. When decoding fails, the application includes a raw register dump for diagnosis.

## DRAM controller register layout

The UMC register offsets and bit ranges used to decode DRAM timings are facts about AMD hardware, derived from reading the ZenStates-Core project (https://github.com/irusanov/ZenStates-Core) and the PawnIO client in LibreHardwareMonitor. No code from those projects is copied.

## AMD SMU power-management table, per-CCD temperature and SPD5118 register layout

The AMD power-management table float positions (power, current and temperature limits and readings, rail voltages, fabric, memory and unified clocks, per-core voltage, temperature and frequency slots, and how cores map to those slots), the per-core-complex temperature register addresses and the SPD5118 temperature sensor registers (device-type, capability, page, temperature and disable registers) are facts about the hardware. They were taken from reading LibreHardwareMonitor (https://github.com/LibreHardwareMonitor/LibreHardwareMonitor, MPL-2.0; `Amd17Cpu.cs`, `RyzenSMU.cs`), ZenStates-Core (https://github.com/irusanov/ZenStates-Core) and the Linux kernel's `k10temp.c` and `spd5118.c` (GPL-2.0). Only addresses, offsets, field positions and units are used; no code from those projects is copied. The power-management table decoding is checked against one processor generation (AMD Ryzen 9 9950X3D, table version 0x00620205); other table versions are not decoded.

## PawnIO driver (installed by the installer, not bundled)

The Optimizer installer downloads the official signed PawnIO_setup.exe 2.2.0 from https://github.com/namazso/PawnIO.Setup/releases at install time, verifies its SHA-256 (1f519a22e47187f70a1379a48ca604981c4fcf694f4e65b734aaa74a9fba3032) and runs it silently. The PawnIO driver (https://pawnio.eu, https://github.com/namazso/PawnIO) is GPL-2.0-or-later with an exception. It is not redistributed in the Optimizer installer. Uninstalling Optimizer leaves PawnIO installed (other tools use it); remove it via Windows Settings > Apps or `winget uninstall namazso.PawnIO`.

## GPU vendor libraries (loaded from the installed driver, not bundled)

To show GPU temperature, power, fan speed and voltage, Optimizer loads these libraries from the Windows System32 folder at runtime, and only when a GPU of that vendor is present. They belong to the user's own graphics driver; Optimizer ships none of them and no vendor header or SDK file is part of its source. Optimizer only reads values; it never writes GPU settings. The function and structure declarations Optimizer uses to call them are its own, written as follows:

- NVIDIA NVML (`nvml.dll`, installed with the NVIDIA display driver): declarations written from NVIDIA's public NVML API documentation and header (`nvml.h`).
- AMD Display Library, ADL (`atiadlxx.dll`, installed with the AMD display driver): declarations written from the public AMD display-library headers (https://github.com/GPUOpen-LibrariesAndSDKs/display-library), which AMD publishes under the MIT licence: Copyright (c) 2016 - 2022 Advanced Micro Devices, Inc. No AMD file is distributed with Optimizer.
- Intel Graphics Control Library, IGCL (`ControlLib.dll`, installed with the Intel graphics driver): declarations written from Intel's public header and samples (https://github.com/intel/drivers.gpu.control-library), which Intel publishes under the Intel Software License Agreement (use and redistribution on Intel platforms, with the licence notice kept; no reverse engineering of the binary). Optimizer reproduces none of that software; it only calls the library the Intel driver installed.
