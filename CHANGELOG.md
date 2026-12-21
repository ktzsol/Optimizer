# Changelog

All notable changes to Optimizer are documented here. The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).

## [Unreleased]

## [0.9.0] - 2026-12-20

### Added

- Services page (System → Services): list every Windows service, search, sort and filter it, and start, stop, restart or change its startup type from the right-click menu. Services Windows needs can't be changed, a startup type that an applied tweak manages can't either, and the page says why.
- Overview hardware tabs: one tab each for the processor, graphics card, memory, every drive, every connected network adapter and the motherboard, with current figures, 60-second charts and the full specifications. "Copy as text" is still there.
- Hardware sensors, read-only: per-core clock, temperature, power and voltage, processor power limits, graphics card temperature, power, fan and voltage, memory module temperatures and slots, and the full health data of each drive (NVMe health log or SMART attributes). Figures that change while the PC runs update live while their tab is open. A value your hardware doesn't report is left out or shown as not reported, never as 0.
- Local MCP server for AI agents, off by default (Settings → AI agents (MCP)): an agent you run on this PC can read what Optimizer shows and, only if you turn on a second switch, make the same changes the app makes. It listens on this PC only (`127.0.0.1`), only while Optimizer is open, and needs a token. The latest changes agents made are listed in Settings. Security settings and the refresh rate can only be changed in the app. See the README for how to connect an agent.
- Tweaks: three new tweaks in the Advanced preset only: Disable the BitLocker service (`BDESVC`), Set the Print Spooler to manual start, and Turn off automatic setup of network devices. A fourth, Disable the location service (`lfsvc`), is in no preset. Each says what stops working, and undoing a tweak that returns a service to an automatic start also starts it again.
- Drivers page (System → Drivers): every installed driver with search, sorting and a filter by device class.
- Right-click menus on the rows and cards of Services, Startup, USB, Interrupts, Storage, Tweaks, Security and Setup, with the actions they already offer.

### Changed

- New look and navigation: tabs along the top (Overview, System, Storage, Network, Tweaks, Security, Setup, Settings) replace the Home tiles. Every page was rebuilt on one shared design, and no page scrolls sideways any more.
- System is now a hub for Processes, Services, Startup, Drivers, USB and Interrupts. The hardware details that were on the old System page are in the Overview hardware tabs.
- Storage has two sub-tabs: Drives (drive list, space map and Defragment) and Cleanup. A running scan or cleanup keeps going when you switch tabs.
- Drive health is shown as a percentage left (for example "Health 98%") instead of the percentage used.
- Setup now holds Windows activation and the install USB only.
- The app no longer contacts NVIDIA. The only hosts it can contact itself are GitHub's, for the PawnIO driver (see PRIVACY.md).

### Removed

- Updates page, including the Windows Update check and the vendor and NVIDIA driver checks. Its driver list is now the Drivers page. Use Windows Update in Windows Settings instead.
- Setup: the steps for updates, chipset drivers, tool downloads, tweak presets, interrupts and restart. Presets are on the Tweaks page and interrupts under System.
- Overview: the per-thread usage and peak tables. The thread grid and heatmap stay.

### Fixed

- Tweaks: both setup presets now disable Windows Health and Optimized Experiences (`whesvc`), which stayed enabled before. Service tweaks now check that Windows took the change, and a service a tweak disables is stopped right away; undoing the tweak starts it again.
- Installer: the setup file's properties now name the publisher, ktzsol.

## [0.8.3] - 2026-12-15

### Changed

- Optimizer is now published by ktzsol, and its app identifier is `com.ktzsol.optimizer`. Its data folder is now `%ProgramData%\com.ktzsol.optimizer`.
- If you used an earlier 0.8.x version, its data (history, undo records, registry backups) is not carried over automatically. To keep it, close Optimizer and, before you start 0.8.3 for the first time, rename the earlier version's folder in `%ProgramData%` (named `com.<publisher>.optimizer`) to `com.ktzsol.optimizer` as an administrator. If a `com.ktzsol.optimizer` folder already exists there, close Optimizer and rename that folder out of the way first.
- Licence: Optimizer is now source-available. You may read, audit and build the code for your own personal use, but not redistribute it or use it commercially. See LICENSE for the terms.

### Fixed

- Home: defragment progress now reads correctly on more Windows display languages (for example "2 %" with a space, and Turkish "%2"). A defrag that started successfully shows as running even if the next status check fails.
- System → Storage: a drive that stops responding now shows its health as failed after a few seconds instead of loading forever, and results from an earlier refresh no longer replace newer ones.
- System → Storage: the DRAM verdict shows "Needs administrator" only when administrator rights are what's missing, Wear is shown only for SSD and NVMe drives, unknown critical-warning bits are listed, and "Not detectable on this drive" is worded correctly.

## [0.8.2] - 2026-12-07

### Added

- Home: Defragment button for hard disk drives in the Storage tile (needs administrator). Runs Windows' own optimization (`defrag /O`), which picks the operation for the drive type and may skip a defrag the drive doesn't need.
- System → Storage: drive health per disk (temperature, wear, available spare, power-on hours, data read/written, errors) and, for NVMe drives, a likely DRAM / DRAM-less verdict from the drive's host-memory-buffer request. NVMe health reads without administrator rights; SATA/HDD counters need administrator.

## [0.8.1] - 2026-11-28

### Added

- Tweak "Allow large memory pages for this account" (Advanced, opt-in, not in any preset): grants Lock pages in memory (SeLockMemoryPrivilege) to the signed-in account; takes effect after sign-out, and with UAC on only apps run as administrator can use large pages.

### Changed

- Tweak presets moved from the Setup page to a Presets view on the Tweaks page; the Setup step now opens it. Preset descriptions are shorter, and each preset card expands to show what to know before applying and the full list of tweaks it contains, grouped by category. Setup's restart buttons are disabled while the Tweaks page is planning or applying changes.
- Tweaks "Turn off USB selective suspend" and "Turn off PCI Express link power saving" now change every power plan on the PC, not just the active one, so switching plans keeps them in effect. Undo puts each plan back to its own earlier value. A plan added later shows the tweak as not applied until you apply it again. If you applied either tweak with an earlier version, apply it again to cover your other plans.
- Both tweaks show when Group Policy sets USB selective suspend or link power saving, because a policy value overrides the power plans.
- Setup presets: Normal and Advanced now turn off USB selective suspend and PCI Express link power saving. "Turn off PCI Express link power saving" is now rated Moderate instead of Advanced.

### Fixed

- Power plan tweaks: applying a tweak again after switching to another plan now records that plan's earlier value too, so undo restores every plan the tweak changed. Before, the second plan kept the tweak's value after an undo.
- Tweaks: when one run switches the power plan and changes a setting on the active plan, the plan switch now goes first, so the setting lands on the plan that stays active.
- Power tweaks: restoring the Windows default now uses each power plan's own default (for example, High performance keeps PCI Express link power saving off), instead of the Balanced value for every plan. The tweaks no longer show as differing from the default on a PC whose plans are at their own defaults.

## [0.8.0] - 2026-11-25

### Added

- Startup page: services and Store apps can now be turned on and off too (Run keys, the startup folder and scheduled tasks already could). Services Windows needs stay read-only, built-in Windows tasks can be switched only when they're on a built-in safe list, and each change is kept in the history so it can be undone. The page also lists read-only persistence sources (IFEO debuggers, AppInit DLLs, Active Setup, WMI subscriptions, logon scripts, drivers), sorts and badges entries, can switch several at once, undo a change, open an entry's file location, and restart as administrator.
- Tweak "Stop extra startup tasks and services": switches off optional Windows tasks (Family Safety, telemetry), app updaters, default-browser agents, vendor telemetry, licence checks and some services at startup. Services switch to Manual so they still start when an app needs them. Each change is listed on the Startup page and can be undone one by one.
- Tweak "Keep memory compression, stop app prelaunch": keeps memory compression on while stopping Store app prelaunch and memory page merging. It needs SysMain, so it can't be used with "Turn off SysMain (Superfetch)".
- Tweaks "Let timer resolution requests apply system-wide" and "Turn off multiplane overlay (MPO)" (optional, restart needed), and "Turn off Windows spotlight on the lock screen", which is part of both Setup presets.
- Tweaks: "Turn off SysMain (Superfetch)" and "Keep memory compression, stop app prelaunch" can't be picked together. The second checkbox is disabled while the first is selected, a plan that applies both is refused, and an apply is skipped with "Undo ... first" while the other is still applied. Undoing one and applying the other in the same run works.
- Startup page: entries that a tweak changes show a "tweak" badge and a "Managed by" line naming it, and the Disable/Enable confirmation warns about it. While that tweak is applied they can't be switched here (undo the tweak first); otherwise you still can.

### Changed

- Setup: the Power user preset is split in two. "Normal" is recommended for most PCs: privacy and telemetry off, a cleaner shell, snappier UI, gaming and performance defaults, Ethernet tuning, update control and preinstalled apps removed. Search indexing, dictation, location and the Xbox app keep working. Its costs: Feedback Hub and Windows Insider stop working, browsers show they are managed, Hibernate and Fast Startup are turned off, app updaters, vendor telemetry and licence checks no longer start with Windows, and removed apps (including Phone Link and Widgets) come back only from the Microsoft Store. "Advanced" adds tweaks with bigger tradeoffs. Neither preset installs .NET Framework 3.5 or switches DNS to Cloudflare any more; both tweaks are still available in Tweaks.
- Setup: presets no longer apply "Turn off Fast Startup", because turning off hibernation already turns Fast Startup off. The tweak is still available in Tweaks.

### Removed

- Tweak "Ultimate Performance power plan". If you applied it before, undoing "High performance power plan" still switches back to your original plan.

### Fixed

- Refresh rate tweak: the new rate is applied right away and saved only when you choose Keep, so a restart or crash during the countdown boots with the old rate. A countdown cut short by closing the app is put back the next time it starts, and every apply that changes the rate asks for confirmation again.
- "Turn off SysMain" and "Keep memory compression" no longer leave SysMain running after an apply or undo if it was stopped before.
- Intel CPUs: the package temperature reading no longer depends on a status bit some CPUs don't set.

## [0.7.0] - 2026-11-24

### Added

- Network tweaks for wired (Ethernet) adapters: power saving off, keep the adapter powered, max receive/transmit buffers, spread traffic across CPU cores (RSS), flow control off, interrupt moderation off (opt-in), checksum offloads on, automatic link speed, and jumbo frames off. Each adapter's own original value is saved for Undo, and only adapters whose setting changed are restarted, once per run.
- Network page: an "Ethernet adapter settings" section showing each wired adapter's current value for every setting the Ethernet tweaks change.
- Tweak "Use your monitor's highest refresh rate": sets each external monitor to its highest refresh rate at the current resolution. A "Keep this refresh rate?" dialog puts the previous rate back after 15 seconds unless you choose Keep.
- Intel CPU temperature on the Home monitor (via PawnIO).
- Network: the DNS provider shows "encrypted (DoH)" when DNS over HTTPS is on.
- Installer: installs the PawnIO driver (CPU temperature, package power, DRAM timings) by downloading the official PawnIO 2.2.0 setup from GitHub and checking its SHA-256 first. If you are offline it is skipped. Uninstalling Optimizer leaves PawnIO installed.
- Power-user tweaks: "Audio enhancements off" turns off audio enhancements on every output (playback) device, and "Voice focus off" switches off Windows Voice focus on every microphone that has it. Microphone audio enhancements are left alone, so mic chains such as Equalizer APO or Wave Link keep working. Both restart the Windows Audio service when applied or undone.

### Changed

- The Specs page is now called "System"; Processes is listed after Startup.
- Wi-Fi details are cached briefly, so the Network page polls Windows less often.
- GPU usage no longer counts the Microsoft Basic Render Driver.

### Removed

- VirusTotal hash lookup on the Processes page and its API-key setting. The app no longer contacts virustotal.com. If you saved a key in an older version, delete the `Optimizer/VirusTotal` entry under Windows Credentials in Credential Manager.

## [0.6.1] - 2026-11-16

### Fixed

- Network: Cloudflare WARP showed WireGuard while connected over MASQUE. The protocol now comes from WARP's own status files.

## [0.6.0] - 2026-11-16

### Added

- Home dashboard replaces the sidebar: cards grouped Everyday / Your system / Advanced / App, with stats, status pills and a red dot for protections that are off.
- Monitor tile: CPU, GPU and RAM usage and temperature as large numbers, CPU threads grouped by CCD or P/E cores, effective CPU clock, GPU clock, VRAM, CPU package power (AMD, via PawnIO) and GPU board power (NVIDIA), RAM speed and timings.
- Network tile and page: link speed and traffic of the physical adapter, DNS provider, VPN or game accelerator (full or partial), and protocol.
- USB: device, port and controller popups (max current, self-powered, USB version), the declared HID polling rate, and a power-user Endpoints view.

## [0.5.0] - 2026-11-15

### Added

- File Explorer restarts by itself, once, at the end of applying or undoing tweaks that need it.
- "Restart Explorer" and "Restart PC" buttons on the Tweaks page and in the last step of New PC setup (now called "Restart"). Restart PC asks first and is not forced.

### Changed

- "Use the full right-click menu" needs only an Explorer restart, not a PC restart.

## [0.4.5] - 2026-11-15

### Fixed

- "Use the full right-click menu" works again on Windows builds from the November 2026 updates: it now also turns off the new menu's feature flag. Needs a restart; apply it again on PCs where it was already applied.

## [0.4.4] - 2026-11-15

### Added

- Setup: write an answer file to a Windows install USB so Setup skips everything except the disk choice (local account, language, edition, privacy), and can install Optimizer at the first sign-in.
- Setup: links to Microsoft's Windows 11 download page and Rufus, and the Shift+F10 commands to try when no USB was prepared.
- Setup: the Power user preset shows a progress bar and says clearly when it has finished.
- Tweak to remove preinstalled apps (Copilot, Teams, new Outlook, Solitaire, Clipchamp, News, Weather, Widgets, Phone Link and more) for all users and new accounts.
- The Power user preset now also removes preinstalled apps and hides the Edge sidebar and Copilot button.

### Fixed

- Setup: the Geek Uninstaller download link.
## [0.4.3] - 2026-11-13

### Added

- USB page: pick which CPUs handle a USB controller's interrupts, from the port popup, with "Restore original" for one controller and "Undo all".
- Tweak to turn off automatic color management for apps, per display.
- Specs: CPU tab shows L1/L2/L3 cache sizes.
- Specs: Memory tab reminds you to enable XMP/EXPO when memory looks like it runs at its default speed.

### Fixed

- Interrupt affinity undo restores the exact original value, writes are atomic, and the CPU list uses the real active-CPU mask.

## [0.4.2] - 2026-11-11

### Changed

- USB page: the diagram is always vertical; the side-by-side layout is gone.
- Smaller windows no longer get horizontal scroll bars: tables wrap long text, the Storage panels stack, and the minimum window width is now 900.

### Fixed

- USB page: "No ports reported." no longer spills out of its controller box.

## [0.4.1] - 2026-11-11

### Added

- USB page: a diagram and tree of your USB controllers, ports and devices, refreshed live when you plug or unplug something. Click a port or device for details, and see whether each controller is CPU direct, chipset or add-on.
- Setup page: a restore point checkbox on the presets.

### Fixed

- Setup page: a failed restore point now shows the real error instead of a generic message.
- Windows activation: handles the launch being blocked by antivirus.

## [0.4.0] - 2026-11-11

### Added

- Security page: an anti-cheat icon on the tiles for settings that game anti-cheats check (Secure Boot, TPM, virtualization-based security, memory integrity, IOMMU), with the list of anti-cheats in the details.
- Security page: a hardware-fix icon on the Spectre/Meltdown tile that says whether this CPU has in-silicon fixes.
- Security page: switches to turn SmartScreen (apps, Edge, Store apps), User Account Control prompts, virtualization-based security, memory integrity and the Spectre/Meltdown mitigations off and back on. Each asks first, is backed up and recorded like a tweak, and can only turn back on what the app itself turned off. Defender, Tamper Protection, the firewall, Kernel DMA protection, IOMMU, Secure Boot and TPM stay view-only.
- Security page: the switches show immediately with a pulsing loading look until their state is known.
- Tweaks page: a visible "Loading tweaks…" message while the list loads for the first time.

## [0.3.0] - 2026-11-11

### Added

- Process monitor with signature verification and a suspicion score.
- Opt-in VirusTotal lookup by SHA-256 hash; the API key is kept in Windows Credential Manager.
- Startup page: see, enable and disable auto-start entries, with a change history.
- Storage map, curated cleanup, Recycle Bin moves, and cleanup of the Windows Update download cache, Delivery Optimization and thumbnails.
- Updates page: hardware and driver inventory, read-only Windows Update search, and vendor driver, chipset and firmware hints with an NVIDIA latest-driver lookup.
- Tweaks page: a catalog of reversible Windows tweaks with undo, registry backups, restore points, power options, Windows features, DNS provider choice with DNS over HTTPS, and a read-only Windows security guide.
- Interrupts page: PCI interrupt inventory with reviewed edits, undo, backup and restore point.
- Setup page: a new-PC checklist with tweak profiles, tool links and the optional Windows activation step.
- System specs page, including DRAM timings on supported hardware.
- Power-user tweak preset and many more tweaks, including UI animations and tray icon options.
- Per-machine installer with an end user license agreement, privacy notice and third-party license list.
- Security page with live, read-only status tiles for Defender, firewall, SmartScreen, UAC, memory integrity, Secure Boot, TPM and CPU mitigations; each tile explains what it does and what turning it off trades. It replaces the Windows security guide on the Tweaks page.
- Settings > About shows the license, privacy notice, third-party licenses and third-party notices in an in-app dialog.
- A store health banner when the history database was damaged or could not be opened.
- The installer includes the WebView2 bootstrapper and silently installs WebView2 if it is missing (this needs an internet connection).
- A muted note on the Updates page when the Windows Update search is capped at the first 500 results.

### Changed

- Tweaks revert only the values the app changed, and restoring the Windows default is explicit and undoable.
- The Tweaks page shows Undo on the row and in the results.
- Restore point creation waits for Windows to list the new point.
- Removed the CPU cache details from System specs.
- Removed the installed-apps and NVIDIA installer features.
- The sidebar pages System specs and Windows security are now named Specs and Security.
- Setup asks for confirmation with the number of changes before applying, and the Activate Windows step and tool links carry a not-affiliated disclaimer.
- Setup, Tweaks and Interrupts keep their state when you switch pages, so an apply in progress is not lost.
- Cleanup, Storage, Updates and Processes poll without overlapping requests; a failed poll marks the run failed instead of leaving it on "Cleaning…".
- Confirm and review dialogs are keyboard and screen reader friendly, and expandable table rows use a real toggle button.
- App data moved to `%ProgramData%\com.ktzsol.optimizer`, with a one-time migration of existing data.

### Fixed

- More accurate hardware topology limits, driver module load errors and signature results (verified, unsigned or unknown).
- More reliable Windows Update polling and hardware inventory.
- Interrupts: MSI off or reset is refused on storage controllers and unsupported MSI modes; non-DWORD values are left alone and existing backups are never overwritten.
- Tweaks: a failed multi-step write is rolled back, list-item tweaks remove the keys they created, and re-applying after an outside change records the newer value as the original.
- Tweaks list edits keep unrelated entries unchanged.
- Values read back from the database are validated before the elevated app writes them.
- An error part-way through a storage cleanup no longer discards the results.
- Fixed an out-of-bounds read when parsing CPU topology.
- Tweaks reload after a failed apply, and history load errors are shown instead of an empty list.

### Security

- App data now lives in a protected folder under `%ProgramData%` that only Administrators and SYSTEM can use; a folder created by a standard user is set aside.
- The history database is integrity-checked; a damaged one is kept aside and the app starts fresh with a notice.
- Crashes are written to a local `crash.log`.
- Only one instance runs at a time; a second launch brings the open window forward.
- The installer is per-machine so the program cannot be swapped by a standard user process, and the app only makes HTTPS requests to a fixed list of hosts.
