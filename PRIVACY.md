# Optimizer privacy notice

No telemetry, no analytics, no accounts, no ads. Optimizer does not collect
data about you or your PC and does not send anything to the publisher.

## Network connections

The app makes no background connections of its own. Every connection below
happens only when you ask for it. The app's own web requests use HTTPS only,
go only to a fixed list of hosts (github.com and GitHub's download host
release-assets.githubusercontent.com) and keep no cookies. Redirects are followed only for the
PawnIO download, and only to hosts on that list.

| When | What is sent | To whom |
| --- | --- | --- |
| Installing or updating Optimizer | A download request for the official PawnIO 2.2.0 setup file (nothing about your PC beyond standard connection data: IP address, app name/version as user agent) | github.com, release-assets.githubusercontent.com |
| You open a tool's website from the Setup page | Nothing from the app; your default browser opens the page | The tool's website |
| You confirm the optional activation step on the Setup page | The app starts a PowerShell window that downloads and runs the Microsoft Activation Scripts from get.activated.win, as administrator. This happens only after you click Run in the confirmation | get.activated.win |
| You apply a DNS provider tweak (Cloudflare, Google Public DNS or Quad9) | Nothing at that moment, but from then on Windows sends your DNS queries (the names of the sites you visit) to that provider. Revert the tweak to go back to your previous setting | The provider you picked |

## Data stored on this PC

Optimizer keeps its data in `%ProgramData%\com.ktzsol.optimizer\<user SID>\`.
The folder is owned by Administrators and only SYSTEM and Administrators can
access it. It holds:

- `optimizer.db`: settings, the original values recorded before each tweak
  (used for Undo) and the history of changes the app made. A database from
  an older version of Optimizer may still hold cached vendor lookups; the app
  no longer reads or adds to them.
- `backups\`: registry backups (`.reg` files) made before changes.
- `crash.log`: a record of any crash, kept locally (capped at 1 MiB).

The browser component (WebView2) keeps its cache in
`%LOCALAPPDATA%\com.ktzsol.optimizer`.

None of this is uploaded. The uninstaller does not remove the
`%ProgramData%\com.ktzsol.optimizer` folder, so to erase it, delete that folder
as an administrator after uninstalling. If you saved a VirusTotal API key in
an older version of Optimizer, delete the `Optimizer/VirusTotal` entry under
Windows Credentials in Credential Manager.

## Contact

Questions about this notice: open an issue at
https://github.com/ktzsol/Optimizer/issues.
