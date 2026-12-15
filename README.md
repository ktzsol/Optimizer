# Optimizer

Optimizer is a free Windows desktop app for understanding and tuning your PC. It shows what is running, what starts with Windows, where your disk space went, and which drivers and updates are worth a look. It also applies Windows tweaks that you choose, and each change can be undone. It is freeware.

Optimizer is source-available, not open source: you may read, audit and build the code for your own personal use, but not redistribute it or use it commercially. See [LICENSE](LICENSE) for the terms.

## Features

- **Setup**: a checklist for a new PC, with built-in tweak profiles and links to third-party tools, plus an answer file for a Windows install USB so the next clean install uses a local account instead of a Microsoft account.
- **Specs**: hardware overview, including memory details where they can be read.
- **Processes**: live process list with signature checks and a suspicion score.
- **Startup**: every auto-start entry with a trust score; turn entries on or off and see the change history.
- **Tweaks**: a catalog of Windows settings (privacy, performance, network and DNS, power, Windows features and more), with the current state, undo, and a restore point option.
- **Security**: live status of Windows protections (Defender, firewall, SmartScreen, UAC, core isolation, Secure Boot, TPM and more), with what each one does and what turning it off trades. SmartScreen, UAC, virtualization-based security, memory integrity and the CPU mitigations have a switch (confirmation first, registry backup, and back on again from the same switch); Defender, Tamper Protection, the firewall and the firmware features are view-only.
- **Interrupts**: PCI devices and their interrupt modes, with reviewed edits.
- **Storage**: drive overview and a map of what uses the space.
- **Cleanup**: curated cleanup of caches and temporary files, reviewed before anything is deleted.
- **Updates**: hardware and driver inventory, a read-only Windows Update check, and vendor driver and firmware hints.
- **Settings**: the hosts the app may contact, version and legal documents.

## Requirements

- Windows 10 or 11 (64-bit).
- Administrator rights. The app asks for elevation when it starts.
- Microsoft Edge WebView2. The installer includes the bootstrapper if it is missing.

## Install

Download the installer (`Optimizer_<version>_x64-setup.exe`) from [GitHub Releases](https://github.com/ktzsol/Optimizer/releases); each release lists the installer's SHA-256. It installs for all users, under Program Files, and needs administrator approval. The app does not update itself; download new versions from the same page.

Builds are not code-signed yet, so Windows SmartScreen may show "Windows protected your PC". Choose More info, then Run anyway.

## Safety model

- The original value of a setting is recorded before the app changes it, so you can revert it.
- Registry backups (`.reg` files) are made before changes.
- You can create a Windows restore point before applying tweaks.
- The app never sends data to the publisher. See [PRIVACY.md](PRIVACY.md).

You are still responsible for your own backups; see the license.

## Uninstall

Use Settings > Apps > Installed apps. Uninstalling does not delete the data folder `%ProgramData%\com.ktzsol.optimizer`; remove it manually as an administrator if you want it gone (details in [PRIVACY.md](PRIVACY.md)).

## Documents

- [PRIVACY.md](PRIVACY.md)
- [LICENSE](LICENSE)
- [CHANGELOG.md](CHANGELOG.md)
- [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)

For maintainers: see [RELEASING.md](RELEASING.md).
