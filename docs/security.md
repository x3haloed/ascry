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
- Decrypted application messages are limited to 64 MiB before allocation.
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

## Known gaps before alpha

- Public-key exchange is manual; there is no safe in-product pairing ceremony.
- Private-key storage does not yet use macOS Keychain, Windows credential
  protection, or a Linux secret service.
- There is no authorization policy per capability; an accepted session is
  currently granted both video and input. Per-capability grants remain future
  work.
- The macOS viewer sends `ReleaseAll` on focus loss and orderly window close;
  the Linux injector also releases its tracked keys and pointer buttons when
  the session ends unexpectedly.
- Session rekey policy, denial-of-service controls, audit logging, revocation
  UX, and downgrade tests are not yet implemented.
- The application and dependencies have not received an Ascry-specific
  independent security audit.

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

The Windows unattended installer follows that rule: it generates an
interactive-token, least-privilege logon task for the current owner. The task
contains neither a password nor a SYSTEM identity. Consequently, it begins
only after that owner has logged in and cannot control elevated application
windows.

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
