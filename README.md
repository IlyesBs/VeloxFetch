# VeloxFetch — fast, secure, open-source download manager

**A high-performance download manager and download accelerator for Windows, Linux and macOS** — a free,
open-source alternative to commercial download managers, built on a Rust download engine with a Tauri v2
desktop app (React + TypeScript + Tailwind).

[![License: GPL v3](https://img.shields.io/badge/License-GPLv3-blue.svg)](LICENSE)
[![Download latest release](https://img.shields.io/github/v/release/IlyesBs/VeloxFetch?label=download)](https://github.com/IlyesBs/VeloxFetch/releases)
[![GitHub stars](https://img.shields.io/github/stars/IlyesBs/VeloxFetch?style=flat)](https://github.com/IlyesBs/VeloxFetch/stargazers)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20Linux%20%7C%20macOS-informational)

VeloxFetch downloads files fast and reliably — up to **64 connections** per download — integrates with Chrome,
Edge, Brave and Firefox, downloads **videos and whole playlists** from YouTube, Vimeo and similar sites, verifies
files against publisher checksums, and keeps everything on your computer: **no accounts, no telemetry, no ads**. It
runs on Windows, Linux and macOS, in eight languages, with a right-to-left interface in Arabic.

## Download

Get the latest build for **Windows** and **Linux** from the releases page:
**https://github.com/IlyesBs/VeloxFetch/releases/latest** (macOS: in progress).

Windows 10 or 11 (64-bit); Linux, 64-bit (Ubuntu 22.04, Debian 12 or newer, and other recent distributions).

**macOS, the first time:** VeloxFetch is not notarized by Apple yet, so macOS asks before opening it. Open it once,
then go to **System Settings › Privacy & Security** and press **Open Anyway** (or right-click the app › **Open**).

Browser extension: **Chrome / Edge / Brave** from the Chrome Web Store, **Firefox** from
[Firefox Add-ons](https://addons.mozilla.org/addon/veloxfetch/). Installing VeloxFetch points your browser to it.

## Support

VeloxFetch is free and developed by one person. If it is useful to you, a small donation helps keep it going —
entirely optional, and the app is never limited for not donating.

* **Crypto:** [![Donate](https://img.shields.io/badge/Donate-Crypto-blue?style=for-the-badge)](https://link.depay.com/4VnYyZSV7h526UxFEVDIvO)

Thank you.

## Features

### Fast, reliable downloads
Each download uses up to **64 connections** (it starts on 4 and climbs 4 → 16 → 64 while that keeps making it
faster). On a slow server it is at least as fast as a browser. Lowering the connection count never cuts a transfer,
and a broken single-connection transfer continues where it stopped — only when the server proves it is the same
file. The engine moves roughly **1.1 – 1.8 GB/s on loopback** at any connection count, uses a few percent of one
core at gigabit speed, and finishes the file as the last byte lands.

### Several networks at once
Spread a download's connections over your networks (Wi-Fi, a cable, a phone shared over USB) so their speeds add up
(Settings → Network, off by default). Only for secure links to the internet, never through a proxy or around a VPN;
you can leave out any network (a phone with a data cap). A network that stops working hands its part back to your
usual connection at once, and the dashboard shows each network's speed and their total.

### Never lose a download
A failure the network or server may recover from (no connection, DNS, timeout, dropped connection, 408 / 425 / 429 /
5xx) is retried on its own from the bytes already saved. Offline, nothing is sent and no attempt is wasted; it
starts when the network returns, and immediately after the machine wakes from sleep.

### Resume integrity
Finished parts are hashed as they are saved and re-checked before being trusted after a crash or an outside change.
Every ranged response must carry the download's version and total size, so two versions of a file are never
combined. Servers that give no strong version tag no longer force a resume to start over — a few small samples of
the saved bytes are compared with the server's first.

### Publisher checksum
When a site publishes a checksum next to a file (`SHA256SUMS`, `SHA512SUMS`, `<file>.sha256`…), VeloxFetch finds it
while the file downloads — a few small same-site requests, no cookie or sign-in — and verifies the file before it is
finished, marking it **Verified**. A damaged file is never kept.

### Browser integration
Chrome, Edge and Brave get the extension from the **Chrome Web Store**; Firefox from **Firefox Add-ons (AMO)**.
Installing VeloxFetch asks the browser to add it. A download started in the browser while VeloxFetch is closed
launches the app — including for browsers installed as Snap or Flatpak packages. The confirmation dialog can also
take a site's username and password when the server asks for them, in a small window of its own: VeloxFetch stays
where it was.

VeloxFetch takes every kind of file unless you say otherwise: Settings → Browser lets you leave pictures, torrent files
or any other type to the browser. For a single download, hold **Shift** while you click the link.

### Video downloads and playlists
With the extension installed, a **Download video** bar appears over videos — files, HLS / DASH streams, and video
pages on YouTube, Vimeo and similar sites. Choose the quality and the container (MP4 by default, MKV or WebM; MP3,
M4A or Opus for audio only). **Whole playlists** too: open a playlist link, or press *Download the whole playlist*
on one of its videos, tick the ones you want, and they download into a folder named after the playlist, numbered in
order, a few at a time. The required dependencies video sites need come inside the installer, compressed, and are set
up during installation with **nothing more to download** (good news on mobile data). Their updates are offered with
their size, and downloaded only if you accept. A video can be paused, resumed and watched while it downloads, is
retried by itself when the site or network fails part-way, and lands in the history. The **subtitles and translations**
a page offers can be saved next to the video, and you choose the folder a video or playlist goes to. DRM-protected
videos cannot be downloaded, and the app says so.

### Smart throttle
Three levels (Settings → Speed, and the dashboard card):
- **Fast** — full speed, never slowed.
- **Smart** — downloads give way on their own to a video, a game, a call or browsing, and take the whole connection
  back when the machine is idle; smooth, and never below a reserved minimum.
- **Manual** — the level you pick (Aggressive, Balanced, Performance), all the time.

Under a cap a download keeps only the connections it needs and reads in small, even steps, so the line sees no
bursts and nothing stops when a cap starts, changes or lifts. The detail view can **preview** audio and video while
they download.

### Game mode
One click — the status bar's gamepad, the tray menu, or Ctrl+G — and downloads give way to a game or a call at once
(give way, a low speed limit, or pause), with a banner and a countdown, lifted when you turn it off or the timer
ends.

### Finish by
Give a download a time instead of a speed: in an hour, tomorrow morning, or any date and time. VeloxFetch works out
the speed that is enough to be done a little early, holds the download to it and leaves the rest of your connection
free; if it falls behind, it goes at full speed on its own. The card says "By 18:30 · on track", and your own speed
limits are never changed.

### Look inside a ZIP
Need three files from a 40 GB archive? Paste its link and choose **Look inside…**: VeloxFetch reads the list of
files from the end of the archive in a second, without downloading it. Tick the files you need and only those are
downloaded and unpacked, into a folder named after the archive. Each file is checked against the archive's checksum
before it is kept, and nothing is ever written outside that folder.

### Download once for the whole house
A game patch or a system image downloaded on one computer at home doesn't need to come over the internet again on
the others. Make a home code in **Settings > Network** and enter it on your other computers. A computer that shares
offers its finished downloads, and one that asks gets the very same file (same link, size and version) from it at
home-network speed. Pieces of the copy are compared with the internet's file before it is kept, so a different file
never gets in. It's off until you turn it on, only computers with your code are answered, and only on your home
network.

You can also share folders, such as your browser's download folder, with **Share a folder…**. A file your browser
saved there is used when another computer downloads the same link, and it's checked against the internet's file the
same way. **Files on my other computers** lists what your other computers share so you can copy files from them, even
ones that never came from the internet. Hidden files and links inside a shared folder are never shared.

### Send links from your phone
Found a download on your phone? Turn on **Settings > Network > Send links from your phone** and scan the QR code with
the phone's camera. A small page opens on the phone: paste one link or several, tap Send, and they download on your
computer. Each link waits for your OK on the computer, like one from the browser, unless you let them start right
away. The page also shows what became of the last links you sent. It's off until you turn it on. Only phones on your
home network that have the page's secret address can use it, and **Make a new address** cancels the old one.

### Watched links: get the new version when it changes
Paste a link in **Watched links** (in the sidebar) and choose how often to check it, from every 15 minutes to once a
week. A link to a file, such as a driver or a "latest version" link, is downloaded again when the server has a new
version of it. A link to a release or download page gets each new download link that appears on it. Add a few words
such as `x64 .exe` to get only the files you want. The links already there when you add it are never downloaded. By
default each new version waits for your OK, like a link from the browser, unless you let it start right away. Nothing
is watched until you add a link, and you can pause or stop each one.

### Smart download queue and scheduling
Create several queues, each with a few plain rules (time windows, idle-only, not on mobile data, pause while the
connection is busy, big files here…). Give each download High / Normal / Low priority, start it now, later or at a
set time, reorder it, or move it between queues. Each row shows what it is doing and why — Downloading, Waiting for
a free slot, Scheduled, Paused, Completed, Failed or Retrying — with a "Next download" line and a 24-hour timeline.

### Before a download starts
A pre-download check (for links from the browser or clipboard, and the Add dialog's **Check link**) shows the file,
its size and type, whether it can be resumed and how it will start, whether it fits on the drive, whether the
connection is secure, whether you already have it, and any warnings (sign-in needed, temporary or expired link, a web
page instead of a file, not enough space). It downloads nothing, writes nothing, can be cancelled, and never blocks
you from downloading anyway.

### More reliability tools
- **Use a new link** — continue a paused or failed download from a fresh link; saved bytes are kept only when the
  new link is proven to be the same file.
- **Download again** — refetch a finished, cancelled or failed download from its own entry; an existing file is
  never overwritten.
- **Smart duplicate detection** — adding a link the app already has tells you its state and offers what fits
  (view, resume, open, or download another copy); a mere name clash is not treated as a duplicate.
- **Download doctor** — when a download fails, the detail view explains what happened, where the problem is, whether
  retrying helps, and what to do.
- **Download profiles** — Default, Fast, Balanced, Low resource, and your own; presets over speed limit, downloads
  at once, connections and Smart throttle, applied without restarting downloads.

### Files where you want them
A folder you pick for a download holds the file exactly there. The usual folder can sort files by type (Images,
Video…) or not: one switch, with examples of where a file goes.

Pick a folder for a download and tick *Remember this folder*: the next videos, documents, archives or programs go to
their own place by themselves. If that folder is not available (an unplugged drive), the usual one is used meanwhile.

### Languages
English, French, Arabic, Spanish, Portuguese (Brazil), German, Russian and Turkish. VeloxFetch starts in your
computer's language.

### Privacy and security
Everything stays on your computer: no accounts, **no telemetry**, no remote code. A small rotating diagnostics log
(Settings → Diagnostics) has passwords, cookies, tokens and link query values removed before anything is written.
Secrets (a site's cookies or auth header for a paused download) are sealed with a key kept only in the operating
system's credential store, never in a file.

### Secure in-app updates
When a newer version exists, a bar on every screen offers it: press **Update** and VeloxFetch downloads it, installs it
and opens again by itself; downloads that were running go on. Windows asks its usual question, and a `.deb` / `.rpm`
install asks for your password; there is no installer to click through. The portable copy opens the release page
instead. Versions before 2.2.0 have to be updated by hand once.

Only an update signed with the publisher's Ed25519 key is accepted, it is never older than what you have, and its exact
size and checksum are verified before it is kept and again before it is installed.

### On the desktop
Closing the window keeps VeloxFetch in the tray; it can start at login (hidden in the tray, minimized or with its
window open) and notifies you when a download finishes or fails while the window is hidden. While the window is away, a
small bar on the desktop shows what is downloading and the time left; drag it anywhere, or turn it off.

### Find your way
Settings has a search box (Ctrl+F), and F1 opens the help: short answers in your language, without the internet, each
with a button to the setting it is about.

## Build from source

**Requirements:** Rust (stable), Node 20+, and — on Windows — the MSVC build tools, the Windows SDK and the WebView2
runtime.

```bash
# Engine + manager tests (fast, no UI)
cargo test --workspace

# Command-line client
cargo run -p velox-cli -- get https://example.com/big.iso --db state.db
cargo run -p velox-cli -- list --db state.db     # pause = Ctrl-C once, cancel = twice

# Desktop app (development, hot reload)
cd apps/desktop && npm install && npm run tauri dev

# Desktop app (release build)
cd apps/desktop && npm run tauri build

# Frontend unit tests
npm --prefix apps/desktop test
```

End-to-end tests that drive the real desktop app live in `tests/e2e/`.

## Project layout

```
apps/desktop             Tauri v2 app: src/ (React UI), src-tauri/ (commands, capabilities, CSP)
apps/cli                 `velox` command-line client
apps/native-host         `velox-native-host`: the program browsers start for the extension
apps/browser-extension   Manifest V3 extension (Chromium + Firefox), no dependencies
crates/http-client       reqwest wrapper: probing, verified ranges, pooling, DNS cache
crates/downloader-core   the engine (chunking, retry, resume, limits, scheduling, integrity)
crates/persistence       SQLite state + crash recovery
crates/scheduler         time-window scheduling (start/stop/days), pure logic
crates/system-integration  power actions behind a trait; native-messaging host registration
crates/browser-bridge    browser ⇄ app protocol, validation, authentication, local link
crates/download-manager  application controller used by the UI
crates/diagnostics       local log (redacted, rotated) and text reports; no telemetry
crates/update-verify     checks an update before anything is written or run (Ed25519, version, hash)
```

## License

VeloxFetch is free software, licensed under the **GNU General Public License v3.0 or later** ([`LICENSE`](LICENSE)).
You may use, study, share and modify it; a distributed modified version must stay under the GPL with its source
available. There is no warranty, to the extent permitted by law.
