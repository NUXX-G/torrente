<p align="right"><b>English</b> · <a href="README.es.md">Español</a></p>

<p align="center">
  <img src="docs/assets/logo.svg" alt="Torrente logo: a pair of aviator sunglasses" width="260">
</p>

<h1 align="center">Torrente</h1>

<p align="center">
  <b>A private BitTorrent client for the terminal.<br>
  I2P first. The normal network only for the torrents you choose, over the route you choose.</b>
</p>

<p align="center">
  <a href="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/NUXX-G/torrente/actions/workflows/ci.yml/badge.svg"></a>
  <a href="https://github.com/NUXX-G/torrente/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/NUXX-G/torrente?sort=semver&color=e8873a"></a>
  <a href="LICENSE"><img alt="License: MIT" src="https://img.shields.io/badge/license-MIT-blue"></a>
  <img alt="Platforms: Linux, Windows, macOS" src="https://img.shields.io/badge/platforms-Linux%20%7C%20Windows%20%7C%20macOS-555">
  <img alt="Written in Rust" src="https://img.shields.io/badge/rust-1.92%2B-b7410e?logo=rust">
</p>

Most BitTorrent clients show your IP address to every peer in a swarm, and anyone can
collect it. Torrente is built to give you as much privacy and security as possible while
still downloading what you ask for.

Every torrent starts on [I2P](https://geti2p.net/), an anonymous network, where peers and
trackers only see an I2P address. I2P is small, though, and many torrents have nobody
there. When a torrent finds no one on I2P for a minute, Torrente **asks** whether you want
to move that torrent, and only that one, to the normal network. It explains what the move
reveals and which route it would take: direct (ideally through your VPN), a SOCKS5 proxy
or Tor. Nothing moves without your answer. Each network has its own kill switch: if its
connection drops, its traffic stops until it is back.

When you close Torrente, nothing of it keeps running: no background service, no tray icon,
no autostart, no open port.

It installs with one command, sets itself up with a short assistant, includes its own I2P
router ([i2pd](https://i2pd.website/)), and quarantines every finished download until it
has been checked for malware.

<p align="center">
  <img src="docs/assets/demo.gif" alt="Torrente's terminal interface: torrent list, detail tabs, adding a magnet link and the help screen" width="900">
</p>

> The animation and screenshots come from Torrente's real interface showing made-up sample
> data. They are generated from [`docs/tapes`](docs/tapes) with
> [VHS](https://github.com/charmbracelet/vhs).

---

## Contents

- [Features](#features)
- [How Torrente compares](#how-torrente-compares)
- [Install](#install)
- [Quick start](#quick-start)
- [How the privacy works](#how-the-privacy-works)
- [The normal network](#the-normal-network)
- [Security](#security)
- [Speed: what to expect](#speed-what-to-expect)
- [Screenshots](#screenshots)
- [FAQ](#faq)
- [Build from source](#build-from-source)
- [Contributing, security and license](#contributing-security-and-license)
- [Legal notice](#legal-notice)

## Features

- **I2P first.** Every torrent starts on I2P: peer connections, tracker announces and DHT
  messages go through the I2P router's SAM bridge. While a torrent is on I2P it uses no
  internet tracker, no IP peer and no DNS lookup.
- **The normal network, when you choose it.** A torrent without peers on I2P gets a
  one-time offer to move to the normal network. You can also move any torrent either way
  with one key (`n`) or `torrente net`. Each torrent uses exactly one network at a time.
- **Your route on the normal network.** Direct, bound to your VPN's address (traffic stops
  if the VPN goes away), through a SOCKS5 proxy, or through Tor. Connections are encrypted
  (MSE), local network addresses are refused, and the identity used there is separate from
  the I2P one.
- **Kill switch for each network, always on.** If the I2P session drops, I2P traffic stops.
  If the normal network's route fails (VPN gone, proxy down, Tor not ready), its traffic
  stops. It cannot be turned off.
- **Nothing in the background.** The normal network opens only while a torrent uses it and
  closes by itself shortly after. When Torrente closes, the router it started and every port
  close with it, even if the terminal window is just closed. No service, no autostart.
- **Batteries included.** The I2P router ships with Torrente. You can also use your own
  i2pd or Java I2P.
- **Quarantine for downloads.** Finished files are checked before they reach your
  folder: file-type checks (executables in disguise, double extensions, mismatched content),
  ClamAV if installed, and optional online lookups that send **only file hashes**, over Tor.
  Torrente never opens or runs what it downloads.
- **Tunnel profiles.** *Maximum anonymity* (3 hops) is the default. *Balanced* and *Fast*
  are available, and Torrente warns you about what you give up with them.
- **Identity of your choice.** By default you get a new I2P address on every start, so
  sessions cannot be linked. You can choose a persistent identity for long-term seeding.
- **Local privacy.** No logs by default. The local state (torrent list, identity, scan
  cache) can be encrypted with a password (Argon2id + XChaCha20-Poly1305).
- **Complete client.** Magnet links, `.torrent` files, choosing which files to download
  before it starts, PEX, DHT, file priorities, sequential download, queue, ratio and
  seeding-time limits, per-torrent and global speed limits, and torrent creation.
- **Automation.** `.i2p` RSS feeds with download rules, search of `.i2p` sources, and a
  scheduler for speed limits and pauses by day and time.
- **Remote control over I2P** (off by default). Plain web pages with no JavaScript, served
  on their own I2P address and protected with a password.
- **Terminal interface** in English and Spanish, with mouse support, vim keys, an ASCII
  mode and drag-and-drop of `.torrent` files and magnets, plus subcommands for scripts
  (`torrente add`, `list`, `status --json`…).
- **Zero telemetry.** Torrente never checks for updates on its own. `torrente update`
  runs only when you ask for it, goes over Tor and verifies a signature before replacing
  anything.

## How Torrente compares

This is a general comparison with typical setups, not a review of any particular program.
Check how your own client behaves.

| | Typical BitTorrent client | Typical client with I2P turned on | **Torrente** |
|---|---|---|---|
| Where a torrent starts | Normal network | Depends on settings; "mixed" modes use both at once | **I2P** |
| Your IP visible to peers and trackers | Always | Often, in mixed modes | **Only for torrents you move to the normal network**, after a warning, and then only the address of the route you chose |
| Both networks in one torrent | — | Common in mixed modes | **Never**: one network per torrent, separate identities |
| Kill switch | Rarely built in | Usually not built in | **One per network, always on** |
| Runs after you close it | Often (tray, autostart) | Often | **Never** |
| Encrypted connections on the normal network | Optional | Optional | **Preferred by default**, can be required |
| Quarantine and malware checks | Rare | Rare | **Every download**: file types, ClamAV, optional hash lookups over Tor |
| Update checks | Often automatic | Often automatic | **Manual only**, over Tor, signed |
| Speed | Fast | Fast outside I2P, slower inside | I2P speed on I2P; normal speed on the normal network (see [Speed](#speed-what-to-expect)) |

## Install

Every release is signed with [minisign](https://jedisct1.github.io/minisign/). The install
scripts check the signature and the SHA-256 of the download **before** they install
anything. They need no administrator rights and change nothing else on your system.

### Linux and macOS

```sh
curl -fsSL https://raw.githubusercontent.com/NUXX-G/torrente/main/install.sh | sh
```

This installs `torrente` in `~/.local/bin` and its I2P router in
`~/.local/libexec/torrente`.

<details>
<summary>Prefer to read the script first? (recommended)</summary>

```sh
curl -fsSLO https://raw.githubusercontent.com/NUXX-G/torrente/main/install.sh
less install.sh
sh install.sh
```
</details>

### Windows (PowerShell)

```powershell
irm https://raw.githubusercontent.com/NUXX-G/torrente/main/install.ps1 | iex
```

This installs to `%LOCALAPPDATA%\Programs\Torrente` and adds that folder to your user PATH.

<details>
<summary>Prefer to read the script first? (recommended)</summary>

```powershell
irm https://raw.githubusercontent.com/NUXX-G/torrente/main/install.ps1 -OutFile install.ps1
notepad install.ps1
powershell -ExecutionPolicy Bypass -File install.ps1
```
</details>

### Package managers

| System | Command |
|---|---|
| macOS / Linux (Homebrew) | `brew install NUXX-G/torrente/torrente` |
| Windows (Scoop) | `scoop bucket add torrente https://github.com/NUXX-G/scoop-torrente` then `scoop install torrente` |
| Windows (winget) | `winget install Torrente.Torrente` (pending review in winget-pkgs; until then use Scoop or the install script). It installs Torrente only: for I2P add the router with `winget install PurpleI2P.i2pd` (see the antivirus note below) |
| Debian, Ubuntu | download `torrente_<version>_amd64.deb` (or `arm64`) from [Releases](https://github.com/NUXX-G/torrente/releases), then `sudo apt install ./torrente_*.deb` |
| Fedora, openSUSE | download the `.rpm` from [Releases](https://github.com/NUXX-G/torrente/releases), then `sudo dnf install ./torrente-*.rpm` |
| Rust (cargo) | `cargo install --locked --git https://github.com/NUXX-G/torrente torrente` |

> With `cargo install` you get only the `torrente` binary. For I2P you also need a router:
> install i2pd from your system's packages, or turn on SAM in Java I2P. The assistant
> detects it on the first start.

### Verifying a download

If you download a release by hand, check it before running it. You need `SHA256SUMS`,
`SHA256SUMS.minisig` and your archive from the
[release page](https://github.com/NUXX-G/torrente/releases):

```sh
minisign -Vm SHA256SUMS -P RWQlCg0MeTkS8/GRjaS3JzuPogfw3xyeatJJ+Cr8oOG8cqc3M8SflDNu
sha256sum -c SHA256SUMS --ignore-missing     # macOS: shasum -a 256 -c SHA256SUMS --ignore-missing
```

The signature's *trusted comment* shows the version (`torrente X.Y.Z`). It is covered by the
signature, so an old release cannot be passed off as a new one.

### Warnings from Windows and macOS

Torrente's binaries are signed with minisign, but not with a Microsoft or Apple
certificate, so the system may warn you:

- **Windows SmartScreen** ("Windows protected your PC"): first verify the download as shown
  above, then click **More info → Run anyway**. The install script does not trigger this,
  because it does not download through a browser.
- **macOS Gatekeeper** ("cannot be opened because the developer cannot be verified"): the
  install script and Homebrew avoid it. For an archive downloaded with a browser, verify it,
  then run `xattr -d com.apple.quarantine torrente i2pd` in the extracted folder (or use
  *System Settings → Privacy & Security → Open Anyway*).
- Some antivirus products, Windows Security among them, flag **i2pd** as a "potentially
  unwanted program" because it is a network router. Torrente ships the official i2pd build,
  verified against its published SHA-512. If you trust it, allow it in *Windows Security →
  Virus & threat protection → Protection history*. Without a router, I2P stays stopped, but
  torrents can still be moved to the normal network.

## Quick start

1. Run **`torrente`**. The first time, a short assistant asks for your language, explains
   how your privacy is protected, finds or starts the I2P router, and asks for your
   download folder and tunnel profile.
2. Wait for **`I2P: ready`** in the status bar. On the very first start the router needs a
   few minutes to join the network. Later starts are much faster.
3. Press **`a`** and paste a magnet link (or the path of a `.torrent` file, or a `.torrent`
   address on `.i2p`), or just drop a `.torrent` file on the window. If it has several
   files, choose the ones you want and press **Enter**.
4. If nobody has it on I2P, Torrente asks after a minute whether to move it to the normal
   network. Read what the route shows of you, and decide.

From the command line:

```sh
torrente daemon                          # no interface, in this terminal, until Ctrl+C or `torrente stop`
torrente add "magnet:?xt=urn:btih:…"     # add to the running instance (interface or daemon)
torrente add --only 1,3 file.torrent     # only some of its files (`torrente files` lists them)
torrente list                            # what is downloading, and on which network
torrente net <torrent> clear             # move a torrent to the normal network (`i2p` to go back)
torrente status                          # router, kill switches, normal network and speeds
torrente doctor                          # diagnose problems, with a fix for each one
```

Main keys: `↑/↓` select · `1`–`5` detail tabs · `p` pause · `d` remove · `n` network ·
`s` sequential · `F1`–`F6` (or `Alt+1`–`6`) screens · `t` tunnel profile · `?` help ·
`q` quit.

## How the privacy works

```mermaid
flowchart LR
    subgraph PC["Your computer"]
        T["Torrente"] -- "SAM bridge (local only)" --> R["I2P router (i2pd)"]
        T -. "only torrents you moved, only while they run" .-> C["Route you chose:<br/>direct / VPN, SOCKS5 proxy or Tor"]
    end
    R == "outbound tunnel: 3 encrypted hops" ==> N(("I2P network"))
    N == "peer's inbound tunnel: 3 hops" ==> P["I2P peer or tracker<br/>(sees only an I2P address)"]
    C == "encrypted BitTorrent (MSE)" ==> Q["Normal-network peer or tracker<br/>(sees the route's address)"]
```

**On I2P** (every torrent, until you decide otherwise):

- Torrente talks only to the I2P router on your own computer, through its SAM interface.
  It opens no connection to a peer, a tracker or a DNS server.
- The router wraps your traffic in layers of encryption and sends it through **tunnels**
  of other I2P routers. Each one knows only the previous and the next hop. The peer at the
  other end also hides behind its own tunnels.
- Peers and trackers see an I2P **destination** (a long cryptographic address) instead of
  your IP. By default it is new on every start, so your sessions cannot be linked.
- If the router or the session fails, the I2P **kill switch** stops all I2P traffic. A
  torrent never falls back to the normal network on its own.
- An automated **leak test** ([`scripts/leak-test.sh`](scripts/leak-test.sh), run in CI)
  records every packet Torrente sends while it downloads on I2P, and fails if a single one
  goes anywhere other than the router's SAM port.

**Between the two networks:** a torrent uses one network at a time. Moving it closes all
of its connections first. On the normal network it uses a different peer ID and tracker
key, and it offers nothing that mentions I2P. From the normal network nobody can even tell
whether you have a torrent open on I2P: a handshake for one fails exactly like one for a
torrent you do not have.

Outside BitTorrent, the only connections are the **optional** antimalware hash lookups and
**manual** `torrente update`. Both are off until you use them, and both go through Tor by
default.

## The normal network

For the torrents you move there, Torrente is as careful as the normal network allows:

| Route (`[clearnet] route`) | Peers and trackers see | Incoming connections, DHT, UDP trackers | Speed |
|---|---|---|---|
| `direct` | your IP, or your VPN's if you use one | yes | full |
| `direct` + `bind_address` (your VPN's address) | your VPN's IP; **if the VPN goes away, traffic stops** | yes | full |
| `proxy` (SOCKS5, e.g. your VPN provider's) | the proxy's IP; names are resolved by the proxy | no (TCP only) | good |
| `tor` | a Tor exit's IP | no (TCP only) | slow; some peers refuse Tor |

Choose and change the route on the Settings screen (`F6`, keys `c` and `x`) or in the
configuration file. On every route:

- **Encrypted connections** (Message Stream Encryption, what common clients speak): whoever
  watches your line sees neither the content nor the torrent of a connection. It is
  obfuscation, not anonymity: the peer still sees the address. `encryption = "require"`
  refuses peers that cannot encrypt (fewer peers); the default prefers encryption.
- **Separate identity:** a random peer ID with no client name or version, a separate tracker
  key and DHT node, all new on every start.
- **No local network:** private, loopback and link-local addresses, and names such as
  `localhost` or `nas.lan`, are refused for peers and trackers.
- **Nothing opened for you:** no UPnP or NAT-PMP port mapping, no local peer discovery. The
  listening port is random and exists only while a torrent uses the normal network.
- **Kill switch:** with a bound address, a proxy or Tor, traffic stops while the route is
  not working, and no name is looked up meanwhile.

What the normal network cannot hide: with the direct route your provider sees that you use
BitTorrent and, through the DHT and tracker requests, which torrents; with a direct route
the tracker names are looked up with your system's DNS. Use a VPN, the proxy route or Tor
if that matters to you.

## Security

**Quarantine.** Downloads are written to a quarantine folder. When a torrent finishes, each
file is hashed and checked:

- **File type** (always on, offline): dangerous extensions, double extensions such as
  `video.mp4.exe`, content that does not match its name (checked by magic bytes),
  executables in a "video" or "music" torrent, password-protected archives.
- **ClamAV** (on by default when installed): local, no network.
- **Online lookups** (off by default): VirusTotal, MalwareBazaar, Hybrid Analysis and
  MetaDefender, queried **by hash only**, over Tor. Files are never uploaded, and Torrente
  has no option to upload them.

Clean files move to your downloads folder. Files rated *suspicious* or *malicious* stay in
quarantine, with an alert, until you delete them, keep them there, or release them with an
explicit confirmation. *Unknown* does not mean *clean*.

**Signed updates.** `torrente update` downloads over Tor (or from an `.i2p` mirror). It
checks the minisign signature and the SHA-256 before it replaces the binary, and it refuses
older versions.

**Hardened engine.** All of the code is safe Rust (`#![forbid(unsafe_code)]` in every
crate). Network parsers have strict size limits and are fuzzed continuously. Downloaded
file paths are sanitised so a torrent cannot write outside its folder. Peers that send
bad data are banned.

**Nothing left behind.** Closing the window, logging off or shutting down stops Torrente
properly. If it is ever killed outright, the next start stops the router it had started,
after checking that the process really is that router.

### Threat model (summary)

**Torrente protects you from:**
- peers, trackers and anyone watching a swarm learning your IP address, for every torrent
  on I2P;
- your internet provider seeing *what* you download on I2P or *who* you exchange data with
  there (it can see that you use I2P);
- linking your I2P activity to your IP through the normal network;
- accidental leaks: a torrent moving to the normal network without your consent, a VPN or
  proxy that drops, a router failure, ports left open after you close it;
- running disguised malware by accident.

**Torrente does not protect you from:**
- the normal network's nature: for torrents you move there, peers see the address of the
  route you chose (your own IP on the direct route without a VPN);
- a compromised computer, or malware you choose to release from quarantine and open;
- an adversary able to watch large parts of the I2P network or your own connection over
  time (timing and correlation attacks are a known limit of low-latency anonymity
  networks);
- revealing yourself through the content you share: file names, metadata inside files, or
  torrents you create;
- the *Fast* or custom tunnel profiles, which trade anonymity for speed (Torrente warns you);
- the law: anonymity does not make illegal sharing legal.

## Speed: what to expect

**On I2P**, every piece travels through several encrypted hops on volunteer routers. Expect
**tens to a few hundred KiB/s per torrent**, depending on how many I2P peers the swarm has
and how healthy the tunnels are. That is the price of anonymity. To get more speed without
losing privacy:

- **Keep Torrente running** while you download. A router that stays online builds better
  tunnels, and its network database is kept between runs, so later starts are quick.
- **Share bandwidth with the I2P network.** The default is generous on purpose: routers that
  contribute get better tunnels.
- **Seed.** I2P swarms are small, and every seeder makes them faster for everyone.
- **Use a persistent identity** for long-term seeding (trackers and peers remember you;
  your sessions can then be linked to each other, but never to your IP).
- **Forward the router's port** on your home router, if you can. That port belongs to i2pd.
- The *Balanced* profile (2 hops) is a reasonable compromise. *Fast* (1 hop) is noticeably
  less anonymous. The Settings screen explains every trade-off.

**On the normal network**, speed is that of any client with the direct or proxy route,
and much lower through Tor. Accepting incoming connections (the default on the direct
route) helps the most.

## Screenshots

| Torrent list | Torrent detail (peers) |
|---|---|
| <img src="docs/assets/main.png" alt="Torrent list with progress, speeds, peers and state" width="440"> | <img src="docs/assets/detail.png" alt="Detail of a torrent showing its I2P peers" width="440"> |
| **Quarantine** | **First-start assistant** |
| <img src="docs/assets/quarantine.png" alt="Quarantine screen with a suspicious file held for review" width="440"> | <img src="docs/assets/wizard.png" alt="First-start assistant explaining how Torrente protects privacy" width="440"> |

## FAQ

<details>
<summary><b>Can I download any torrent?</b></summary>

Yes. Torrents with peers on I2P download there, privately. For the rest, Torrente offers
the normal network after a minute without peers, and you decide, torrent by torrent, and
over which route.
</details>

<details>
<summary><b>Will Torrente ever use the normal network without asking?</b></summary>

No. A torrent moves only when you accept the offer, press `n`, or run `torrente net`.
Torrents you move stay there (also after a restart) until you move them back. You can turn
the offer off (`[clearnet] offer_after_secs = 0`, or `o` on the Settings screen).
</details>

<details>
<summary><b>Why I2P first, and Tor only as a route?</b></summary>

I2P was built for peer-to-peer traffic and has its own BitTorrent ecosystem: trackers, a DHT
and other clients. Tor was not designed for BitTorrent, and the Tor Project asks people not
to use it for file sharing because it overloads the network. So Tor is there for those who
need it on the normal network, with its limits explained, and for the small optional
requests (hash lookups, updates).
</details>

<details>
<summary><b>Do I need to open ports?</b></summary>

No. I2P works behind NAT and firewalls; forwarding the I2P router's port can improve its
speed. On the normal network Torrente listens on a random port only while a torrent uses
it, and never asks your router to open it.
</details>

<details>
<summary><b>Does anything keep running after I close it?</b></summary>

No. There is no service and no autostart. `torrente daemon` runs in the terminal you start
it from, until Ctrl+C or `torrente stop`. Closing Torrente stops the router it started and
closes every port.
</details>

<details>
<summary><b>Can I use my own I2P router?</b></summary>

Yes. Enable the SAM bridge in i2pd (`sam.enabled = true`) or in Java I2P (*I2P Services →
SAM application bridge*). Then choose it in the assistant, or run
`torrente --sam 127.0.0.1:7656`.
</details>

<details>
<summary><b>Is it really slow?</b></summary>

On I2P, slower than a normal client, yes. See [Speed](#speed-what-to-expect) for honest
numbers and tips. On the normal network, it is as fast as the route you chose.
</details>

<details>
<summary><b>What does Torrente store, and where?</b></summary>

Configuration, state and cache live in your user profile: `~/.config/torrente` and
`~/.local/share/torrente` on Linux, `~/Library/Application Support/org.Torrente.torrente`
on macOS, and `%APPDATA%\Torrente\torrente` on Windows. Set `TORRENTE_HOME` to keep
everything in one folder. There are no logs unless you enable them. The state can be
encrypted, and the "don't keep history" option forgets finished torrents on exit.
</details>

<details>
<summary><b>Something does not work. What do I do?</b></summary>

Run `torrente doctor`. It checks the configuration, folders, permissions, the router, the
SAM bridge, the normal network's route, ports, ClamAV and more, and prints a fix for every
problem it finds.
</details>

<details>
<summary><b>How do I uninstall it?</b></summary>

Delete the `torrente` binary and the router folder (`~/.local/bin/torrente` and
`~/.local/libexec/torrente`, or `%LOCALAPPDATA%\Programs\Torrente`), or use your package
manager. Then delete the data folders listed above.
</details>

## Build from source

You need Rust 1.92 or newer. On Linux you also need `libdbus-1-dev` and `pkg-config` (for the
system keyring).

```sh
git clone https://github.com/NUXX-G/torrente
cd torrente
cargo build --release -p torrente
./target/release/torrente --version
```

Then put an `i2pd` binary next to `torrente` (with i2pd's `certificates` folder), install
i2pd from your system's packages, or use an existing router with `--sam`.

Tests: `cargo test --workspace`. For tests against a real router, the leak test, fuzzing
and the release process, see [CONTRIBUTING.md](CONTRIBUTING.md) and
[docs/RELEASING.md](docs/RELEASING.md).

## Contributing, security and license

- Contributions are welcome. Read [CONTRIBUTING.md](CONTRIBUTING.md) and the
  [Code of Conduct](CODE_OF_CONDUCT.md).
- Found a vulnerability? Please report it privately, as described in
  [SECURITY.md](SECURITY.md).
- Changes are listed in [CHANGELOG.md](CHANGELOG.md). Design decisions are in
  [DECISIONS.md](DECISIONS.md).
- Torrente is released under the [MIT license](LICENSE). Release archives include i2pd under
  its BSD-3-Clause license. See [THIRD-PARTY.md](THIRD-PARTY.md).

## Legal notice

Torrente is a privacy tool. Use it in accordance with the laws of your country and respect
copyright. The project does not encourage piracy: share content that you own or that its
authors allow to be shared, such as free software, public-domain works and Creative Commons
media. The authors are not responsible for how Torrente is used.
