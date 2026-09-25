# Linux login-screen access

The system console host follows the active `seat0` X11 session, including a
LightDM greeter on a different X server. It retains the existing Ascry host
identity and authorized client keys. Authentication to Ascry grants access to
the visible physical console; the display manager still performs the normal
interactive OS login. Ascry does not store the OS login password.

This is an initial systemd/Xorg implementation. It requires a root-owned Xorg
server with an absolute `-auth` file, as on the resident Debian/LightDM machine.
Wayland greeters and sessions, other seats, and disk-encryption preboot screens
are not supported. The graphical installer still installs a per-user host;
this system installation currently uses the command below.

## Install once as an administrator

Build the release binary on Linux. Stop the old per-user host before activating
the system host, since they share the same listening address. From the account
that owns the old host:

```sh
systemctl --user disable --now ascry-host.service
```

Then, as root (use absolute paths to the built binary and existing configuration):

```sh
/path/to/ascry install-console-host /path/to/existing/host.conf
systemctl daemon-reload
systemctl enable --now ascry-console.service
systemctl status ascry-console.service
```

Installation preserves the source files and copies the identity and authorized
clients to `/etc/ascry-console`. It refuses an existing installation rather than
replacing its identity. Future client authorization/revocation must update the
system configuration; the old user's GUI configuration is no longer authoritative.
Restart `ascry-console.service` after changing that configuration.

The service starts at boot and waits for an available X11 console. Its root
supervisor reads the active seat through logind and obtains only the matching
root-owned Xorg server's authority file. It runs the authenticated network host
as the dedicated `ascry-console` account, with supplemental groups cleared and
no new privileges. Executable and configuration paths are root-owned; the worker
can read its key and active X authority but cannot replace them. Host logs go to
the system journal, and key-usage values are not logged.

On a console change or unavailable session, the supervisor closes the old
worker's lifetime pipe. That closes its client socket and runs ordinary input
cleanup before starting a replacement. The normal viewer reconnects using its
pinned host identity; allow a brief interruption. The automation driver exits on
an interruption and must be started again, so it cannot replay login keystrokes
into a newly selected session. Active-seat polling is every 250 ms, not an atomic
coupling between display-manager transitions and remote input.

## Updates and rollback

To update, stop the system service, copy the new Linux binary to
`/usr/local/libexec/ascry-console/ascry` as root, keep it root-owned and mode 0755,
and start the service. Preserve `/etc/ascry-console/host.key` and `host.conf`.

To return to the original user host:

```sh
# As root:
systemctl disable --now ascry-console.service
# As the original host user:
systemctl --user enable --now ascry-host.service
```

Do not run both listeners simultaneously. The system installation remains on
disk for inspection or reactivation. Never make X authority files public or
use `xhost +` to work around installation privileges.

## Verification status

Mac and Linux workspace tests and strict Clippy passed during development.
`python3 tools/check_console_lifetime.py --binary /path/to/ascry` verifies clean
worker shutdown while idle and during an unauthenticated stalled handshake
without requiring a desktop. Both exited in approximately 16 ms on the resident
Linux machine. Pure tests reject inactive, remote-display, other-seat, and
Wayland selection and check exact Xorg display matching.

Administrator deployment and the end-to-end greeter → interactive login →
desktop → lock cycle are still pending. The available `ascry` SSH account cannot
install a system service or read the greeter's X authority. Build/test success
alone does not establish login-screen access.

On the resident host, `loginctl show-user ascry` reports `Linger=no`, while
seat0's active session is the LightDM greeter. The enabled per-user unit can
start during an SSH login, but this state does not provide unattended capture
of the greeter or guarantee the user manager stays running after logout. The
system console installation above remains the required live test.

The current source was staged on the resident Debian host at
`~/ascry-candidate-20260924`; its native release binary is
`~/ascry-candidate-20260924/ascry-release` (SHA-256
`9a3f235bbf6fb4ff7a8ee6c64f9da415c2cab872ee191a6d29384964be4665d8`).
Native release build, strict Clippy, and workspace tests passed there; the
console worker lifetime check again exited cleanly in about 15 ms both idle
and during a stalled unauthenticated handshake. The current active seat is a
local X11 LightDM greeter on `:1`, with a root-owned Xorg `-auth` path and
`/usr/bin/setpriv` present. An unprivileged `doctor host` correctly fails
X authorization at that greeter. The installed user binary is older and does
not have `install-console-host`; administrator deployment must use the staged
binary and must preserve the existing identity in the source configuration.
