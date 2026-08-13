# Security model

This document describes implemented security properties and known gaps. It is
not a claim that Ascry has received an independent security audit.

## Implemented session properties

- Each endpoint has a persistent random X25519 static identity.
- A Noise `XX_25519_ChaChaPoly_BLAKE2s` handshake establishes transport keys
  and mutually reveals the endpoints' static public keys.
- The host serves a session only when the connecting client's public key
  exactly matches an explicitly configured authorized key.
- The client continues only when the host public key exactly matches its pinned
  expected key.
- Application messages are encrypted and authenticated in bounded records.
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
- Static-stream behavior remained approximately 28–30 polls/s, 0.01 Mbit/s,
  and 28–40 ms request-to-render after encryption was introduced.

## Known gaps before alpha

- Public-key exchange is manual; there is no safe in-product pairing ceremony.
- The host accepts only one authorized key per invocation.
- Private-key storage does not yet use macOS Keychain, Windows credential
  protection, or a Linux secret service.
- There is no authorization policy per capability; an accepted session is
  currently video-only, but input will require explicit capability grants.
- Session rekey policy, denial-of-service controls, audit logging, revocation
  UX, and downgrade tests are not yet implemented.
- The application and dependencies have not received an Ascry-specific
  independent security audit.
