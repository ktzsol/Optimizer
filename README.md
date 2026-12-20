# Optimizer

Optimizer is a free Windows desktop app for understanding and tuning your PC. It shows what is running, what starts with Windows, where your disk space went, and which drivers and updates are worth a look. It also applies Windows tweaks that you choose, and each change can be undone. It is freeware.

Optimizer is source-available, not open source: you may read, audit and build the code for your own personal use, but not redistribute it or use it commercially. See [LICENSE](LICENSE) for the terms.

## Features

- **Setup**: helpers for a fresh Windows install: an optional Windows activation step, plus an answer file for a Windows install USB so the next clean install uses a local account instead of a Microsoft account.
- **Overview**: hardware details in one tab per device (processor, graphics, memory, drives, network adapters, motherboard), including memory details where they can be read.
- **Processes**: live process list with signature checks and a suspicion score.
- **Startup**: every auto-start entry with a trust score; turn entries on or off and see the change history.
- **Tweaks**: a catalog of Windows settings (privacy, performance, network and DNS, power, Windows features and more), with the current state, undo, and a restore point option.
- **Security**: live status of Windows protections (Defender, firewall, SmartScreen, UAC, core isolation, Secure Boot, TPM and more), with what each one does and what turning it off trades. SmartScreen, UAC, virtualization-based security, memory integrity and the CPU mitigations have a switch (confirmation first, registry backup, and back on again from the same switch); Defender, Tamper Protection, the firewall and the firmware features are view-only.
- **Interrupts**: PCI devices and their interrupt modes, with reviewed edits.
- **Storage**: drive overview and a map of what uses the space, plus curated cleanup of caches and temporary files, reviewed before anything is deleted.
- **Drivers**: the installed drivers, with a filter by device class.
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

## Connecting an AI agent (MCP)

Optimizer can run a small local server that speaks the Model Context Protocol (MCP), so an AI agent you run yourself (Claude Code, Claude Desktop, VS Code and others) can read what Optimizer shows and, if you allow it, make the same changes the app makes. It is off by default and nothing listens until you turn it on.

**Switches.** Both are in Settings, under "AI agents (MCP)":

1. "Allow AI agents to connect (MCP server)" starts the server. It listens on `127.0.0.1` only, at `http://127.0.0.1:47391/mcp`, and only while Optimizer is open. Agents need the token shown in the same panel, and can then read: system overview, tweaks, presets, services, startup items and drive health.
2. "Allow agents to make changes" lets agents apply and undo tweaks and presets, start, stop and reconfigure services, and turn startup items on or off. It is off by default and only works while the first switch is on. Read the warning next to it: *This lets any program running as you on this PC make administrator-level changes through Optimizer without a UAC prompt, as long as it has the token: apply and undo tweaks and presets, start, stop and reconfigure services, and turn startup items on or off. The same rules as in the app apply. Turn it off when you don't need it.* Security settings and the refresh rate tweak can only be changed in the app, and services Windows needs are never changed, by agents or in the app.

Every change an agent makes is listed in the same panel ("Changes made through MCP").

**Claude Code**

```
claude mcp add --transport http optimizer http://127.0.0.1:47391/mcp --header "Authorization: Bearer <token>"
```

**Claude Desktop** (`claude_desktop_config.json`; needs [Node.js](https://nodejs.org/), because it connects through the `mcp-remote` bridge)

```json
{
  "mcpServers": {
    "optimizer": {
      "command": "npx",
      "args": ["-y", "mcp-remote@0.16.6", "http://127.0.0.1:47391/mcp", "--header", "Authorization:${AUTH_HEADER}", "--transport", "http-only", "--allow-http"],
      "env": { "AUTH_HEADER": "Bearer <token>" }
    }
  }
}
```

**VS Code** (`.vscode/mcp.json`; VS Code asks for the token once and keeps it out of the file)

```json
{
  "inputs": [
    { "type": "promptString", "id": "optimizer-token", "description": "Optimizer MCP token", "password": true }
  ],
  "servers": {
    "optimizer": {
      "type": "http",
      "url": "http://127.0.0.1:47391/mcp",
      "headers": { "Authorization": "Bearer ${input:optimizer-token}" }
    }
  }
}
```

**Tools.** Read: `get_system_overview`, `list_tweaks`, `list_presets`, `list_services`, `list_startup_items`, `get_drive_health`, `get_mcp_activity`. Change (need the second switch): `apply_tweaks`, `undo_tweaks`, `apply_preset`, `control_service`, `set_service_start_type`, `set_startup_item_enabled`.

**Things to know**

- The token ends up in your agent's own configuration, where any program running as you can read it. Regenerate it in Settings if it may have leaked; the old one stops working at once.
- The server runs only while Optimizer is open. While Optimizer is closed, another program could listen on port 47391 and catch the token an agent sends. If in doubt, regenerate the token.
- If port 47391 is already taken when you turn the switch on, the server stays off and Settings says so. It never picks another port.

## Uninstall

Use Settings > Apps > Installed apps. Uninstalling does not delete the data folder `%ProgramData%\com.ktzsol.optimizer`; remove it manually as an administrator if you want it gone (details in [PRIVACY.md](PRIVACY.md)).

## Documents

- [PRIVACY.md](PRIVACY.md)
- [LICENSE](LICENSE)
- [CHANGELOG.md](CHANGELOG.md)
- [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)

For maintainers: see [RELEASING.md](RELEASING.md).
