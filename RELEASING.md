# Releasing Optimizer

## Prerequisites

- Windows 10/11, Rust toolchain (MSVC), Node.js and npm.
- `npm install` has been run at the repo root.
- For signed builds only: the Windows SDK (signtool.exe) and a code-signing certificate in `CurrentUser\My` or `LocalMachine\My`.

## Build

1. `npm run check` (clippy, tests, bindings, typecheck, UI build) must pass.
2. `npm.cmd run licenses` regenerates `THIRD_PARTY_LICENSES.md` (Rust crates via `cargo metadata`, production npm packages). Review any new non-permissive licenses (GPL, LGPL, AGPL, MPL, unknown), then commit the file. The installer ships it with `LICENSE`, `THIRD_PARTY_NOTICES.md` and `PRIVACY.md`.
3. `npm run release` builds an unsigned per-machine NSIS installer. It runs `tauri build` through `scripts/release.mjs` with `--remap-path-prefix` flags for the user profile, Rust toolchain, cargo home and checkout folders, so the exe carries no local build paths; it sets CARGO_ENCODED_RUSTFLAGS, which overrides `build.rustflags` in cargo config files.

Output: `target/release/bundle/nsis/Optimizer_<version>_x64-setup.exe`

## Signed build

Set these env vars, then run `npm run release:signed`:

- `OPTIMIZER_SIGN_THUMBPRINT` (required): SHA-1 thumbprint of the certificate.
- `OPTIMIZER_SIGN_TIMESTAMP_URL` (optional): default `http://timestamp.digicert.com`.
- `OPTIMIZER_SIGNTOOL` (optional): path to signtool.exe. Otherwise signtool on PATH, then the newest `Windows Kits\10\bin\*\x64\signtool.exe`.

The signed build merges `src-tauri/tauri.signing.conf.json`, which calls `scripts/sign.ps1`. A missing thumbprint or signtool fails the build, so it never ships unsigned by accident. The default config has no sign step.

## Why the installer is per-machine

The release exe runs elevated (requireAdministrator). Installing it under the user's LocalAppData (Tauri's default currentUser mode) would let any process running as that user swap the binary and gain admin rights. Program Files is writable by admins only.

## Runtime notes

The app requires administrator rights. Its history database, tweak baselines and registry backups live in `%ProgramData%\com.ktzsol.optimizer\<user SID>` (owned by Administrators, access limited to SYSTEM and Administrators; a folder pre-created by a standard user is renamed `.untrusted-<time>` and replaced). The WebView2 cache stays in `%LOCALAPPDATA%\com.ktzsol.optimizer`. Data from earlier versions in `%LOCALAPPDATA%` is migrated on first start (the old `optimizer.db` becomes `optimizer.db.migrated`). A damaged database is kept as `optimizer.db.corrupt-<time>` and the app starts fresh with a banner. Non-elevated dev runs use `%LOCALAPPDATA%\com.ktzsol.optimizer` for everything. Panics are appended to `crash.log` in the data folder (capped at 1 MiB). Only one instance runs; a second launch focuses the open window.

## Bumping the version

Update these, keeping them equal:

- `src-tauri/tauri.conf.json` (`version`)
- workspace `Cargo.toml` (`workspace.package.version`)
- `package.json` (`version`)
- `ui/package.json` (`version`)
- `package-lock.json` (`version`, 3 entries)

Then run `cargo check` to refresh the workspace entries in `Cargo.lock`.

Then rename `## [Unreleased]` in `CHANGELOG.md` to the version (for example `## [0.3.0] - 2026-01-31`) and add a fresh `## [Unreleased]` above it.

## SmartScreen

Unsigned builds trigger a Windows SmartScreen warning ("Windows protected your PC"). Users must choose More info, then Run anyway. Signing removes the unknown-publisher warning, though reputation may still take time to build.
