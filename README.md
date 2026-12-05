# Ascry
**Ascry** — /əˈskraɪ/ — **uh-SCRY**
to see afar

<img width="1392" height="904" alt="The Ascry viewer on a Mac showing a 2560×1600 Linux desktop scaled to fit, with the sidebar's minimap, zoom controls, and Send Ctrl+Alt+Del button on the right" src="https://github.com/user-attachments/assets/01ec94c8-cb31-480c-99f0-1b7dced08ba7" />

Ascry is a free, open-source remote desktop for reaching **your own
computers**: the desktop in the other room, the workstation at home while
you're traveling, the headless box in the closet. One app runs on macOS,
Windows, and Linux, and any of them can be the computer you sit at or the
computer you reach.

## What sets it apart

- **No accounts, no cloud, no middleman.** Your computers talk directly to each
  other. There's no sign-up, no vendor relay, and nothing to pay for. Away from
  home, it runs over a VPN or SSH connection you already trust.
- **Pairing without copying keys or codes.** Ascry finds computers on your
  network, shows the same three words on both screens, and asks the computer
  being reached to allow the new device. After that, each side pins the other's
  identity, so an impostor can't take its place. Every connection is end-to-end
  encrypted (Noise protocol), and each device's access can be revoked on its
  own.
- **The real screen, even before anyone logs in.** Ascry shows the computer's
  actual physical display, not a separate virtual session. With a one-time
  administrator setup on Windows or Linux, it stays usable through the lock
  screen, the login screen, and Windows' Ctrl+Alt+Del and administrator
  prompts, so an unattended computer is still reachable after a reboot.
- **Made for big screens on small ones.** When the remote display has more
  pixels than your window, a sidebar shows a live minimap of the whole screen.
  Drag the box to look around, zoom anywhere from fit-to-window to 1:1, or turn
  on edge-push to pan by moving toward the window's edge.
- **Fast where it counts.** It uses the platform's hardware video encoding
  where available (VideoToolbox on macOS, Media Foundation on Windows), sends
  almost nothing while the screen is still, and backs off gracefully on slow
  links. The window title always shows live frame rate and bandwidth.
- **Deliberate clipboard.** Nothing is synced in the background. Press your
  paste shortcut in the viewer (⌘V on a Mac, Ctrl+V elsewhere) to send your
  clipboard text, and only then.

Ascry is an early preview built for personal use. It works well day to day, but
expect rough edges, and read the [security model](docs/security.md) before
exposing a computer beyond your own network.

## Getting started

### 1. Install Ascry on both computers

**macOS (12 or later):** download `Ascry-VERSION-macos-arm64.zip` (Apple
Silicon) or `Ascry-VERSION-macos-universal.zip` (Apple Silicon and Intel) from
[Releases](https://github.com/x3haloed/ascry/releases), unzip it, and drag
**Ascry** into Applications. These builds aren't notarized, so macOS blocks the
first launch: open **System Settings → Privacy & Security** and choose
**Open Anyway**.

**Windows and Linux:** there are no packaged downloads yet, so build from
source. Install [Rust](https://rustup.rs) (plus the Visual Studio C++ build
tools on Windows), then run:

```sh
git clone https://github.com/x3haloed/ascry.git
cd ascry
cargo run --release --bin ascry
```

On Linux, the computer being reached must use an X11 session; Wayland isn't
supported yet.

### 2. Let the other computer be reached

On the computer you want to reach, open Ascry and choose **Add a computer →
Allow access to this computer**. Ascry installs a small background host that
starts when you log in. On a Mac, it asks for **Screen Recording** and
**Accessibility** permission; grant both so you can both see and control it.

Ascry then waits for a device to pair with.

### 3. Pair from the computer you're using

On the computer you're sitting at, open Ascry and choose **Add a computer →
Access another computer**. Pick the other computer from the nearby list, or
enter its name or IP address, and choose **Pair**.

Check that both screens show the same three words, then choose **Allow** on
the computer being reached. It now appears on your home screen; choose
**Connect** whenever you want it.

### 4. Reaching it from elsewhere

Ascry doesn't route traffic through anyone's servers, so outside your home
network you need your own path to the other computer, such as a VPN you already
use (Tailscale, WireGuard, and similar) or an SSH tunnel. Pair once on the
local network, then connect over the VPN as if you were at home. Ascry uses TCP
port 4949 for sessions, and port 4950 only while pairing.

## Using the viewer

<img width="1392" height="904" alt="The Ascry viewer zoomed to 1.85× on part of the remote desktop, with the minimap's highlighted box showing which part of the screen is in view" src="https://github.com/user-attachments/assets/384fd72b-a3ad-47b9-9da6-fbaf85771729" />

- **Minimap:** drag the highlighted box, or click anywhere on the map, to move
  your view.
- **Zoom:** use the slider or **−** and **+**. **Fit** shows the whole screen;
  **1:1** shows its pixels at actual size.
- **Edge-push:** when on, moving the pointer toward the window's edge pans the
  view in that direction.
- **Send Ctrl+Alt+Del:** reaches the Windows sign-in and security screen,
  which your own keyboard can't send.

The sidebar appears on its own when the remote screen is larger than your
window, and gets out of the way when everything fits.

## More documentation

- [Security model](docs/security.md): what's protected, how, and known gaps.
- [Command-line setup and diagnostics](docs/command-line.md): manual profiles,
  SSH tunnels, unattended services, and diagnostic tools.
- [Builds and releases](docs/builds.md): reproducible builds and the macOS
  release process.
- Login-screen access on [Windows](docs/windows-console-access.md) and
  [Linux](docs/linux-console-access.md).
- [Pairing and discovery](docs/pairing-discovery.md) and
  [performance](docs/performance.md) notes.
- [Beta goals](docs/beta-target.md): what "ready" means for this project.

## License

Ascry is dual-licensed under the [MIT license](LICENSE-MIT) or the
[Apache License 2.0](LICENSE-APACHE), at your option.
