# Optimizer privacy notice

No telemetry, no analytics, no accounts, no ads. Optimizer does not collect
data about you or your PC and does not send anything to the publisher.

## Network connections

The app makes no background connections of its own. Every connection below
happens only when you ask for it. The app's own web requests use HTTPS only,
go only to a fixed list of hosts (github.com and GitHub's download host
release-assets.githubusercontent.com, gfwsl.geforce.com, www.nvidia.com)
and keep no cookies. Redirects are followed only for the
PawnIO download, and only to hosts on that list.

| When | What is sent | To whom |
| --- | --- | --- |
| Installing or updating Optimizer | A download request for the official PawnIO 2.2.0 setup file (nothing about your PC beyond standard connection data: IP address, app name/version as user agent) | github.com, release-assets.githubusercontent.com |
| You click Check vendor sites on the Updates page | Requests for NVIDIA's public driver lists, and for a GeForce card, NVIDIA's internal product and series numbers plus a Windows version code (one value for Windows 11, another for older versions). Your GPU's name, serial numbers and other identifiers are not sent. Standard connection data (your IP address, the app's name and version as the user agent) is visible to the server | nvidia.com |
| You start a Windows Update check on the Updates page | The search is made through Windows' own update service. Optimizer only reads the results. It never downloads or installs updates | Windows Update (Microsoft) |
| You click a link or tool tile (Setup page, Updates page vendor and firmware links) | Nothing from the app; your default browser opens the page. Firmware support links for some board makers include your PC or motherboard model in the address | The vendor's website |
| You confirm the optional activation step on the Setup page | The app starts a PowerShell window that downloads and runs the Microsoft Activation Scripts from get.activated.win, as administrator. This happens only after you click Run in the confirmation | get.activated.win |
| You apply a DNS provider tweak (Cloudflare, Google Public DNS or Quad9) | Nothing at that moment, but from then on Windows sends your DNS queries (the names of the sites you visit) to that provider. Revert the tweak to go back to your previous setting | The provider you picked |

Vendor lookups are cached on your PC to avoid repeat requests.

## Data stored on this PC

Optimizer keeps its data in `%ProgramData%\com.ktzsol.optimizer\<user SID>\`.
The folder is owned by Administrators and only SYSTEM and Administrators can
access it. It holds:

- `optimizer.db`: settings, the original values recorded before each tweak
  (used for Undo), the history of changes the app made, and cached vendor
  lookups.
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
