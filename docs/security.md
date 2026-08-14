# Security model

This document describes implemented security properties and known gaps. It is
not a claim that Ascry has received an independent security audit.

## Implemented session properties

- Each endpoint has a persistent random X25519 static identity.
- A Noise `XX_25519_ChaChaPoly_BLAKE2s` handshake establishes transport keys
  and mutually reveals the endpoints' static public keys.
- The host serves a session only when the connecting client's public key
  exactly matches one member of its explicitly configured, named authorization
  set.
- The client continues only when the host public key exactly matches its pinned
  expected key.
- Application messages are encrypted and authenticated in bounded records.
- Input is accepted only inside the same mutually authenticated session as
  video; there is no separate unauthenticated control port.
- After negotiation, send and receive may execute independently, but each
  direction has exactly one owner of its monotonically increasing Noise nonce.
  The host's video worker cannot create or bypass an input authority.
- Decrypted application messages are limited to 64 MiB before allocation.
- Protocol-v5 frame requests reject cadence outside 2–240 fps and bitrate
  outside 250–100,000 kbit/s. The host independently clamps applied H.264
  bitrate to 20,000 kbit/s.
- `text-probe` is bounded to 2048 printable ASCII bytes and translates them to
  ordinary authenticated physical-key events. It adds no remote shell or
  clipboard authority; every key is explicitly released and the sequence ends
  with `ReleaseAll`.
- Clipboard paste accepts only exact, valid UTF-8 messages from an already
  authorized session and rejects empty or greater-than-one-MiB payloads. It is
  explicitly triggered by the viewer's paste shortcut; Ascry does not monitor
  or automatically synchronize clipboard contents. The host releases remotely
  held input before replacing its clipboard and injecting the native paste
  chord.
- Unix private-key files are created with mode `0600`, and in-memory identity
  values are zeroized when dropped.
- The host binds to loopback by default. The current operating procedure uses
  an SSH tunnel as an additional protected transport layer.

The implementation uses the `snow` Noise Protocol Framework library rather
than custom cryptographic primitives.

## Authorization behavior verified on 2026-08-13

Using disposable identities on the real Debian host and macOS client:

- An unlisted but cryptographically valid client completed the Noise handshake
  and was rejected before a frame request was served.
- The listed client and pinned host established a session and streamed the live
  X11 physical console at the existing 30 fps ceiling.
- The long-running host rejected an unlisted identity, remained available,
  accepted the listed client immediately afterward, and remained available
  again after that viewer disconnected.
- Static-stream behavior remained approximately 28–30 polls/s, 0.01 Mbit/s,
  and 28–40 ms request-to-render after encryption was introduced.

## Security hardening beyond the personal-access alpha

- Private-key storage does not yet use macOS Keychain, Windows credential
  protection, or a Linux secret service.
- There is no authorization policy per capability; an accepted session is
  currently granted both video and input. Per-capability grants remain future
  work.
- The macOS viewer sends `ReleaseAll` on focus loss and orderly window close;
  the Linux injector also releases its tracked keys and pointer buttons when
  the session ends unexpectedly.
- Session rekey policy, denial-of-service controls, richer audit logging, and
  downgrade tests are not yet implemented.
- The application and dependencies have not received an Ascry-specific
  independent security audit.

## One-shot pairing

Pairing is isolated from the routine host listener. `pair-host` creates a fresh
256-bit secret, prints it only inside an invitation, and opens a user-selected
listener for at most five minutes and one TCP connection. Pairing uses
`Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s`; the invitation also pins the expected
long-lived host static key. The encrypted request carries a constrained device
name, while the Noise handshake supplies the new client's long-lived public
key. The host validates and atomically replaces `host.conf`, acknowledges only
after that durable authorization exists, and reloads the installed host.

Only while that one-shot listener is active, the host advertises a versioned
`_ascry-pair._tcp` service through standard local-network mDNS/DNS-SD. The
record discloses its user-visible device name, local addresses, and TCP pairing
port. It does not contain the invitation secret, either static public key,
authorization state, or routine host address. Discovery conveys presence, not
authority; selecting a candidate must still complete an authenticated pairing
flow. A nonce-bound custom UDP probe remains available as a diagnostic, but is
not the graphical application's primary discovery path because ordinary host
firewalls may reject arbitrary inbound UDP while permitting mDNS.

Each pairing window uses a unique DNS-SD instance label and carries the stable
user-visible device name in a bounded TXT property. A crashed prior advertiser
therefore cannot force a newly opened pairing window through stale-name conflict
resolution before it becomes visible.

Nearby selection establishes an ordinary Noise XX channel whose static keys
are not trusted yet. Both endpoints map 21 bits of the complete Noise handshake
hash to the same three-word phrase. The owner compares that phrase and approves
on the host; a mismatched phrase exposes an active intermediary. The host does
not add the client key until approval, and the client does not persist its
identity, pinned host key, or profile until it receives the encrypted
post-authorization acknowledgement. Rejecting the prompt sends an encrypted
rejection and leaves both authorization stores unchanged.

The client does not persist its generated private identity or profile until it
receives the encrypted acknowledgement. A wrong PSK may let the initiator send
the final Noise handshake record, but the responder rejects it and cannot send
the acknowledgement; adversarial tests cover this commit boundary. The normal
host never enters a permissive mode and continues to require its explicit
authorization set.

Routine reconnect performs a complete new Noise handshake and host-key check
on every attempt. It never treats a previous authenticated session as authority
for a replacement transport. Session I/O has a 15-second liveness deadline and
profile recovery is bounded to at most one hour; the default is 60 seconds.

The split transport is regression-tested after pre-split application traffic
and with a 200 KB server send progressing while the server's receive half is
blocked. A live authenticated macOS-to-Windows diagnostic queued two H.264
requests and then injected a normalized center pointer event. The interactive
host observed `(960,540)` with `video_requests_in_flight=2`, proving concurrent
control consumption without changing the authorization boundary.

The constrained-link diagnostic binds only to a loopback address, accepts one
connection, and proxies opaque TCP bytes. It terminates neither Noise nor Ascry
authorization, so it cannot read screen/input messages or become an alternate
remote-access listener.

An invitation is a short-lived bearer credential. Anyone who obtains it before
the owner uses it can consume the single attempt and enroll their own key, so it
must travel through an existing private channel such as local transfer, SSH, or
the owner's VPN. Pairing currently prioritizes safe explicit enrollment over a
camera/QR or nearby-device user interface.

`host-revoke` removes a named client through the same validated atomic config
replacement and reloads the installed host. The parser refuses to remove the
last authorized client, preventing an accidental host lockout.

On 2026-08-13, the complete flow was exercised between a fresh macOS client
identity and the real Debian physical-console host: the one-use invitation
enrolled the client, that client authenticated and received 12 desktop frames,
revocation reloaded the unattended host, and the same identity was rejected on
its next connection. The host remained active and its two pre-existing client
authorizations remained intact.

The same lifecycle was subsequently exercised against the real Windows host
through an SSH-forwarded one-shot pairing listener. The first attempt exposed
that Winsock inherits nonblocking mode from the invitation listener onto its
accepted socket, which is incompatible with the blocking Noise reader. Pairing
now explicitly normalizes that accepted socket and regression-tests the
boundary natively. A fresh macOS identity then enrolled, authenticated, and
received 30 Windows physical-console frames before revocation; the Windows host
log recorded the next attempt as `the remote endpoint is not authorized`.

## Input safety verification on 2026-08-13

Ignored live-console tests ran against the real Debian X11 session using XTEST:

- Absolute pointer movement reached the requested screen coordinate and then
  restored the user's original pointer position.
- A remotely injected held `A` key appeared in X11's key bitmap.
- `ReleaseAll` cleared that key from the bitmap.

Normal unit tests verify that malformed button states and unsupported message
prefixes are rejected before native input dispatch.

On macOS, a live native test moved the pointer to a requested coordinate and
restored its original position. This also confirmed Accessibility permission
for the development process. Screen capture was separately verified against
the physical console at 2560×1440.

The Windows input backend uses `SendInput`, which Windows restricts through
User Interface Privilege Isolation. It can inject only into applications at an
equal or lower integrity level. Elevating the unattended host merely to bypass
that boundary is not an acceptable default; elevated-management behavior must
be designed and authorized explicitly.

Live verification used an explicitly authorized macOS identity and the installed
interactive Windows host. After authenticated normalized pointer requests, the
host's own `GetCursorPos` observation recorded `(640,360)` for center and
`(959,539)` for three quarters on a 1280×720 console. The diagnostic records
only the first pointer observation per session, avoiding per-event durable logs.

The equivalent keyboard diagnostic used Left Shift (USB HID usage 225), which
cannot alter application text. Windows reported the injected key down and then
reported it up after the client's immediate `ReleaseAll`. This verifies both
authorized keyboard injection and the requirement that a diagnostic session
cannot deliberately leave a remote modifier held.

A later application-level probe used the same explicitly authorized identity
to send `Ctrl+N` and ordinary HID key presses into Notepad. The chord diagnostic
sends both explicit key-up events and a final `ReleaseAll`; the resulting new
tab contained exactly `ascry remote input works` in an authenticated remote
capture. No existing file was edited or saved. Remote captures use create-new
output semantics because their pixels contain sensitive owner-screen content.

The Windows unattended installer follows that rule: it generates an
interactive-token, least-privilege logon task for the current owner. The task
contains neither a password nor a SYSTEM identity. Consequently, it begins
only after that owner has logged in and cannot control elevated application
windows.

Protocol v5 clipboard paste was live-verified from the installed macOS client
to the installed Windows physical-console host. A new unsaved Notepad tab
received exact UTF-8 text containing accented Latin, Greek, emoji, punctuation,
and a Windows path; an authenticated remote capture confirmed the result. The
host log records only the payload byte count, not clipboard contents. Existing
files were not modified or saved.

The same protocol-v5 path was then verified against the installed Debian X11
host. Its existing NoMachine notification stole focus on every new diagnostic
connection, so an explicitly requested same-session Escape dismissed that
overlay before paste. Mousepad received `Ascry Linux clipboard works — café λ
🚀`; an authenticated capture confirmed the text (the emoji used the desktop's
missing-glyph fallback). This resolved the earlier blank-document result as
focus theft rather than clipboard or XTEST failure. The test document remained
unsaved.

Registration and logon triggers repeat once per minute indefinitely with
`IgnoreNew`. Registration starts supervision immediately; logon reestablishes
it after reboot or logout. A healthy host remains singular, while a missing
process can be restored on a later repetition. `RestartOnFailure` remains a
secondary recovery mechanism rather than the sole supervisor.

## Client profiles

A client profile stores the network address, the pinned expected host public
key, and a path to the client's private identity. Profile creation uses
create-new semantics and refuses to reuse or overwrite either file. Unix
profiles and private keys are owner-readable only. Loading rejects unknown,
duplicate, missing, or malformed fields rather than guessing around a damaged
or extended security configuration.

Name resolution does not establish trust: the Noise handshake must still prove
the exact host key pinned in the profile. `doctor client` resolves and reports
candidate addresses without connecting, which keeps network diagnosis separate
from authorization and remote input.

The connector uses a bounded three-second attempt per resolved address and
falls back when one route is unreachable. IPv4 candidates precede IPv6 to avoid
operating-system TCP timeouts when home or VPN DNS publishes unusable global
IPv6 records. This ordering changes availability only: every successful socket
must still complete Noise authentication against the pinned host key before any
capture or input message is accepted.

Optional SSH tunnel profiles preserve the same trust split. OpenSSH supplies an
encrypted route through an existing owner-managed account, while the Ascry
Noise handshake still authenticates the separately pinned host key. The tunnel
is launched directly as an argument vector—never through a command shell—with
batch authentication and `ExitOnForwardFailure`. Profile parsing rejects
option-like or whitespace-bearing SSH targets, incomplete tunnel settings, and
any local forward address that resolves outside loopback.

The viewer does not rely only on normal destructor cleanup. It starts a minimal
copy of the Ascry executable as a tunnel supervisor and holds that supervisor's
stdin pipe open. Normal disconnect closes the pipe; process termination closes
it in the operating system. In both cases the supervisor kills and waits for
its OpenSSH child. A live forced-termination test on macOS confirmed that the
supervisor and SSH process both disappeared within two seconds.

## Installed binary updates

Installation and update are intentionally distinct authorities. Initial host
and client installation never overwrites a different binary or launcher. An
explicit update must be invoked from the candidate new binary. It stages and
executes itself using the harmless platform-capability probe before any current
installation changes, then uses a same-directory atomic replacement.

Host downtime begins only after validation. Windows additionally preserves a
recovery path around its running-image restriction: if replacement fails after
the scheduled host is stopped, the updater attempts to start the unchanged old
host before returning the error. Successful host updates restart the existing
least-privilege service definition; they do not alter authorization, identity,
task principals, or network configuration.

## Session termination

Intentional viewer shutdown is an authenticated protocol message, not inferred
from TCP EOF. Before sending it, the viewer sends `ReleaseAll`; the host also
calls its input backend's release operation while handling the disconnect, so
both sides independently protect against held keys and buttons. The disconnect
encoding is fixed at eight bytes and rejects trailing or malformed data.

This distinction keeps durable diagnostics meaningful. In live Windows testing,
a current pointer probe was logged as `disconnected`; an otherwise identical
authorized legacy probe that ended at EOF was still logged as `session I/O
failed`. Abrupt termination therefore remains observable rather than being
misclassified as a normal user exit.
